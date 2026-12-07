//! Geometric mascot renderer and living personality engine for Buddy.

use std::time::{Duration, Instant};

use chrono::{Datelike, Timelike};
use eframe::egui;

use crate::care::{self, Care, CareKind};
use crate::ui::{fonts, Palette};

const BLINK_CLOSE: Duration = Duration::from_millis(140);
const EAT_STRETCH: Duration = Duration::from_millis(900);
const EAT_SHRINK: Duration = Duration::from_millis(700);
const EAT_STUCK_LIMIT: Duration = Duration::from_secs(45);
const RECONSTRUCT_DURATION: Duration = Duration::from_millis(520);
const YAWN_DURATION: Duration = Duration::from_secs(3);
const IDLE_SLEEP_AFTER: Duration = Duration::from_secs(300);
const BOREDOM_AFTER: Duration = Duration::from_secs(90);
const WORDMARK_DWELL_AFTER: Duration = Duration::from_secs(4);
const CLICK_BURST_WINDOW: Duration = Duration::from_millis(2500);
const TEASE_WINDOW: Duration = Duration::from_secs(3);
const SIDEBAR_SQUISH_WINDOW: Duration = Duration::from_secs(5);
const SQUISH_DURATION: Duration = Duration::from_millis(650);
const KONAMI_GLITCH_DURATION: Duration = Duration::from_millis(900);
const KONAMI_SHADES_DURATION: Duration = Duration::from_secs(30);
const DIZZY_DURATION: Duration = Duration::from_millis(2800);
const WAKE_STRETCH_DURATION: Duration = Duration::from_millis(800);
const BITE_DURATION: Duration = Duration::from_millis(2200);
const OVERHEAT_DURATION: Duration = Duration::from_secs(8);
const CURSOR_PROXIMITY: f32 = 120.0;
const CURSOR_GAZE_RADIUS: f32 = 220.0;
const CURSOR_STATIONARY_AFTER: Duration = Duration::from_secs(12);
/// Every this many completed focuses in a session, Buddy gets dizzy instead of happy.
const MARATHON_EVERY: u32 = 4;
/// How often an idle (or break) moment comes: a face, and usually a line.
const AMBIENT_EVERY: Duration = Duration::from_secs(30);
/// How long an idle line stays up: long enough to read without staring.
const AMBIENT_LINE_HOLD: Duration = Duration::from_secs(6);

// Line pools. The first line is the classic one; later turns rotate through the rest.
const HELLO: &[&str] = &[
    "Oh, you're back.",
    "Hey. Missed you. Barely.",
    "Ready when you are.",
    "Good to see you.",
    "Back at it?",
];
const LOCKED_IN: &[&str] = &[
    "Locked in.",
    "Go get it.",
    "Quiet mode. Go.",
    "Deep work. I'll guard.",
    "One thing. Go.",
];
const FOCUS_DONE: &[&str] = &[
    "Another one down.",
    "Nicely done.",
    "That counted.",
    "Look at you go.",
    "Solid focus.",
    "Proud of that one.",
];
const ALL_DONE: &[&str] = &[
    "WE ARE UNSTOPPABLE.",
    "Everything. Done.",
    "Clean slate. Wow.",
    "List: defeated.",
];
const MARATHON: &[&str] = &[
    "My head is spinning.",
    "So much focus. Woozy.",
    "Marathon mode. Wow.",
];
const FOCUS_LEFT: &[&str] = &[
    "We were so close.",
    "Next time, then.",
    "Unfinished. It's ok.",
    "Partial credit.",
];
const BREAK_START: &[&str] = &[
    "Finally.",
    "Break. Drink water.",
    "Stretch those legs.",
    "Go look out a window.",
    "Earned it.",
];
const BREAK_END: &[&str] = &["Already?", "Back to it.", "Rested? Good.", "Once more, then."];
const TASK_NEW: &[&str] = &[
    "More work. Excellent.",
    "Noted.",
    "Another one?",
    "Bold. I like it.",
    "On the list.",
];
const TASK_DONE: &[&str] = &[
    "Nom. Gone.",
    "Checked off.",
    "One less thing.",
    "Tidy.",
    "Satisfying, right?",
];
const TASK_GONE: &[&str] = &[
    "Gone. Just like that.",
    "Farewell, task.",
    "Deleted. Sniff.",
    "It had a family.",
];

/// Idle moments, in turn: faces that otherwise only show in rare situations get airtime.
const AMBIENT: [(BuddyExpression, Option<&str>); 12] = [
    (BuddyExpression::Shocked, Some("achoo.")),
    (BuddyExpression::Confused, Some("Hmm. Where'd I put that?")),
    (BuddyExpression::Curious, Some("Ooh, what's that?")),
    (BuddyExpression::Smug, Some("Heh. Nailed it.")),
    (BuddyExpression::Suspicious, Some("I'm watching. Kindly.")),
    (BuddyExpression::Happy, Some("la la la.")),
    (BuddyExpression::Curious, Some("Hm?")),
    (BuddyExpression::Bored, Some("*taps foot*")),
    (BuddyExpression::Glitched, Some("bzzt.")),
    (BuddyExpression::Confused, Some("Where was I?")),
    (BuddyExpression::Sad, Some("*sigh* Pixels are hard.")),
    (BuddyExpression::Smug, Some("Still here.")),
];

// Idle chatter about the time of day and the task list.
const MORNING: &[&str] = &[
    "Morning. Water first?",
    "Fresh day. Fresh start.",
    "Coffee, then conquer.",
    "Easy start. Then focus.",
];
const MIDDAY: &[&str] = &[
    "Lunch soon? Eat well.",
    "Midday. Stretch a bit.",
    "Half the day. Nice work.",
];
const AFTERNOON: &[&str] = &[
    "Afternoon slump? Walk.",
    "Steady pace. Nice.",
    "Snack and a sip?",
    "Still going. Respect.",
];
const EVENING: &[&str] = &[
    "Evening. Wind down soon.",
    "Almost done for today?",
    "Good day's work.",
];
const LATE: &[&str] = &[
    "It's late. Rest soon.",
    "Sleep is productive too.",
    "Screens off soon?",
];
const ALL_CLEAR: &[&str] = &["All clear. Enjoy it.", "Nothing pending. Nice.", "Empty list. Bliss."];

/// Every line Buddy can say from a pool, for the fits-the-slot test.
#[cfg(test)]
pub const ALL_POOLS: [&[&str]; 17] = [
    HELLO, LOCKED_IN, FOCUS_DONE, ALL_DONE, MARATHON, FOCUS_LEFT, BREAK_START, BREAK_END,
    TASK_NEW, TASK_DONE, TASK_GONE, MORNING, MIDDAY, AFTERNOON, EVENING, LATE, ALL_CLEAR,
];

/// The time-of-day pool and Buddy's face for it.
fn day_pool(hour: u32) -> (&'static [&'static str], BuddyExpression) {
    match hour {
        5..=10 => (MORNING, BuddyExpression::Happy),
        11..=13 => (MIDDAY, BuddyExpression::Curious),
        14..=17 => (AFTERNOON, BuddyExpression::Smug),
        18..=21 => (EVENING, BuddyExpression::Neutral),
        _ => (LATE, BuddyExpression::Exhausted),
    }
}

/// A line about the open task count, `None` for an empty list (that one has a pool).
fn tasks_line(open: i64) -> Option<(BuddyExpression, String)> {
    match open {
        ..=0 => None,
        1 => Some((BuddyExpression::Happy, "One left. Easy.".to_owned())),
        2..=3 => Some((BuddyExpression::Happy, format!("{open} left. Very doable."))),
        _ => Some((BuddyExpression::Focused, format!("{open} to go. One at a time."))),
    }
}

/// The settings key holding the comma-separated keys of found [`Secret`]s.
pub const SECRETS_KEY: &str = "buddy_secrets";

/// Easter eggs Buddy reports when found, so Settings can list them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Secret {
    Poke,
    Spin,
    Bite,
    Squish,
    Snack,
    Help,
    CheatCode,
    UnderTheHood,
    NightOwl,
    PartyHat,
}

impl Secret {
    pub const ALL: [Secret; 10] = [
        Secret::Poke,
        Secret::Spin,
        Secret::Bite,
        Secret::Squish,
        Secret::Snack,
        Secret::Help,
        Secret::CheatCode,
        Secret::UnderTheHood,
        Secret::NightOwl,
        Secret::PartyHat,
    ];

    /// Stable storage key.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Secret::Poke => "poke",
            Secret::Spin => "spin",
            Secret::Bite => "bite",
            Secret::Squish => "squish",
            Secret::Snack => "snack",
            Secret::Help => "help",
            Secret::CheatCode => "cheat",
            Secret::UnderTheHood => "debug",
            Secret::NightOwl => "night",
            Secret::PartyHat => "party",
        }
    }

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Secret::Poke => "Not a button",
            Secret::Spin => "Spin cycle",
            Secret::Bite => "Nom",
            Secret::Squish => "Personal space",
            Secret::Snack => "Snack time",
            Secret::Help => "HELP!",
            Secret::CheatCode => "Cheat code",
            Secret::UnderTheHood => "Under the hood",
            Secret::NightOwl => "Night owl",
            Secret::PartyHat => "Party hat",
        }
    }

    /// What to try, shown while the secret is still undiscovered.
    #[must_use]
    pub fn hint(self) -> &'static str {
        match self {
            Secret::Poke => "Buddy's patience for pokes has a limit.",
            Secret::Spin => "Click Buddy. Faster. Five times faster.",
            Secret::Bite => "Wiggle the cursor back and forth over Buddy.",
            Secret::Squish => "Collapse and expand the sidebar, quickly.",
            Secret::Snack => "Buddy thinks the logo looks tasty.",
            Secret::Help => "Once Buddy is chewing the logo, don't help.",
            Secret::CheatCode => "A classic code. Up, up, down, down…",
            Secret::UnderTheHood => "Ctrl + Alt + the first letter of Buddy.",
            Secret::NightOwl => "Keep Buddy up past midnight.",
            Secret::PartyHat => "Come back on the first day of April.",
        }
    }

    /// Whether this secret is in the stored comma-separated `found` list.
    #[must_use]
    pub fn is_in(self, found: &str) -> bool {
        found.split(',').any(|k| k == self.key())
    }
}

/// The `n`th break care line: only the get-up kinds (water, eyes, moving, breathing).
fn break_care(n: usize) -> Care {
    let pool: Vec<Care> = care::MESSAGES
        .iter()
        .copied()
        .filter(|(k, _)| matches!(k, CareKind::Water | CareKind::Eyes | CareKind::Move | CareKind::Breath))
        .collect();
    pool.get((n * 7) % pool.len().max(1)).copied().unwrap_or(care::MESSAGES[0])
}

/// Buddy's face for a care line.
fn care_face(kind: CareKind) -> BuddyExpression {
    match kind {
        CareKind::Water => BuddyExpression::Happy,
        CareKind::Eyes => BuddyExpression::Curious,
        CareKind::Posture => BuddyExpression::Suspicious,
        CareKind::Move => BuddyExpression::Exhausted,
        CareKind::Breath => BuddyExpression::Sleeping,
        CareKind::Mind => BuddyExpression::Smug,
    }
}

const KONAMI_SEQ: [egui::Key; 10] = [
    egui::Key::ArrowUp,
    egui::Key::ArrowUp,
    egui::Key::ArrowDown,
    egui::Key::ArrowDown,
    egui::Key::ArrowLeft,
    egui::Key::ArrowRight,
    egui::Key::ArrowLeft,
    egui::Key::ArrowRight,
    egui::Key::B,
    egui::Key::A,
];

/// All 16 facial expressions Buddy can display.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuddyExpression {
    Neutral,
    Happy,
    Focused,
    Bored,
    Sleeping,
    Angry,
    Confused,
    Shocked,
    Suspicious,
    Sad,
    Dizzy,
    Screaming,
    Smug,
    Curious,
    Exhausted,
    Glitched,
}

/// Complete ordered list of all 16 [`BuddyExpression`] variants.
#[cfg(test)]
pub const ALL_EXPRESSIONS: [BuddyExpression; 16] = [
    BuddyExpression::Neutral,
    BuddyExpression::Happy,
    BuddyExpression::Focused,
    BuddyExpression::Bored,
    BuddyExpression::Sleeping,
    BuddyExpression::Angry,
    BuddyExpression::Confused,
    BuddyExpression::Shocked,
    BuddyExpression::Suspicious,
    BuddyExpression::Sad,
    BuddyExpression::Dizzy,
    BuddyExpression::Screaming,
    BuddyExpression::Smug,
    BuddyExpression::Curious,
    BuddyExpression::Exhausted,
    BuddyExpression::Glitched,
];

impl BuddyExpression {
    /// Returns a concise human-readable name for the debug overlay.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Neutral => "Neutral",
            Self::Happy => "Happy",
            Self::Focused => "Focused",
            Self::Bored => "Bored",
            Self::Sleeping => "Sleeping",
            Self::Angry => "Angry",
            Self::Confused => "Confused",
            Self::Shocked => "Shocked",
            Self::Suspicious => "Suspicious",
            Self::Sad => "Sad",
            Self::Dizzy => "Dizzy",
            Self::Screaming => "Screaming",
            Self::Smug => "Smug",
            Self::Curious => "Curious",
            Self::Exhausted => "Exhausted",
            Self::Glitched => "Glitched",
        }
    }
}

/// Bounded internal personality traits in `0.0..=1.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuddyProps {
    pub energy: f32,
    pub curiosity: f32,
    pub irritation: f32,
    pub mood: f32,
}

impl Default for BuddyProps {
    fn default() -> Self {
        Self {
            energy: 0.85,
            curiosity: 0.50,
            irritation: 0.05,
            mood: 0.65,
        }
    }
}

impl BuddyProps {
    /// Adjusts `energy`, clamping to `0.0..=1.0`.
    pub fn adjust_energy(&mut self, delta: f32) {
        self.energy = (self.energy + delta).clamp(0.0, 1.0);
    }

    /// Adjusts `curiosity`, clamping to `0.0..=1.0`.
    pub fn adjust_curiosity(&mut self, delta: f32) {
        self.curiosity = (self.curiosity + delta).clamp(0.0, 1.0);
    }

    /// Adjusts `irritation`, clamping to `0.0..=1.0`.
    pub fn adjust_irritation(&mut self, delta: f32) {
        self.irritation = (self.irritation + delta).clamp(0.0, 1.0);
    }

    /// Adjusts `mood`, clamping to `0.0..=1.0`.
    pub fn adjust_mood(&mut self, delta: f32) {
        self.mood = (self.mood + delta).clamp(0.0, 1.0);
    }

    /// Smoothly decays all traits toward their resting baselines over `dt` seconds.
    pub fn decay(&mut self, dt_secs: f32) {
        let dt = dt_secs.clamp(0.0, 1.0);
        if dt <= 0.0 {
            return;
        }
        let ease = |val: f32, target: f32, rate: f32| -> f32 {
            let factor = 1.0 - (-rate * dt).exp();
            (val + (target - val) * factor).clamp(0.0, 1.0)
        };
        self.energy = ease(self.energy, 0.85, 0.04);
        self.curiosity = ease(self.curiosity, 0.50, 0.12);
        self.irritation = ease(self.irritation, 0.05, 0.18);
        self.mood = ease(self.mood, 0.65, 0.06);
    }
}

/// Priority tiers governing which signal controls Buddy's face and voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PriorityTier {
    CriticalTimer = 100,
    DirectInteraction = 80,
    AppState = 60,
    DesktopSystem = 40,
    IdleAmbient = 20,
    StuntOrEgg = 10,
}

impl PriorityTier {
    /// Returns the numeric priority rank (`100` highest, `10` lowest).
    #[must_use]
    pub const fn rank(self) -> u8 {
        self as u8
    }

    /// Returns a human-readable tier label for diagnostics.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::CriticalTimer => "CriticalTimer(100)",
            Self::DirectInteraction => "DirectInteraction(80)",
            Self::AppState => "AppState(60)",
            Self::DesktopSystem => "DesktopSystem(40)",
            Self::IdleAmbient => "IdleAmbient(20)",
            Self::StuntOrEgg => "StuntOrEgg(10)",
        }
    }
}

impl PartialOrd for PriorityTier {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PriorityTier {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.rank().cmp(&other.rank())
    }
}

/// Application lifecycle and user-action events sent into [`BuddyEngine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuddyAppEvent {
    AppStarted,
    FocusStarted,
    TimerPaused,
    TimerResumed,
    FocusCompleted { all_tasks_done: bool },
    BreakStarted,
    BreakEnded,
    TaskCreated,
    TaskCompleted { all_done: bool },
    ReminderTriggered,
    ReminderDismissed,
    ThemeChanged,
    SettingsOpened,
    AppClosing,
    /// A task was deleted (not completed).
    TaskDeleted,
    /// A focus phase ended early: reset, skipped or quit.
    FocusAbandoned,
    /// A care nudge is due: Buddy says it with a matching face.
    CareNudge(Care),
}

/// Local desktop/system sensor events fed into [`BuddyEngine::apply_system_event`].
///
/// The one definition lives in [`crate::system_sense`] next to the poller that
/// produces the events.
pub use crate::system_sense::BuddySystemEvent;

/// Per-frame environment snapshot passed to [`BuddyEngine::tick`].
#[derive(Clone, Debug)]
pub struct BuddyTickContext {
    pub now: Instant,
    pub local_now: chrono::NaiveDateTime,
    pub focus_running: bool,
    pub break_running: bool,
    pub paused: bool,
    pub desktop_idle: Option<Duration>,
    pub pointer_offset: Option<egui::Vec2>,
    pub hovered: bool,
    pub wordmark_hovered: bool,
    pub reduced_motion: bool,
    /// Open tasks, when known: idle chatter mentions them.
    pub open_tasks: Option<i64>,
}

/// Resolved visual frame consumed by [`paint_buddy`] and [`render_dialogue_slot`].
#[derive(Clone, Debug, PartialEq)]
pub struct BuddyFrame {
    pub expression: BuddyExpression,
    pub scale: egui::Vec2,
    pub offset: egui::Vec2,
    pub gaze: egui::Vec2,
    pub blink: bool,
    pub sleeping_z: bool,
    pub retro_shades: bool,
    pub party_hat: bool,
    pub eat_progress: Option<f32>,
    pub eat_stuck: bool,
    pub reconstruct: Option<f32>,
    pub gravity_slump: f32,
    pub overheat_tint: f32,
    pub speech: Option<String>,
    pub active_tier: PriorityTier,
}

#[derive(Clone, Debug)]
struct TimedReaction {
    tier: PriorityTier,
    expression: BuddyExpression,
    speech: Option<String>,
    until: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum EatPhase {
    Stretch(Instant),
    Stuck(Instant),
    Shrink(Instant),
}

/// Stateful personality arbitrator, stunt coordinator, and animation driver.
#[derive(Debug)]
pub struct BuddyEngine {
    born: Instant,
    last_tick: Instant,
    last_activity: Instant,
    props: BuddyProps,
    reaction: Option<TimedReaction>,
    eating: Option<EatPhase>,
    reconstruct_until: Option<Instant>,
    squish_until: Option<Instant>,
    dizzy_until: Option<Instant>,
    wake_stretch_until: Option<Instant>,
    bite_until: Option<Instant>,
    konami_glitch_until: Option<Instant>,
    shades_until: Option<Instant>,
    overheat_until: Option<Instant>,
    overheat_peak: f32,
    yawn_started: Option<Instant>,
    sleeping: bool,
    sleep_started: Option<Instant>,
    bored_notified: bool,
    midnight_notified: bool,
    party_hat: bool,
    reduced_motion: bool,
    debug_open: bool,
    gaze: egui::Vec2,
    click_times: Vec<Instant>,
    sidebar_toggles: Vec<Instant>,
    tease_flips: Vec<Instant>,
    prev_pointer_offset: Option<egui::Vec2>,
    last_pointer_moved_at: Instant,
    prev_pointer_vel: Option<egui::Vec2>,
    prev_desktop_idle: Option<Duration>,
    wordmark_hover_since: Option<Instant>,
    konami_progress: usize,
    next_ambient_micro: Instant,
    ambient_micro_idx: usize,
    /// Ambient moments so far: they take turns between care, context and quirky faces.
    ambient_count: usize,
    /// Next turn per line pool, keyed by the pool's first line.
    line_turns: std::collections::HashMap<&'static str, usize>,
    /// Focuses completed since start, for the marathon dizzy spell.
    focus_completions: u32,
    /// Secrets found since the app last collected them.
    discovered: Vec<Secret>,
}

impl Default for BuddyEngine {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl BuddyEngine {
    /// Creates a new [`BuddyEngine`] anchored at `now`.
    #[must_use]
    pub fn new(now: Instant) -> Self {
        Self {
            born: now,
            last_tick: now,
            last_activity: now,
            props: BuddyProps::default(),
            reaction: None,
            eating: None,
            reconstruct_until: None,
            squish_until: None,
            dizzy_until: None,
            wake_stretch_until: None,
            bite_until: None,
            konami_glitch_until: None,
            shades_until: None,
            overheat_until: None,
            overheat_peak: 0.0,
            yawn_started: None,
            sleeping: false,
            sleep_started: None,
            bored_notified: false,
            midnight_notified: false,
            party_hat: false,
            reduced_motion: false,
            debug_open: false,
            gaze: egui::Vec2::ZERO,
            click_times: Vec::new(),
            sidebar_toggles: Vec::new(),
            tease_flips: Vec::new(),
            prev_pointer_offset: None,
            last_pointer_moved_at: now,
            prev_pointer_vel: None,
            prev_desktop_idle: None,
            wordmark_hover_since: None,
            konami_progress: 0,
            next_ambient_micro: now + AMBIENT_EVERY,
            ambient_micro_idx: 0,
            ambient_count: 0,
            line_turns: std::collections::HashMap::new(),
            focus_completions: 0,
            discovered: Vec::new(),
        }
    }

    /// Returns a snapshot of Buddy's internal personality traits.
    #[must_use]
    pub fn props(&self) -> BuddyProps {
        self.props
    }

    /// Returns `true` when the `Ctrl+Alt+B` diagnostics overlay is open.
    #[must_use]
    pub fn debug_open(&self) -> bool {
        self.debug_open
    }

    /// The secrets found since the last call, for the app to store and announce.
    pub fn take_discoveries(&mut self) -> Vec<Secret> {
        std::mem::take(&mut self.discovered)
    }

    fn discover(&mut self, secret: Secret) {
        if !self.discovered.contains(&secret) {
            self.discovered.push(secret);
        }
    }

    /// The next line of `pool`: the classic first line first, then the rest in turn.
    fn line(&mut self, pool: &'static [&'static str]) -> &'static str {
        let Some(&first) = pool.first() else {
            return "";
        };
        let turn = self.line_turns.entry(first).or_insert(0);
        let line = pool[*turn % pool.len()];
        *turn += 1;
        line
    }

    /// Handles an application lifecycle or user action event.
    pub fn on_app_event(&mut self, ev: BuddyAppEvent, now: Instant) {
        self.wake_from_sleep(now, false);
        match ev {
            BuddyAppEvent::AppStarted => {
                let line = self.line(HELLO);
                self.set_reaction(
                    PriorityTier::AppState,
                    BuddyExpression::Neutral,
                    Some(line),
                    now,
                    Duration::from_secs(4),
                );
            }
            BuddyAppEvent::FocusStarted
            | BuddyAppEvent::TimerResumed
            | BuddyAppEvent::TimerPaused
            | BuddyAppEvent::FocusCompleted { .. }
            | BuddyAppEvent::BreakStarted
            | BuddyAppEvent::BreakEnded
            | BuddyAppEvent::FocusAbandoned => self.handle_timer_app_event(ev, now),
            BuddyAppEvent::TaskCreated
            | BuddyAppEvent::TaskDeleted
            | BuddyAppEvent::TaskCompleted { .. } => self.handle_task_event(ev, now),
            BuddyAppEvent::ReminderTriggered => {
                self.eating = None;
                self.props.adjust_curiosity(0.15);
                self.set_reaction(
                    PriorityTier::CriticalTimer,
                    BuddyExpression::Shocked,
                    Some("Psst. It's time."),
                    now,
                    Duration::from_secs(5),
                );
            }
            BuddyAppEvent::ReminderDismissed => self.set_reaction(
                PriorityTier::AppState,
                BuddyExpression::Neutral,
                Some("Fair enough."),
                now,
                Duration::from_secs(3),
            ),
            BuddyAppEvent::ThemeChanged => {
                if !self.reduced_motion {
                    self.reconstruct_until = Some(now + RECONSTRUCT_DURATION);
                }
                self.set_reaction(
                    PriorityTier::AppState,
                    BuddyExpression::Smug,
                    Some("New skin acquired."),
                    now,
                    Duration::from_secs(4),
                );
            }
            BuddyAppEvent::SettingsOpened => {
                self.props.adjust_curiosity(0.10);
                self.set_reaction(
                    PriorityTier::AppState,
                    BuddyExpression::Curious,
                    Some("What are you changing?"),
                    now,
                    Duration::from_secs(4),
                );
            }
            BuddyAppEvent::AppClosing => self.set_reaction(
                PriorityTier::AppState,
                BuddyExpression::Sad,
                Some("See you later."),
                now,
                Duration::from_secs(4),
            ),
            BuddyAppEvent::CareNudge((kind, line)) => self.set_reaction(
                PriorityTier::AppState,
                care_face(kind),
                Some(line),
                now,
                Duration::from_secs(8),
            ),
        }
    }

    fn handle_timer_app_event(&mut self, ev: BuddyAppEvent, now: Instant) {
        match ev {
            BuddyAppEvent::FocusStarted | BuddyAppEvent::TimerResumed => {
                self.eating = None;
                self.props.adjust_mood(0.05);
                let line = self.line(LOCKED_IN);
                self.set_reaction(
                    PriorityTier::CriticalTimer,
                    BuddyExpression::Focused,
                    Some(line),
                    now,
                    Duration::from_secs(4),
                );
            }
            BuddyAppEvent::TimerPaused => self.set_reaction(
                PriorityTier::AppState,
                BuddyExpression::Confused,
                Some("Intermission?"),
                now,
                Duration::from_secs(4),
            ),
            BuddyAppEvent::FocusCompleted { all_tasks_done } => {
                self.handle_focus_completed(all_tasks_done, now);
            }
            BuddyAppEvent::BreakStarted => {
                self.props.adjust_energy(0.10);
                self.props.adjust_mood(0.10);
                let line = self.line(BREAK_START);
                self.set_reaction(
                    PriorityTier::AppState,
                    BuddyExpression::Happy,
                    Some(line),
                    now,
                    Duration::from_secs(4),
                );
            }
            BuddyAppEvent::BreakEnded => {
                let line = self.line(BREAK_END);
                self.set_reaction(
                    PriorityTier::AppState,
                    BuddyExpression::Suspicious,
                    Some(line),
                    now,
                    Duration::from_secs(4),
                );
            }
            BuddyAppEvent::FocusAbandoned => {
                self.props.adjust_mood(-0.05);
                let line = self.line(FOCUS_LEFT);
                self.set_reaction(
                    PriorityTier::AppState,
                    BuddyExpression::Sad,
                    Some(line),
                    now,
                    Duration::from_secs(4),
                );
            }
            _ => {}
        }
    }

    fn handle_focus_completed(&mut self, all_tasks_done: bool, now: Instant) {
        self.props.adjust_energy(-0.12);
        self.props.adjust_mood(0.18);
        self.focus_completions += 1;
        let marathon = self.focus_completions.is_multiple_of(MARATHON_EVERY);
        let (expr, speech) = if all_tasks_done {
            (BuddyExpression::Happy, self.line(ALL_DONE))
        } else if marathon {
            self.dizzy_until = Some(now + DIZZY_DURATION);
            (BuddyExpression::Dizzy, self.line(MARATHON))
        } else {
            (BuddyExpression::Happy, self.line(FOCUS_DONE))
        };
        self.set_reaction(
            PriorityTier::CriticalTimer,
            expr,
            Some(speech),
            now,
            Duration::from_secs(5),
        );
    }

    fn handle_task_event(&mut self, ev: BuddyAppEvent, now: Instant) {
        let (expr, line) = match ev {
            BuddyAppEvent::TaskCompleted { all_done } => {
                return self.handle_task_completed(all_done, now);
            }
            BuddyAppEvent::TaskCreated => {
                self.props.adjust_irritation(0.05);
                (BuddyExpression::Suspicious, self.line(TASK_NEW))
            }
            BuddyAppEvent::TaskDeleted => {
                self.props.adjust_mood(-0.04);
                (BuddyExpression::Sad, self.line(TASK_GONE))
            }
            _ => return,
        };
        self.set_reaction(
            PriorityTier::AppState,
            expr,
            Some(line),
            now,
            Duration::from_secs(4),
        );
    }

    fn handle_task_completed(&mut self, all_done: bool, now: Instant) {
        self.props.adjust_mood(0.12);
        let (expr, speech) = if all_done {
            (BuddyExpression::Happy, self.line(ALL_DONE))
        } else {
            (BuddyExpression::Smug, self.line(TASK_DONE))
        };
        self.set_reaction(
            PriorityTier::AppState,
            expr,
            Some(speech),
            now,
            Duration::from_secs(4),
        );
    }

    /// Processes a local Linux desktop/system sensor event at Tier 40 (`DesktopSystem`).
    pub fn apply_system_event(&mut self, ev: BuddySystemEvent, now: Instant) {
        let (expr, speech) = match ev {
            BuddySystemEvent::PowerPlugged => {
                self.props.adjust_energy(0.18);
                self.props.adjust_mood(0.08);
                (BuddyExpression::Happy, "Juiced up.".to_owned())
            }
            BuddySystemEvent::BatteryLow(pct) => {
                self.props.adjust_energy(-0.25);
                self.props.adjust_mood(-0.10);
                if pct <= 5 {
                    (BuddyExpression::Screaming, format!("{pct}%! PLUG ME IN!"))
                } else {
                    (BuddyExpression::Exhausted, format!("Down to {pct}%."))
                }
            }
            BuddySystemEvent::WokeFromSuspend => {
                self.wake_from_sleep(now, true);
                self.props.adjust_curiosity(0.10);
                (BuddyExpression::Confused, "Was I out?".to_owned())
            }
            BuddySystemEvent::ExternalWallpaperChanged => {
                self.props.adjust_curiosity(0.15);
                (BuddyExpression::Curious, "New backdrop?".to_owned())
            }
            BuddySystemEvent::DesktopColorSchemeChanged { dark } => {
                self.props.adjust_curiosity(0.10);
                let line = if dark { "Lights out." } else { "Lights on." };
                (BuddyExpression::Curious, line.to_owned())
            }
            BuddySystemEvent::SystemDndChanged(dnd) => {
                if dnd {
                    self.props.adjust_irritation(-0.05);
                    (BuddyExpression::Focused, "Quiet hours.".to_owned())
                } else {
                    self.props.adjust_curiosity(0.05);
                    (BuddyExpression::Neutral, "Noise is back.".to_owned())
                }
            }
            BuddySystemEvent::HighCpuLoad(pct) => {
                self.props.adjust_irritation(0.15);
                self.props.adjust_energy(-0.08);
                self.overheat_peak = ((f32::from(pct) - 70.0) / 30.0).clamp(0.25, 1.0);
                self.overheat_until = Some(now + OVERHEAT_DURATION);
                (BuddyExpression::Angry, format!("Running hot ({pct}%)."))
            }
            BuddySystemEvent::NetworkStateChanged { online } => {
                if online {
                    self.props.adjust_mood(0.06);
                    (BuddyExpression::Happy, "Back online.".to_owned())
                } else {
                    self.props.adjust_mood(-0.08);
                    self.props.adjust_curiosity(0.08);
                    (BuddyExpression::Confused, "No signal.".to_owned())
                }
            }
        };
        self.set_reaction(
            PriorityTier::DesktopSystem,
            expr,
            Some(&speech),
            now,
            Duration::from_secs(4),
        );
    }

    /// Handles a direct click on Buddy's body.
    pub fn on_buddy_click(&mut self, now: Instant) {
        self.wake_from_sleep(now, true);
        if self.try_rescue_wordmark(now) {
            return;
        }
        self.click_times
            .retain(|&t| now.saturating_duration_since(t) <= CLICK_BURST_WINDOW);
        self.click_times.push(now);

        if self.click_times.len() >= 5 {
            self.click_times.clear();
            self.props.adjust_irritation(0.20);
            self.dizzy_until = Some(now + DIZZY_DURATION);
            self.discover(Secret::Spin);
            self.set_reaction(
                PriorityTier::DirectInteraction,
                BuddyExpression::Dizzy,
                Some("Too fast."),
                now,
                DIZZY_DURATION,
            );
            return;
        }

        if self.click_times.len() >= 3 {
            self.props.adjust_irritation(0.14);
            self.discover(Secret::Poke);
            self.set_reaction(
                PriorityTier::DirectInteraction,
                BuddyExpression::Angry,
                Some("I am not a button."),
                now,
                Duration::from_secs(3),
            );
        } else {
            self.props.adjust_curiosity(0.12);
            let line = if self.click_times.len() == 2 {
                "Stop poking."
            } else {
                "Yes?"
            };
            let expr = if self.click_times.len() == 2 {
                BuddyExpression::Suspicious
            } else {
                BuddyExpression::Curious
            };
            self.set_reaction(
                PriorityTier::DirectInteraction,
                expr,
                Some(line),
                now,
                Duration::from_millis(2400),
            );
        }
    }

    fn try_rescue_wordmark(&mut self, now: Instant) -> bool {
        let Some(phase) = self.eating else {
            return false;
        };
        let stuck = match phase {
            EatPhase::Stuck(_) => true,
            EatPhase::Stretch(start) => now.saturating_duration_since(start) >= EAT_STRETCH,
            EatPhase::Shrink(_) => return true,
        };
        if stuck {
            self.eating = Some(EatPhase::Shrink(now));
            self.props.adjust_mood(0.05);
            return true;
        }
        false
    }

    /// Triggers the eat-the-wordmark stunt when clicking `deskbuddy.`.
    pub fn on_wordmark_click(&mut self, focus_running: bool, reduced_motion: bool, now: Instant) {
        self.wake_from_sleep(now, false);
        self.reduced_motion = reduced_motion;
        if focus_running || reduced_motion {
            return;
        }
        if self.eating.is_none() {
            self.eating = Some(EatPhase::Stretch(now));
            self.discover(Secret::Snack);
        }
    }

    /// Records sidebar collapse toggles and triggers a squish/escape on rapid bursts.
    pub fn on_sidebar_toggled(&mut self, reduced_motion: bool, now: Instant) {
        self.wake_from_sleep(now, false);
        self.reduced_motion = reduced_motion;
        self.sidebar_toggles
            .retain(|&t| now.saturating_duration_since(t) <= SIDEBAR_SQUISH_WINDOW);
        self.sidebar_toggles.push(now);
        if self.sidebar_toggles.len() >= 3 && !reduced_motion {
            self.sidebar_toggles.clear();
            self.squish_until = Some(now + SQUISH_DURATION);
            self.discover(Secret::Squish);
            self.set_reaction(
                PriorityTier::DirectInteraction,
                BuddyExpression::Shocked,
                Some("Personal space."),
                now,
                Duration::from_millis(2200),
            );
        }
    }

    /// Processes keyboard shortcut / easter-egg sequences (`Ctrl+Alt+B`, Konami code).
    pub fn on_key_sequence(&mut self, key: egui::Key, modifiers: egui::Modifiers, now: Instant) {
        self.wake_from_sleep(now, false);
        if modifiers.ctrl && modifiers.alt && key == egui::Key::B {
            self.debug_open = !self.debug_open;
            if self.debug_open {
                self.discover(Secret::UnderTheHood);
            }
            return;
        }
        if modifiers.ctrl || modifiers.alt || modifiers.command {
            return;
        }
        if KONAMI_SEQ.get(self.konami_progress) == Some(&key) {
            self.konami_progress += 1;
            if self.konami_progress == KONAMI_SEQ.len() {
                self.konami_progress = 0;
                self.konami_glitch_until = Some(now + KONAMI_GLITCH_DURATION);
                self.shades_until = Some(now + KONAMI_GLITCH_DURATION + KONAMI_SHADES_DURATION);
                self.discover(Secret::CheatCode);
                self.set_reaction(
                    PriorityTier::StuntOrEgg,
                    BuddyExpression::Smug,
                    Some("Cheat code accepted."),
                    now,
                    KONAMI_GLITCH_DURATION + Duration::from_secs(4),
                );
            }
        } else if key == KONAMI_SEQ[0] {
            self.konami_progress = 1;
        } else {
            self.konami_progress = 0;
        }
    }

    /// Advances personality decay, pointer tracking, idle sleep, and ambient cycles.
    pub fn tick(&mut self, ctx: &BuddyTickContext) {
        let dt = ctx
            .now
            .saturating_duration_since(self.last_tick)
            .as_secs_f32();
        self.last_tick = ctx.now;
        self.props.decay(dt);
        self.reduced_motion = ctx.reduced_motion;

        if ctx.reduced_motion {
            self.reconstruct_until = None;
            self.squish_until = None;
            self.wake_stretch_until = None;
            self.eating = None;
        }

        self.expire_timers(ctx.now);
        self.commit_eating_transitions(ctx.now);
        self.update_calendar_and_midnight(ctx);

        if ctx.focus_running {
            self.eating = None;
            self.yawn_started = None;
            self.sleeping = false;
            self.gaze = egui::Vec2::ZERO;
            self.tease_flips.clear();
            self.wordmark_hover_since = None;
            self.last_activity = ctx.now;
            self.prev_desktop_idle = ctx.desktop_idle;
            return;
        }

        self.update_pointer_and_teasing(ctx);
        self.update_idle_and_sleep(ctx);
        self.update_wordmark_dwell(ctx);
        self.update_ambient_micro(ctx);
        self.prev_desktop_idle = ctx.desktop_idle;
    }

    fn expire_timers(&mut self, now: Instant) {
        if self.reaction.as_ref().is_some_and(|r| now >= r.until) {
            self.reaction = None;
        }
        if self.reconstruct_until.is_some_and(|u| now >= u) {
            self.reconstruct_until = None;
        }
        if self.squish_until.is_some_and(|u| now >= u) {
            self.squish_until = None;
        }
        if self.dizzy_until.is_some_and(|u| now >= u) {
            self.dizzy_until = None;
        }
        if self.wake_stretch_until.is_some_and(|u| now >= u) {
            self.wake_stretch_until = None;
        }
        if self.bite_until.is_some_and(|u| now >= u) {
            self.bite_until = None;
        }
        if self.konami_glitch_until.is_some_and(|u| now >= u) {
            self.konami_glitch_until = None;
        }
        if self.shades_until.is_some_and(|u| now >= u) {
            self.shades_until = None;
        }
        if self.overheat_until.is_some_and(|u| now >= u) {
            self.overheat_until = None;
            self.overheat_peak = 0.0;
        }
    }

    fn commit_eating_transitions(&mut self, now: Instant) {
        let Some(phase) = self.eating else { return };
        match phase {
            EatPhase::Stretch(start) if now.saturating_duration_since(start) >= EAT_STRETCH => {
                self.eating = Some(EatPhase::Stuck(now));
                self.discover(Secret::Help);
            }
            EatPhase::Stuck(since) if now.saturating_duration_since(since) >= EAT_STUCK_LIMIT => {
                self.eating = Some(EatPhase::Shrink(now));
            }
            EatPhase::Shrink(start) if now.saturating_duration_since(start) >= EAT_SHRINK => {
                self.eating = None;
                self.set_reaction(
                    PriorityTier::DirectInteraction,
                    BuddyExpression::Smug,
                    Some("...what?"),
                    now,
                    Duration::from_secs(3),
                );
            }
            _ => {}
        }
    }

    fn update_calendar_and_midnight(&mut self, ctx: &BuddyTickContext) {
        let party_hat = ctx.local_now.month() == 4 && ctx.local_now.day() == 1;
        if party_hat && !self.party_hat {
            self.discover(Secret::PartyHat);
        }
        self.party_hat = party_hat;
        let is_midnight = ctx.local_now.hour() < 4;
        if is_midnight && !ctx.focus_running && !self.midnight_notified {
            self.midnight_notified = true;
            self.discover(Secret::NightOwl);
            self.props.adjust_energy(-0.10);
            self.set_reaction(
                PriorityTier::DesktopSystem,
                BuddyExpression::Exhausted,
                Some("Still awake?"),
                ctx.now,
                Duration::from_secs(5),
            );
        } else if !is_midnight {
            self.midnight_notified = false;
        }
    }

    fn update_pointer_and_teasing(&mut self, ctx: &BuddyTickContext) {
        let Some(offset) = ctx.pointer_offset else {
            self.gaze = if self.sleeping {
                egui::Vec2::ZERO
            } else {
                self.ambient_glance(ctx.now)
            };
            self.prev_pointer_offset = None;
            self.prev_pointer_vel = None;
            return;
        };

        let moved = self
            .prev_pointer_offset
            .is_some_and(|prev| (offset - prev).length() > 1.5);
        if moved {
            self.last_pointer_moved_at = ctx.now;
            self.wake_from_sleep(ctx.now, true);
        }

        let close_range = offset.length() < CURSOR_PROXIMITY;
        let pointer_active = ctx
            .now
            .saturating_duration_since(self.last_pointer_moved_at)
            <= CURSOR_STATIONARY_AFTER;
        if self.sleeping {
            self.gaze = egui::Vec2::ZERO;
        } else if close_range || pointer_active {
            let norm = offset / CURSOR_GAZE_RADIUS;
            let len = norm.length();
            self.gaze = if len > 1.0 { norm / len } else { norm };
            if close_range && ctx.hovered {
                self.props.adjust_curiosity(0.01);
            }
        } else {
            self.gaze = self.ambient_glance(ctx.now);
        }

        self.tease_flips
            .retain(|&t| ctx.now.saturating_duration_since(t) <= TEASE_WINDOW);
        if ctx.hovered {
            if let Some(prev) = self.prev_pointer_offset {
                let delta = offset - prev;
                if delta.length() > 1.0 {
                    if let Some(prev_vel) = self.prev_pointer_vel {
                        if delta.dot(prev_vel) < 0.0 {
                            self.tease_flips.push(ctx.now);
                        }
                    }
                    self.prev_pointer_vel = Some(delta);
                }
            }
        } else {
            self.prev_pointer_vel = None;
        }
        self.prev_pointer_offset = Some(offset);

        if self.tease_flips.len() >= 4 {
            self.tease_flips.clear();
            self.props.adjust_irritation(0.35);
            self.bite_until = Some(ctx.now + BITE_DURATION);
            self.discover(Secret::Bite);
            self.set_reaction(
                PriorityTier::DirectInteraction,
                BuddyExpression::Shocked,
                Some("Nom."),
                ctx.now,
                BITE_DURATION,
            );
        }
    }

    fn update_idle_and_sleep(&mut self, ctx: &BuddyTickContext) {
        if ctx.break_running || ctx.paused || self.eating.is_some() {
            self.yawn_started = None;
            self.sleeping = false;
            self.bored_notified = false;
            return;
        }

        let desktop_returned = ctx.desktop_idle.is_some_and(|d| d < Duration::from_secs(5))
            && (self.sleeping
                || self.yawn_started.is_some()
                || self
                    .prev_desktop_idle
                    .is_some_and(|p| p >= Duration::from_secs(5)));

        if desktop_returned {
            self.wake_from_sleep(ctx.now, self.sleeping);
            return;
        }

        if self.sleeping {
            return;
        }

        let internal_idle = ctx.now.saturating_duration_since(self.last_activity);
        let effective_idle = ctx
            .desktop_idle
            .map_or(internal_idle, |d| d.max(internal_idle));

        if let Some(yawn_start) = self.yawn_started {
            if ctx.now.saturating_duration_since(yawn_start) >= YAWN_DURATION {
                self.yawn_started = None;
                self.sleeping = true;
                self.sleep_started = Some(ctx.now);
            }
            return;
        }

        if effective_idle >= IDLE_SLEEP_AFTER {
            self.yawn_started = Some(ctx.now);
            return;
        }

        if effective_idle >= BOREDOM_AFTER && !self.bored_notified {
            self.bored_notified = true;
            self.props.adjust_mood(-0.06);
            self.set_reaction(
                PriorityTier::IdleAmbient,
                BuddyExpression::Bored,
                Some("Nothing to do?"),
                ctx.now,
                Duration::from_secs(3),
            );
        }
    }

    fn update_wordmark_dwell(&mut self, ctx: &BuddyTickContext) {
        if ctx.wordmark_hovered && !ctx.reduced_motion && !ctx.break_running && !ctx.paused {
            let since = *self.wordmark_hover_since.get_or_insert(ctx.now);
            if ctx.now.saturating_duration_since(since) >= WORDMARK_DWELL_AFTER
                && self.eating.is_none()
            {
                self.wordmark_hover_since = None;
                self.eating = Some(EatPhase::Stretch(ctx.now));
            }
        } else {
            self.wordmark_hover_since = None;
        }
    }

    fn update_ambient_micro(&mut self, ctx: &BuddyTickContext) {
        if ctx.paused
            || self.sleeping
            || self.yawn_started.is_some()
            || self.wake_stretch_until.is_some_and(|u| ctx.now < u)
        {
            return;
        }
        if self.eating.is_some() || ctx.now < self.next_ambient_micro {
            return;
        }
        self.next_ambient_micro = ctx.now + AMBIENT_EVERY;
        self.ambient_count += 1;
        let n = self.ambient_count;
        if ctx.break_running {
            // the break is the care moment: get up, drink, look away, breathe. AppState,
            // so the line shows over the break's resting face
            let (kind, line) = break_care(n);
            self.set_reaction(
                PriorityTier::AppState,
                care_face(kind),
                Some(line),
                ctx.now,
                AMBIENT_LINE_HOLD,
            );
            return;
        }
        let (expr, line): (BuddyExpression, Option<String>) = match n % 3 {
            0 => {
                // a stride coprime with the list's length walks every care line, mixed kinds
                let (kind, line) = care::MESSAGES[(n / 3 * 7) % care::MESSAGES.len()];
                (care_face(kind), Some(line.to_owned()))
            }
            1 => {
                let (expr, line) = self.context_line(ctx, n);
                (expr, Some(line))
            }
            _ => {
                self.ambient_micro_idx = (self.ambient_micro_idx + 1) % AMBIENT.len();
                let (expr, line) = AMBIENT[self.ambient_micro_idx];
                (expr, line.map(str::to_owned))
            }
        };
        // a line needs time to be read; a face alone is a quick flicker
        let hold = if line.is_some() {
            AMBIENT_LINE_HOLD
        } else {
            Duration::from_millis(1600)
        };
        self.set_reaction(PriorityTier::IdleAmbient, expr, line.as_deref(), ctx.now, hold);
    }

    /// Idle chatter about the day: the time of day, or (every other turn) the task list.
    fn context_line(&mut self, ctx: &BuddyTickContext, n: usize) -> (BuddyExpression, String) {
        if (n / 3).is_multiple_of(2) {
            match ctx.open_tasks {
                Some(open) if open <= 0 => {
                    return (BuddyExpression::Smug, self.line(ALL_CLEAR).to_owned());
                }
                Some(open) => {
                    if let Some(hit) = tasks_line(open) {
                        return hit;
                    }
                }
                None => {}
            }
        }
        let (pool, expr) = day_pool(ctx.local_now.hour());
        (expr, self.line(pool).to_owned())
    }

    fn wake_from_sleep(&mut self, now: Instant, allow_stretch: bool) {
        let was_asleep = self.sleeping;
        self.sleeping = false;
        self.sleep_started = None;
        self.yawn_started = None;
        self.bored_notified = false;
        self.last_activity = now;
        if was_asleep {
            self.next_ambient_micro = now + AMBIENT_EVERY;
            if allow_stretch && !self.reduced_motion {
                self.wake_stretch_until = Some(now + WAKE_STRETCH_DURATION);
            }
        }
    }

    fn set_reaction(
        &mut self,
        tier: PriorityTier,
        expression: BuddyExpression,
        speech: Option<&str>,
        now: Instant,
        hold: Duration,
    ) {
        if let Some(existing) = &self.reaction {
            if now < existing.until && existing.tier > tier {
                return;
            }
        }
        self.reaction = Some(TimedReaction {
            tier,
            expression,
            speech: speech.map(str::to_owned),
            until: now + hold,
        });
    }

    /// Computes the immutable [`BuddyFrame`] for rendering at `now`.
    #[must_use]
    pub fn frame(
        &self,
        now: Instant,
        focus_running: bool,
        break_running: bool,
        paused: bool,
    ) -> BuddyFrame {
        let (eat_progress, eat_stuck, eat_expr, eat_speech) =
            self.evaluate_eating(now, focus_running);
        let (expression, speech, active_tier) = self.resolve_expression_and_speech(
            now,
            focus_running,
            break_running,
            paused,
            eat_expr,
            eat_speech,
        );
        let (scale, offset) =
            self.compute_scale_and_offset(now, eat_progress, eat_stuck, focus_running);
        let reconstruct = if self.reduced_motion {
            None
        } else {
            self.reconstruct_until.filter(|&u| now < u).map(|u| {
                let rem = u.saturating_duration_since(now).as_secs_f32();
                (1.0 - rem / RECONSTRUCT_DURATION.as_secs_f32()).clamp(0.0, 1.0)
            })
        };
        let gravity_slump = self.compute_gravity_slump(now);
        let overheat_tint = self.compute_overheat(now);
        let retro_shades = self.shades_until.is_some_and(|u| now < u)
            && self.konami_glitch_until.is_none_or(|u| now >= u);
        let sleeping_z = expression == BuddyExpression::Sleeping
            || (self.sleeping && !focus_running && !break_running && !paused);
        let blink = self.is_blinking(now, expression, sleeping_z);
        let gaze = if focus_running || sleeping_z {
            egui::Vec2::ZERO
        } else {
            self.gaze
        };

        BuddyFrame {
            expression,
            scale,
            offset,
            gaze,
            blink,
            sleeping_z,
            retro_shades,
            party_hat: self.party_hat,
            eat_progress,
            eat_stuck,
            reconstruct,
            gravity_slump,
            overheat_tint,
            speech,
            active_tier,
        }
    }

    fn evaluate_eating(
        &self,
        now: Instant,
        focus_running: bool,
    ) -> (Option<f32>, bool, Option<BuddyExpression>, Option<String>) {
        if focus_running || self.reduced_motion {
            return (None, false, None, None);
        }
        let Some(phase) = self.eating else {
            return (None, false, None, None);
        };
        match phase {
            EatPhase::Stretch(start) => {
                let elapsed = now.saturating_duration_since(start);
                if elapsed < EAT_STRETCH {
                    let p = (elapsed.as_secs_f32() / EAT_STRETCH.as_secs_f32()).clamp(0.0, 1.0);
                    (Some(p), false, Some(BuddyExpression::Shocked), None)
                } else {
                    (
                        Some(1.0),
                        true,
                        Some(BuddyExpression::Screaming),
                        Some("HELP!".to_owned()),
                    )
                }
            }
            EatPhase::Stuck(since) => {
                let elapsed = now.saturating_duration_since(since);
                if elapsed < EAT_STUCK_LIMIT {
                    (
                        Some(1.0),
                        true,
                        Some(BuddyExpression::Screaming),
                        Some("HELP!".to_owned()),
                    )
                } else {
                    (
                        Some(1.0),
                        false,
                        Some(BuddyExpression::Happy),
                        Some("Fine.".to_owned()),
                    )
                }
            }
            EatPhase::Shrink(start) => {
                let elapsed = now.saturating_duration_since(start);
                if elapsed < EAT_SHRINK {
                    let p =
                        1.0 - (elapsed.as_secs_f32() / EAT_SHRINK.as_secs_f32()).clamp(0.0, 1.0);
                    (Some(p), false, Some(BuddyExpression::Happy), None)
                } else {
                    (
                        None,
                        false,
                        Some(BuddyExpression::Smug),
                        Some("...what?".to_owned()),
                    )
                }
            }
        }
    }

    fn resolve_expression_and_speech(
        &self,
        now: Instant,
        focus_running: bool,
        break_running: bool,
        paused: bool,
        eat_expr: Option<BuddyExpression>,
        eat_speech: Option<String>,
    ) -> (BuddyExpression, Option<String>, PriorityTier) {
        let active_reaction = self.reaction.as_ref().filter(|r| now < r.until);
        let reaction_at = |tier: PriorityTier| {
            active_reaction
                .filter(|r| r.tier == tier)
                .map(|r| (r.expression, r.speech.clone(), r.tier))
        };

        if let Some(hit) = reaction_at(PriorityTier::CriticalTimer) {
            return hit;
        }
        if focus_running {
            return (BuddyExpression::Focused, None, PriorityTier::CriticalTimer);
        }
        if let Some(hit) = reaction_at(PriorityTier::DirectInteraction) {
            return hit;
        }
        if let Some(hit) = reaction_at(PriorityTier::AppState) {
            return hit;
        }
        if paused {
            return (BuddyExpression::Confused, None, PriorityTier::AppState);
        }
        if break_running {
            return (BuddyExpression::Happy, None, PriorityTier::AppState);
        }
        if let Some(hit) = reaction_at(PriorityTier::DesktopSystem) {
            return hit;
        }
        if let Some(hit) = reaction_at(PriorityTier::IdleAmbient) {
            return hit;
        }
        if let Some(expr) = self.evaluate_sleep_or_yawn(now) {
            return (expr, None, PriorityTier::IdleAmbient);
        }
        if self.wake_stretch_until.is_some_and(|u| now < u) {
            return (BuddyExpression::Happy, None, PriorityTier::IdleAmbient);
        }
        if self.konami_glitch_until.is_some_and(|u| now < u) {
            return (
                BuddyExpression::Glitched,
                Some("0xDEADBEEF".to_owned()),
                PriorityTier::StuntOrEgg,
            );
        }
        if let Some(expr) = eat_expr {
            return (expr, eat_speech, PriorityTier::StuntOrEgg);
        }
        if let Some(hit) = reaction_at(PriorityTier::StuntOrEgg) {
            return hit;
        }
        if self.gaze != egui::Vec2::ZERO && self.props.curiosity > 0.52 {
            return (BuddyExpression::Curious, None, PriorityTier::IdleAmbient);
        }
        let resting = if self.bored_notified {
            BuddyExpression::Bored
        } else {
            BuddyExpression::Neutral
        };
        (resting, None, PriorityTier::IdleAmbient)
    }

    fn evaluate_sleep_or_yawn(&self, now: Instant) -> Option<BuddyExpression> {
        if self.sleeping {
            if let Some(since) = self.sleep_started {
                let secs = now.saturating_duration_since(since).as_secs();
                if secs > 10 && secs % 45 < 3 {
                    return Some(BuddyExpression::Happy);
                }
            }
            return Some(BuddyExpression::Sleeping);
        }
        if let Some(yawn_start) = self.yawn_started {
            if now.saturating_duration_since(yawn_start) >= YAWN_DURATION {
                return Some(BuddyExpression::Sleeping);
            }
            return Some(BuddyExpression::Exhausted);
        }
        None
    }

    fn compute_scale_and_offset(
        &self,
        now: Instant,
        eat_progress: Option<f32>,
        eat_stuck: bool,
        focus_running: bool,
    ) -> (egui::Vec2, egui::Vec2) {
        if self.reduced_motion {
            return (egui::Vec2::splat(1.0), egui::Vec2::ZERO);
        }
        if let Some(p) = eat_progress {
            let s = if eat_stuck {
                1.0
            } else {
                p * p * (3.0 - 2.0 * p)
            };
            let sx = 1.0 + 1.15 * s;
            let sy = 1.0 - 0.12 * s;
            let ox = 0.55 * s;
            return (egui::vec2(sx, sy), egui::vec2(ox, 0.0));
        }
        if let Some(until) = self.squish_until.filter(|&u| now < u) {
            let rem =
                until.saturating_duration_since(now).as_secs_f32() / SQUISH_DURATION.as_secs_f32();
            let wave = (rem * std::f32::consts::PI).sin();
            return (
                egui::vec2(1.0 - 0.28 * wave, 1.0 + 0.24 * wave),
                egui::vec2(-0.12 * wave, 0.0),
            );
        }
        if let Some(until) = self.bite_until.filter(|&u| now < u) {
            let rem =
                until.saturating_duration_since(now).as_secs_f32() / BITE_DURATION.as_secs_f32();
            let lunge = (rem * std::f32::consts::PI).sin().max(0.0);
            return (
                egui::vec2(1.0 + 0.14 * lunge, 1.0 - 0.08 * lunge),
                egui::Vec2::ZERO,
            );
        }
        if let Some(until) = self.wake_stretch_until.filter(|&u| now < u) {
            let rem = until.saturating_duration_since(now).as_secs_f32()
                / WAKE_STRETCH_DURATION.as_secs_f32();
            let wave = (rem * std::f32::consts::PI).sin();
            return (
                egui::vec2(1.0 - 0.08 * wave, 1.0 + 0.12 * wave),
                egui::Vec2::ZERO,
            );
        }
        if focus_running || self.sleeping {
            return (egui::Vec2::splat(1.0), egui::Vec2::ZERO);
        }
        let t = now.saturating_duration_since(self.born).as_secs_f32();
        let breathe = (t * 1.8).sin() * 0.015;
        (egui::vec2(1.0 + breathe, 1.0 - breathe), egui::Vec2::ZERO)
    }

    fn compute_gravity_slump(&self, now: Instant) -> f32 {
        if self.reduced_motion {
            return 0.0;
        }
        if let Some(until) = self.dizzy_until.filter(|&u| now < u) {
            let rem =
                until.saturating_duration_since(now).as_secs_f32() / DIZZY_DURATION.as_secs_f32();
            return (rem * std::f32::consts::PI).sin().clamp(0.0, 1.0);
        }
        0.0
    }

    fn compute_overheat(&self, now: Instant) -> f32 {
        if let Some(until) = self.overheat_until.filter(|&u| now < u) {
            let rem = until.saturating_duration_since(now).as_secs_f32()
                / OVERHEAT_DURATION.as_secs_f32();
            return (self.overheat_peak * rem).clamp(0.0, 1.0);
        }
        0.0
    }

    fn ambient_glance(&self, now: Instant) -> egui::Vec2 {
        let secs = now.saturating_duration_since(self.born).as_secs();
        let slot = secs % 22;
        if slot >= 20 {
            let dir = ((secs / 22) % 3) as usize;
            match dir {
                0 => egui::vec2(-0.75, -0.15),
                1 => egui::vec2(0.75, -0.15),
                _ => egui::vec2(0.0, -0.65),
            }
        } else {
            egui::Vec2::ZERO
        }
    }

    fn is_blinking(&self, now: Instant, expr: BuddyExpression, sleeping_z: bool) -> bool {
        if sleeping_z
            || matches!(
                expr,
                BuddyExpression::Sleeping
                    | BuddyExpression::Dizzy
                    | BuddyExpression::Glitched
                    | BuddyExpression::Screaming
            )
        {
            return false;
        }
        let elapsed_ms = now.saturating_duration_since(self.born).as_millis();
        let period_ms = 5600_u128;
        let phase = elapsed_ms % period_ms;
        phase < BLINK_CLOSE.as_millis() && elapsed_ms >= period_ms
    }

    /// Returns `true` when Buddy is actively running a continuous frame animation.
    #[must_use]
    pub fn needs_animation_frame(&self, now: Instant) -> bool {
        if self.reduced_motion {
            return false;
        }
        self.eating.is_some()
            || self.yawn_started.is_some()
            || self.reconstruct_until.is_some_and(|u| now < u)
            || self.squish_until.is_some_and(|u| now < u)
            || self.dizzy_until.is_some_and(|u| now < u)
            || self.wake_stretch_until.is_some_and(|u| now < u)
            || self.bite_until.is_some_and(|u| now < u)
            || self.konami_glitch_until.is_some_and(|u| now < u)
            || self.overheat_until.is_some_and(|u| now < u)
    }

    /// Whether Buddy's idle breathing animates (it stops during a focus, asleep, or
    /// with reduced motion), so a visible Buddy needs steady frames.
    #[must_use]
    pub fn breathing(&self) -> bool {
        !self.reduced_motion && !self.sleeping
    }

    /// Returns the recommended repaint sleep interval until Buddy's next state change.
    #[must_use]
    pub fn next_wakeup(&self, now: Instant) -> Duration {
        if self.needs_animation_frame(now) {
            return Duration::from_millis(33);
        }
        let mut best = Duration::from_secs(2);
        if let Some(r) = &self.reaction {
            if r.until > now {
                best = best.min(r.until.saturating_duration_since(now));
            }
        }
        let period_ms = 5600_u128;
        let elapsed_ms = now.saturating_duration_since(self.born).as_millis();
        let phase = elapsed_ms % period_ms;
        let blink_rem = if phase < BLINK_CLOSE.as_millis() {
            BLINK_CLOSE.as_millis() - phase
        } else {
            period_ms - phase
        };
        best = best.min(Duration::from_millis(blink_rem as u64));
        best.clamp(Duration::from_millis(16), Duration::from_secs(4))
    }
}

/// Maps wordmark eating progress to the visible substring of `"deskbuddy."`.
#[must_use]
pub fn wordmark_visible_slice(eat_progress: Option<f32>, stuck: bool) -> &'static str {
    if stuck {
        return "HELP!";
    }
    match eat_progress {
        None => "deskbuddy.",
        Some(p) if p < 0.25 => "deskbuddy.",
        Some(p) if p < 0.65 => "buddy.",
        Some(p) if p < 0.95 => "y.",
        Some(_) => "HELP!",
    }
}

/// Renders Buddy's rounded-square geometric body, 16-expression face, and overlays.
pub fn paint_buddy(
    painter: &egui::Painter,
    rect: egui::Rect,
    palette: &Palette,
    frame: &BuddyFrame,
) {
    let base_size = rect.width().min(rect.height()).max(1.0);
    let body_size = egui::vec2(rect.width() * frame.scale.x, rect.height() * frame.scale.y);
    let body_center = rect.center() + frame.offset * base_size;
    let body_rect = egui::Rect::from_center_size(body_center, body_size);
    let corner_radius = body_rect.width().min(body_rect.height()) * 0.23;

    let body_fill = if frame.overheat_tint > 0.0 {
        palette
            .accent
            .lerp_to_gamma(palette.red, frame.overheat_tint.clamp(0.0, 1.0) * 0.55)
    } else {
        palette.accent
    };

    if let Some(progress) = frame.reconstruct {
        paint_reconstruct_blocks(painter, body_rect, corner_radius, body_fill, progress);
        if progress >= 0.85 {
            paint_face_features(painter, body_rect, palette, frame);
        }
    } else {
        painter.rect_filled(body_rect, corner_radius, body_fill);
        paint_face_features(painter, body_rect, palette, frame);
    }

    paint_overlays(painter, body_rect, palette, frame);
}

fn paint_reconstruct_blocks(
    painter: &egui::Painter,
    body_rect: egui::Rect,
    corner_radius: f32,
    fill: egui::Color32,
    progress: f32,
) {
    let t = progress.clamp(0.0, 1.0);
    let scatter = (1.0 - t) * (1.0 - t);
    let cell_w = body_rect.width() / 4.0;
    let cell_h = body_rect.height() / 4.0;
    let block_rounding = corner_radius * 0.35 * t;

    for row in 0..4 {
        for col in 0..4 {
            let fx = (col as f32 - 1.5) / 1.5;
            let fy = (row as f32 - 1.5) / 1.5;
            let spin = ((row * 5 + col * 3) as f32).sin() * 0.12;
            let offset = egui::vec2(
                (fx * 0.30 + spin) * body_rect.width() * scatter,
                (fy * 0.30 - spin) * body_rect.height() * scatter,
            );
            let min = egui::pos2(
                body_rect.left() + col as f32 * cell_w,
                body_rect.top() + row as f32 * cell_h,
            ) + offset;
            let cell = egui::Rect::from_min_size(min, egui::vec2(cell_w * 0.96, cell_h * 0.96));
            painter.rect_filled(cell, block_rounding, fill);
        }
    }
}

fn face_point_scaled(
    body_rect: egui::Rect,
    nx: f32,
    ny: f32,
    gaze: egui::Vec2,
    slump: f32,
    gaze_weight: f32,
) -> egui::Pos2 {
    let gx = gaze.x.clamp(-1.0, 1.0) * 0.105 * gaze_weight;
    let gy = gaze.y.clamp(-1.0, 1.0) * 0.085 * gaze_weight + slump.clamp(0.0, 1.0) * 0.14;
    egui::pos2(
        body_rect.left() + (nx + gx).clamp(0.08, 0.92) * body_rect.width(),
        body_rect.top() + (ny + gy).clamp(0.10, 0.92) * body_rect.height(),
    )
}

fn face_point(body_rect: egui::Rect, nx: f32, ny: f32, gaze: egui::Vec2, slump: f32) -> egui::Pos2 {
    face_point_scaled(body_rect, nx, ny, gaze, slump, 1.0)
}

fn paint_face_features(
    painter: &egui::Painter,
    body_rect: egui::Rect,
    palette: &Palette,
    frame: &BuddyFrame,
) {
    let s = body_rect.width().min(body_rect.height());
    let stroke_w = (s * 0.068).max(1.2);
    let thin_w = (s * 0.046).max(1.0);
    let ink = palette.on_accent;
    let stroke = egui::Stroke::new(stroke_w, ink);
    let thin = egui::Stroke::new(thin_w, ink);
    let pt = |nx: f32, ny: f32| face_point(body_rect, nx, ny, frame.gaze, frame.gravity_slump);

    if frame.blink {
        painter.line_segment([pt(0.24, 0.40), pt(0.38, 0.40)], stroke);
        painter.line_segment([pt(0.62, 0.40), pt(0.76, 0.40)], stroke);
    } else {
        paint_eyes(painter, body_rect, palette, frame, stroke, thin);
    }
    let mouth_frame = BuddyFrame {
        gaze: frame.gaze * 0.35,
        ..frame.clone()
    };
    paint_mouth(painter, body_rect, palette, &mouth_frame, stroke, thin);
}

struct FaceCtx<'a> {
    painter: &'a egui::Painter,
    body_rect: egui::Rect,
    frame: &'a BuddyFrame,
    s: f32,
    ink: egui::Color32,
}

impl<'a> FaceCtx<'a> {
    fn new(
        painter: &'a egui::Painter,
        body_rect: egui::Rect,
        palette: &Palette,
        frame: &'a BuddyFrame,
    ) -> Self {
        Self {
            painter,
            body_rect,
            frame,
            s: body_rect.width().min(body_rect.height()),
            ink: palette.on_accent,
        }
    }

    fn pt(&self, nx: f32, ny: f32) -> egui::Pos2 {
        face_point(
            self.body_rect,
            nx,
            ny,
            self.frame.gaze,
            self.frame.gravity_slump,
        )
    }

    fn seg(&self, a: (f32, f32), b: (f32, f32), stroke: egui::Stroke) {
        self.painter
            .line_segment([self.pt(a.0, a.1), self.pt(b.0, b.1)], stroke);
    }

    fn seg_pair(&self, l: (f32, f32, f32, f32), r: (f32, f32, f32, f32), stroke: egui::Stroke) {
        self.seg((l.0, l.1), (l.2, l.3), stroke);
        self.seg((r.0, r.1), (r.2, r.3), stroke);
    }

    fn dot_pair(&self, left: (f32, f32), right: (f32, f32), r_frac: f32) {
        self.painter
            .circle_filled(self.pt(left.0, left.1), self.s * r_frac, self.ink);
        self.painter
            .circle_filled(self.pt(right.0, right.1), self.s * r_frac, self.ink);
    }

    fn rect_pair(&self, y: f32, size: (f32, f32), rounding_frac: f32) {
        let sz = egui::vec2(self.s * size.0, self.s * size.1);
        for cx in [0.32_f32, 0.68] {
            let rect = egui::Rect::from_center_size(self.pt(cx, y), sz);
            self.painter
                .rect_filled(rect, self.s * rounding_frac, self.ink);
        }
    }

    fn arc_pair(&self, y_outer: f32, y_mid: f32, stroke: egui::Stroke) {
        for (l, c, r) in [(0.23, 0.32, 0.41), (0.59, 0.68, 0.77)] {
            self.painter.add(egui::Shape::line(
                vec![self.pt(l, y_outer), self.pt(c, y_mid), self.pt(r, y_outer)],
                stroke,
            ));
        }
    }
}

fn paint_eyes(
    painter: &egui::Painter,
    body_rect: egui::Rect,
    palette: &Palette,
    frame: &BuddyFrame,
    stroke: egui::Stroke,
    thin: egui::Stroke,
) {
    let fc = FaceCtx::new(painter, body_rect, palette, frame);

    match frame.expression {
        BuddyExpression::Neutral => fc.dot_pair((0.32, 0.39), (0.68, 0.39), 0.072),
        BuddyExpression::Happy => fc.arc_pair(0.42, 0.33, stroke),
        BuddyExpression::Focused => {
            fc.seg_pair((0.22, 0.31, 0.40, 0.34), (0.60, 0.34, 0.78, 0.31), thin);
            fc.rect_pair(0.41, (0.16, 0.08), 0.02);
        }
        BuddyExpression::Bored => {
            fc.seg_pair((0.23, 0.38, 0.41, 0.38), (0.59, 0.38, 0.77, 0.38), stroke);
            fc.dot_pair((0.32, 0.43), (0.68, 0.43), 0.052);
        }
        BuddyExpression::Sleeping => fc.arc_pair(0.39, 0.46, stroke),
        BuddyExpression::Angry => {
            fc.seg_pair((0.22, 0.28, 0.42, 0.36), (0.58, 0.36, 0.78, 0.28), stroke);
            fc.dot_pair((0.32, 0.43), (0.68, 0.43), 0.068);
        }
        BuddyExpression::Confused => {
            fc.seg((0.23, 0.31), (0.41, 0.31), thin);
            painter.add(egui::Shape::line(
                vec![fc.pt(0.59, 0.29), fc.pt(0.68, 0.23), fc.pt(0.77, 0.29)],
                thin,
            ));
            painter.circle_filled(fc.pt(0.32, 0.41), fc.s * 0.062, fc.ink);
            painter.circle_stroke(fc.pt(0.68, 0.38), fc.s * 0.088, thin);
            painter.circle_filled(fc.pt(0.68, 0.38), fc.s * 0.036, fc.ink);
        }
        BuddyExpression::Shocked => {
            for cx in [0.31_f32, 0.69] {
                painter.circle_stroke(fc.pt(cx, 0.38), fc.s * 0.11, thin);
            }
            fc.dot_pair((0.31, 0.38), (0.69, 0.38), 0.042);
        }
        _ => paint_eyes_secondary(&fc, palette, frame, stroke, thin),
    }
}

fn paint_eyes_secondary(
    fc: &FaceCtx<'_>,
    palette: &Palette,
    frame: &BuddyFrame,
    stroke: egui::Stroke,
    thin: egui::Stroke,
) {
    match frame.expression {
        BuddyExpression::Suspicious => {
            fc.seg_pair((0.22, 0.32, 0.40, 0.34), (0.60, 0.27, 0.78, 0.29), thin);
            fc.seg_pair((0.23, 0.41, 0.41, 0.41), (0.59, 0.41, 0.77, 0.41), stroke);
        }
        BuddyExpression::Sad => {
            fc.seg_pair((0.22, 0.34, 0.40, 0.28), (0.60, 0.28, 0.78, 0.34), thin);
            fc.dot_pair((0.32, 0.43), (0.68, 0.43), 0.068);
        }
        BuddyExpression::Dizzy => {
            for cx in [0.32_f32, 0.68] {
                fc.seg_pair(
                    (cx - 0.08, 0.32, cx + 0.08, 0.46),
                    (cx + 0.08, 0.32, cx - 0.08, 0.46),
                    stroke,
                );
            }
        }
        BuddyExpression::Screaming => {
            fc.seg_pair((0.22, 0.29, 0.40, 0.24), (0.60, 0.24, 0.78, 0.29), thin);
            fc.rect_pair(0.38, (0.11, 0.16), 0.05);
        }
        BuddyExpression::Smug => {
            fc.seg_pair((0.22, 0.35, 0.41, 0.35), (0.59, 0.30, 0.78, 0.27), thin);
            fc.rect_pair(0.41, (0.14, 0.06), 0.02);
        }
        BuddyExpression::Curious => {
            fc.seg((0.59, 0.26), (0.77, 0.29), thin);
            fc.painter
                .circle_filled(fc.pt(0.32, 0.40), fc.s * 0.065, fc.ink);
            fc.painter
                .circle_filled(fc.pt(0.68, 0.38), fc.s * 0.095, fc.ink);
        }
        BuddyExpression::Exhausted => {
            fc.seg_pair((0.23, 0.39, 0.41, 0.42), (0.59, 0.42, 0.77, 0.39), stroke);
            fc.seg_pair((0.25, 0.49, 0.39, 0.49), (0.61, 0.49, 0.75, 0.49), thin);
        }
        BuddyExpression::Glitched => paint_glitched_eyes(fc, palette.red, thin),
        _ => {}
    }
}

fn paint_glitched_eyes(fc: &FaceCtx<'_>, bar_color: egui::Color32, thin: egui::Stroke) {
    let sz = egui::vec2(fc.s * 0.15, fc.s * 0.15);
    fc.painter.rect_filled(
        egui::Rect::from_center_size(fc.pt(0.31, 0.39), sz),
        0.0,
        fc.ink,
    );
    fc.painter.rect_stroke(
        egui::Rect::from_center_size(fc.pt(0.69, 0.36), sz),
        0.0,
        thin,
    );
    fc.seg(
        (0.14, 0.46),
        (0.86, 0.46),
        egui::Stroke::new((fc.s * 0.032).max(1.0), bar_color),
    );
}

fn paint_mouth(
    painter: &egui::Painter,
    body_rect: egui::Rect,
    palette: &Palette,
    frame: &BuddyFrame,
    stroke: egui::Stroke,
    thin: egui::Stroke,
) {
    let s = body_rect.width().min(body_rect.height());
    let pt = |nx: f32, ny: f32| face_point(body_rect, nx, ny, frame.gaze, frame.gravity_slump);

    match frame.expression {
        BuddyExpression::Neutral => {
            painter.line_segment([pt(0.37, 0.68), pt(0.63, 0.68)], stroke);
        }
        BuddyExpression::Happy => {
            painter.add(egui::Shape::line(
                vec![
                    pt(0.30, 0.64),
                    pt(0.41, 0.74),
                    pt(0.59, 0.74),
                    pt(0.70, 0.64),
                ],
                stroke,
            ));
        }
        BuddyExpression::Focused => {
            painter.line_segment([pt(0.40, 0.70), pt(0.60, 0.70)], stroke);
        }
        BuddyExpression::Bored => {
            painter.line_segment([pt(0.36, 0.71), pt(0.60, 0.73)], stroke);
        }
        BuddyExpression::Sleeping => {
            painter.circle_stroke(pt(0.50, 0.69), s * 0.055, thin);
        }
        BuddyExpression::Angry => {
            painter.add(egui::Shape::line(
                vec![
                    pt(0.32, 0.74),
                    pt(0.44, 0.66),
                    pt(0.56, 0.66),
                    pt(0.68, 0.74),
                ],
                stroke,
            ));
        }
        BuddyExpression::Confused => {
            painter.add(egui::Shape::line(
                vec![
                    pt(0.34, 0.71),
                    pt(0.46, 0.67),
                    pt(0.58, 0.73),
                    pt(0.68, 0.68),
                ],
                thin,
            ));
        }
        BuddyExpression::Shocked => {
            painter.rect_stroke(
                egui::Rect::from_center_size(pt(0.50, 0.71), egui::vec2(s * 0.16, s * 0.20)),
                s * 0.08,
                stroke,
            );
        }
        _ => paint_mouth_secondary(painter, body_rect, palette, frame, stroke, thin),
    }
}

fn paint_mouth_secondary(
    painter: &egui::Painter,
    body_rect: egui::Rect,
    palette: &Palette,
    frame: &BuddyFrame,
    stroke: egui::Stroke,
    thin: egui::Stroke,
) {
    let s = body_rect.width().min(body_rect.height());
    let ink = palette.on_accent;
    let pt = |nx: f32, ny: f32| face_point(body_rect, nx, ny, frame.gaze, frame.gravity_slump);

    match frame.expression {
        BuddyExpression::Suspicious => {
            painter.line_segment([pt(0.42, 0.70), pt(0.66, 0.67)], stroke);
        }
        BuddyExpression::Sad => {
            painter.add(egui::Shape::line(
                vec![
                    pt(0.33, 0.75),
                    pt(0.44, 0.67),
                    pt(0.56, 0.67),
                    pt(0.67, 0.75),
                ],
                stroke,
            ));
        }
        BuddyExpression::Dizzy => {
            painter.add(egui::Shape::line(
                vec![
                    pt(0.30, 0.70),
                    pt(0.40, 0.64),
                    pt(0.50, 0.74),
                    pt(0.60, 0.64),
                    pt(0.70, 0.70),
                ],
                thin,
            ));
        }
        BuddyExpression::Screaming => {
            painter.rect_filled(
                egui::Rect::from_center_size(pt(0.50, 0.71), egui::vec2(s * 0.42, s * 0.26)),
                s * 0.09,
                ink,
            );
        }
        BuddyExpression::Smug => {
            painter.add(egui::Shape::line(
                vec![pt(0.36, 0.70), pt(0.56, 0.72), pt(0.70, 0.63)],
                stroke,
            ));
        }
        BuddyExpression::Curious => {
            painter.circle_filled(pt(0.52, 0.70), s * 0.045, ink);
        }
        BuddyExpression::Exhausted => {
            painter.rect_filled(
                egui::Rect::from_center_size(pt(0.50, 0.72), egui::vec2(s * 0.18, s * 0.16)),
                s * 0.08,
                ink,
            );
        }
        BuddyExpression::Glitched => {
            for i in 0..4 {
                let x = 0.30 + i as f32 * 0.11;
                painter.rect_filled(
                    egui::Rect::from_center_size(pt(x, 0.70), egui::vec2(s * 0.07, s * 0.08)),
                    0.0,
                    ink,
                );
            }
        }
        _ => {}
    }
}

fn paint_overlays(
    painter: &egui::Painter,
    body_rect: egui::Rect,
    palette: &Palette,
    frame: &BuddyFrame,
) {
    let s = body_rect.width().min(body_rect.height());
    let ink = palette.on_accent;
    let pt = |nx: f32, ny: f32| face_point(body_rect, nx, ny, frame.gaze, frame.gravity_slump);

    if frame.retro_shades {
        let lens_w = s * 0.24;
        let lens_h = s * 0.15;
        painter.rect_filled(
            egui::Rect::from_center_size(pt(0.31, 0.39), egui::vec2(lens_w, lens_h)),
            s * 0.02,
            ink,
        );
        painter.rect_filled(
            egui::Rect::from_center_size(pt(0.69, 0.39), egui::vec2(lens_w, lens_h)),
            s * 0.02,
            ink,
        );
        painter.line_segment(
            [pt(0.42, 0.38), pt(0.58, 0.38)],
            egui::Stroke::new((s * 0.05).max(1.2), ink),
        );
    }

    if frame.party_hat {
        let apex = egui::pos2(body_rect.center().x, body_rect.top() - s * 0.24);
        let left = egui::pos2(body_rect.center().x - s * 0.17, body_rect.top() + s * 0.02);
        let right = egui::pos2(body_rect.center().x + s * 0.17, body_rect.top() + s * 0.02);
        painter.add(egui::Shape::convex_polygon(
            vec![apex, right, left],
            palette.yellow,
            egui::Stroke::new((s * 0.03).max(1.0), palette.on_accent),
        ));
        painter.circle_filled(apex, (s * 0.05).max(1.5), palette.red);
    }

    if frame.sleeping_z {
        let z_stroke = egui::Stroke::new((s * 0.045).max(1.1), palette.fg);
        let p0 = body_rect.right_top() + egui::vec2(-s * 0.06, -s * 0.04);
        let p1 = p0 + egui::vec2(s * 0.16, 0.0);
        let p2 = p0 + egui::vec2(0.0, s * 0.16);
        let p3 = p0 + egui::vec2(s * 0.16, s * 0.16);
        painter.add(egui::Shape::line(vec![p0, p1, p2, p3], z_stroke));
    }
}

/// Buddy's line as a small bubble at `at` (its top-left), over the content: for the
/// compact sidebar, which has no room for the dialogue slot.
pub fn render_speech_bubble(ctx: &egui::Context, at: egui::Pos2, palette: &Palette, line: &str) {
    egui::Area::new(egui::Id::new("buddy-speech-bubble"))
        .order(egui::Order::Foreground)
        .fixed_pos(at)
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(palette.elevated)
                .stroke(egui::Stroke::new(1.0_f32, palette.border))
                .rounding(6.0)
                .inner_margin(egui::Margin::symmetric(9.0, 5.0))
                .show(ui, |ui| {
                    ui.set_max_width(220.0);
                    ui.label(
                        egui::RichText::new(line)
                            .font(fonts::sans(500, 12.0))
                            .color(palette.fg),
                    );
                });
        });
}

/// Renders Buddy's dry borderless typographic dialogue subline.
pub fn render_dialogue_slot(ui: &mut egui::Ui, palette: &Palette, speech: Option<&str>) {
    let text = speech.unwrap_or("");
    let label = egui::Label::new(
        egui::RichText::new(text)
            .font(fonts::sans(400, 12.0))
            .color(palette.text_secondary),
    )
    .wrap();
    ui.add_sized([ui.available_width(), 18.0], label);
}

/// Renders the `Ctrl+Alt+B` personality & arbitrator debug readout in `Order::Foreground`.
pub fn render_debug_panel(
    ctx: &egui::Context,
    anchor: egui::Pos2,
    palette: &Palette,
    engine: &BuddyEngine,
    now: Instant,
) {
    let props = engine.props();
    let frame = engine.frame(now, false, false, false);
    egui::Area::new(egui::Id::new("buddy-debug-panel"))
        .order(egui::Order::Foreground)
        .fixed_pos(anchor)
        .fade_in(false)
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(palette.surface)
                .stroke(egui::Stroke::new(1.0_f32, palette.border))
                .rounding(6.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_min_width(210.0);
                    ui.label(fonts::kicker_job("BUDDY DEBUG", palette.muted));
                    ui.label(
                        egui::RichText::new(format!("Expr: {}", frame.expression.label()))
                            .font(fonts::mono(500, 11.5))
                            .color(palette.fg),
                    );
                    ui.label(
                        egui::RichText::new(format!("Tier: {}", frame.active_tier.label()))
                            .font(fonts::mono(400, 11.0))
                            .color(palette.text_secondary),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "Mood {:.2} | Energy {:.2}",
                            props.mood, props.energy
                        ))
                        .font(fonts::mono(400, 11.0))
                        .color(palette.text_secondary),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "Curiosity {:.2} | Irritation {:.2}",
                            props.curiosity, props.irritation
                        ))
                        .font(fonts::mono(400, 11.0))
                        .color(palette.text_secondary),
                    );
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::themes::{preset, ThemeId};
    use chrono::NaiveDate;
    use std::collections::HashSet;

    fn dt(year: i32, month: u32, day: u32, hour: u32, min: u32) -> chrono::NaiveDateTime {
        NaiveDate::from_ymd_opt(year, month, day)
            .unwrap()
            .and_hms_opt(hour, min, 0)
            .unwrap()
    }

    fn tick_ctx(now: Instant) -> BuddyTickContext {
        BuddyTickContext {
            now,
            local_now: dt(2026, 5, 10, 14, 0),
            focus_running: false,
            break_running: false,
            paused: false,
            desktop_idle: None,
            pointer_offset: None,
            hovered: false,
            wordmark_hovered: false,
            reduced_motion: false,
            open_tasks: None,
        }
    }

    #[test]
    fn every_line_fits_the_one_line_speech_slot() {
        // the expanded sidebar is 208 px with 10 px padding a side
        const SLOT_W: f32 = 188.0;
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        drop(ctx.run(egui::RawInput::default(), |_| {}));
        let pools = ALL_POOLS.iter().flat_map(|p| p.iter().copied());
        let ambient = AMBIENT.iter().filter_map(|(_, line)| *line);
        let care_lines = care::MESSAGES.iter().map(|(_, line)| *line);
        for line in pools.chain(ambient).chain(care_lines) {
            let w = ctx.fonts(|f| {
                f.layout_no_wrap(line.to_owned(), fonts::sans(400, 12.0), egui::Color32::WHITE)
                    .size()
                    .x
            });
            assert!(w <= SLOT_W, "{line:?} is {w:.0} px, wider than the {SLOT_W} px slot");
        }
    }

    #[test]
    fn everyday_moments_show_the_rare_faces_and_care_lines() {
        let t0 = Instant::now();
        let mut b = BuddyEngine::new(t0);
        b.on_app_event(BuddyAppEvent::TaskDeleted, t0);
        let f = b.frame(t0, false, false, false);
        assert_eq!(f.expression, BuddyExpression::Sad);
        assert_eq!(f.speech.as_deref(), Some(TASK_GONE[0]));

        let t1 = t0 + Duration::from_secs(10);
        b.on_app_event(BuddyAppEvent::CareNudge((CareKind::Water, "Drink some water.")), t1);
        let f = b.frame(t1, false, false, false);
        assert_eq!(f.expression, BuddyExpression::Happy);
        assert_eq!(f.speech.as_deref(), Some("Drink some water."));

        let t2 = t1 + Duration::from_secs(10);
        b.apply_system_event(BuddySystemEvent::BatteryLow(4), t2);
        assert_eq!(b.frame(t2, false, false, false).expression, BuddyExpression::Screaming);

        // every fourth focus of a session is a marathon: dizzy, not happy
        let mut faces = Vec::new();
        for i in 1..=4 {
            let t = t2 + Duration::from_secs(10 * i);
            b.on_app_event(BuddyAppEvent::FocusCompleted { all_tasks_done: false }, t);
            faces.push(b.frame(t, false, false, false).expression);
        }
        use BuddyExpression::{Dizzy, Happy};
        assert_eq!(faces, [Happy, Happy, Happy, Dizzy]);
    }

    #[test]
    fn lines_rotate_through_the_pool_starting_with_the_classic() {
        let mut b = BuddyEngine::new(Instant::now());
        let said: Vec<_> = (0..LOCKED_IN.len() + 1).map(|_| b.line(LOCKED_IN)).collect();
        assert_eq!(said[..LOCKED_IN.len()], *LOCKED_IN, "each line once, in order");
        assert_eq!(said[LOCKED_IN.len()], LOCKED_IN[0], "then around again");
    }

    #[test]
    fn idle_moments_take_turns_between_care_context_and_rare_faces() {
        let t0 = Instant::now();
        let mut b = BuddyEngine::new(t0);
        let (mut faces, mut lines) = (Vec::new(), Vec::new());
        for i in 0..60_u32 {
            let now = t0 + (AMBIENT_EVERY + Duration::from_secs(1)) * (i + 1);
            let mut ctx = tick_ctx(now); // 14:00
            ctx.desktop_idle = Some(Duration::ZERO); // the user is around: no sleep
            ctx.open_tasks = Some(3);
            b.last_activity = now;
            b.tick(&ctx);
            let f = b.frame(now, false, false, false);
            faces.push(f.expression);
            lines.extend(f.speech);
        }
        for rare in [BuddyExpression::Glitched, BuddyExpression::Sad, BuddyExpression::Exhausted] {
            assert!(faces.contains(&rare), "{rare:?} gets idle airtime");
        }
        let care_said = lines
            .iter()
            .filter(|l| care::MESSAGES.iter().any(|(_, m)| m == l))
            .count();
        assert_eq!(care_said, 20, "every third idle moment is care");
        assert!(lines.iter().any(|l| l == "3 left. Very doable."), "the task list");
        assert!(lines.iter().any(|l| AFTERNOON.contains(&l.as_str())), "the time of day");
        assert_eq!(lines.len(), 60, "every idle moment speaks");
    }

    #[test]
    fn breaks_get_get_up_care_lines_over_the_resting_face() {
        let t0 = Instant::now();
        let mut b = BuddyEngine::new(t0);
        let now = t0 + AMBIENT_EVERY + Duration::from_secs(1);
        let mut ctx = tick_ctx(now);
        ctx.break_running = true;
        b.tick(&ctx);
        let f = b.frame(now, false, true, false);
        let line = f.speech.expect("Buddy talks during the break");
        let kind = care::MESSAGES.iter().find(|(_, m)| *m == line).map(|(k, _)| *k);
        assert!(
            matches!(kind, Some(CareKind::Water | CareKind::Eyes | CareKind::Move | CareKind::Breath)),
            "{line:?} is a get-up line"
        );
    }

    #[test]
    fn task_lines_fit_the_slot_for_any_realistic_count() {
        for open in [1, 3, 99] {
            let (_, line) = tasks_line(open).unwrap();
            assert!(line.len() <= 26, "{line:?}");
        }
        assert!(tasks_line(0).is_none());
    }

    #[test]
    fn secrets_are_reported_once_and_stored_by_key() {
        let t0 = Instant::now();
        let mut b = BuddyEngine::new(t0);
        for i in 0..3 {
            b.on_buddy_click(t0 + Duration::from_millis(100 * i));
        }
        assert_eq!(b.take_discoveries(), [Secret::Poke]);
        assert!(b.take_discoveries().is_empty(), "drained");
        b.on_key_sequence(egui::Key::B, egui::Modifiers::CTRL | egui::Modifiers::ALT, t0);
        assert_eq!(b.take_discoveries(), [Secret::UnderTheHood]);

        assert!(Secret::Poke.is_in("spin,poke"));
        assert!(!Secret::Poke.is_in("pokey"));
        assert!(!Secret::Poke.is_in(""));
        let keys: std::collections::HashSet<_> = Secret::ALL.iter().map(|s| s.key()).collect();
        assert_eq!(keys.len(), Secret::ALL.len(), "keys are unique");
    }

    #[test]
    fn all_16_expressions_paint_distinct_shapes_at_all_sizes() {
        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        let palette = preset(ThemeId::SignalMatte, None);

        for size in [24.0_f32, 44.0, 120.0] {
            let mut signatures = HashSet::new();
            for expr in ALL_EXPRESSIONS {
                let frame = BuddyFrame {
                    expression: expr,
                    scale: egui::Vec2::splat(1.0),
                    offset: egui::Vec2::ZERO,
                    gaze: egui::Vec2::ZERO,
                    blink: false,
                    sleeping_z: expr == BuddyExpression::Sleeping,
                    retro_shades: false,
                    party_hat: false,
                    eat_progress: None,
                    eat_stuck: false,
                    reconstruct: None,
                    gravity_slump: 0.0,
                    overheat_tint: 0.0,
                    speech: None,
                    active_tier: PriorityTier::IdleAmbient,
                };
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(200.0, 200.0),
                    )),
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let rect = egui::Rect::from_min_size(
                            egui::pos2(20.0, 20.0),
                            egui::vec2(size, size),
                        );
                        paint_buddy(ui.painter(), rect, &palette, &frame);
                    });
                });
                assert!(!out.shapes.is_empty(), "{expr:?} painted nothing at {size}");
                let sig = format!("{:?}", out.shapes);
                assert!(
                    signatures.insert(sig),
                    "{expr:?} collided visually at {size}x{size}"
                );
            }
            assert_eq!(signatures.len(), 16);
        }
    }

    #[test]
    fn priority_arbitrator_focus_and_reminder_override_ambient_and_sleep() {
        let t0 = Instant::now();
        let mut engine = BuddyEngine::new(t0);

        let mut ctx = tick_ctx(t0 + Duration::from_secs(305));
        ctx.desktop_idle = Some(Duration::from_secs(305));
        engine.tick(&ctx);
        assert_eq!(
            engine.frame(ctx.now, false, false, false).expression,
            BuddyExpression::Exhausted
        );

        engine.on_app_event(BuddyAppEvent::FocusStarted, ctx.now);
        let mut focus_ctx = tick_ctx(ctx.now + Duration::from_millis(50));
        focus_ctx.focus_running = true;
        focus_ctx.desktop_idle = Some(Duration::from_secs(400));
        engine.tick(&focus_ctx);
        let f = engine.frame(focus_ctx.now, true, false, false);
        assert_eq!(f.active_tier, PriorityTier::CriticalTimer);
        assert_eq!(f.expression, BuddyExpression::Focused);
        assert_eq!(f.speech.as_deref(), Some("Locked in."));

        engine.on_wordmark_click(true, false, focus_ctx.now);
        assert!(engine
            .frame(focus_ctx.now, true, false, false)
            .eat_progress
            .is_none());

        engine.on_app_event(
            BuddyAppEvent::ReminderTriggered,
            focus_ctx.now + Duration::from_secs(1),
        );
        let rem = engine.frame(focus_ctx.now + Duration::from_secs(1), true, false, false);
        assert_eq!(rem.active_tier, PriorityTier::CriticalTimer);
        assert_eq!(rem.speech.as_deref(), Some("Psst. It's time."));
    }

    #[test]
    fn idle_300s_triggers_yawn_then_sleep_and_activity_wakes_with_stretch() {
        let t0 = Instant::now();
        let mut engine = BuddyEngine::new(t0);

        let mut c1 = tick_ctx(t0 + Duration::from_secs(300));
        c1.desktop_idle = Some(Duration::from_secs(300));
        engine.tick(&c1);
        let f_yawn = engine.frame(c1.now, false, false, false);
        assert_eq!(f_yawn.expression, BuddyExpression::Exhausted);
        assert!(!f_yawn.sleeping_z);

        let mut c2 = tick_ctx(t0 + Duration::from_secs(303));
        c2.desktop_idle = Some(Duration::from_secs(303));
        engine.tick(&c2);
        let f_sleep = engine.frame(c2.now, false, false, false);
        assert_eq!(f_sleep.expression, BuddyExpression::Sleeping);
        assert!(f_sleep.sleeping_z);

        let mut c3 = tick_ctx(t0 + Duration::from_secs(305));
        c3.desktop_idle = Some(Duration::from_secs(0));
        engine.tick(&c3);
        let f_wake = engine.frame(c3.now + Duration::from_millis(350), false, false, false);
        assert_eq!(f_wake.expression, BuddyExpression::Happy);
        assert!(!f_wake.sleeping_z);
        assert!(f_wake.scale.y > 1.0);
    }

    #[test]
    fn wordmark_eating_stunt_progresses_and_rescues_to_smug() {
        let t0 = Instant::now();
        let mut engine = BuddyEngine::new(t0);
        engine.on_wordmark_click(false, false, t0);

        let stretch = engine.frame(t0 + Duration::from_millis(450), false, false, false);
        assert!(stretch.eat_progress.is_some());
        assert!(!stretch.eat_stuck);
        assert_eq!(
            wordmark_visible_slice(stretch.eat_progress, stretch.eat_stuck),
            "buddy."
        );

        let t_stuck = t0 + Duration::from_millis(950);
        engine.tick(&tick_ctx(t_stuck));
        let stuck = engine.frame(t_stuck, false, false, false);
        assert!(stuck.eat_stuck);
        assert_eq!(stuck.expression, BuddyExpression::Screaming);
        assert_eq!(stuck.speech.as_deref(), Some("HELP!"));
        assert_eq!(
            wordmark_visible_slice(stuck.eat_progress, stuck.eat_stuck),
            "HELP!"
        );

        engine.on_buddy_click(t_stuck + Duration::from_millis(50));
        let shrink = engine.frame(t_stuck + Duration::from_millis(200), false, false, false);
        assert!(!shrink.eat_stuck);
        assert!(shrink.eat_progress.is_some());

        let t_done = t_stuck + Duration::from_millis(800);
        engine.tick(&tick_ctx(t_done));
        let smug = engine.frame(t_done, false, false, false);
        assert!(smug.eat_progress.is_none());
        assert_eq!(smug.expression, BuddyExpression::Smug);
        assert_eq!(smug.speech.as_deref(), Some("...what?"));
        assert_eq!(wordmark_visible_slice(None, false), "deskbuddy.");
    }

    #[test]
    fn teasing_konami_debug_squish_midnight_april1_and_reduced_motion() {
        let t0 = Instant::now();
        let mut engine = BuddyEngine::new(t0);

        for (i, x) in [-20.0_f32, 20.0, -20.0, 20.0, -20.0, 20.0]
            .into_iter()
            .enumerate()
        {
            let mut ctx = tick_ctx(t0 + Duration::from_millis(100 * i as u64));
            ctx.hovered = true;
            ctx.pointer_offset = Some(egui::vec2(x, 0.0));
            engine.tick(&ctx);
        }
        let nom = engine.frame(t0 + Duration::from_millis(550), false, false, false);
        assert_eq!(nom.speech.as_deref(), Some("Nom."));
        assert_eq!(nom.active_tier, PriorityTier::DirectInteraction);

        let t_konami = t0 + Duration::from_secs(4);
        for k in KONAMI_SEQ {
            engine.on_key_sequence(k, egui::Modifiers::NONE, t_konami);
        }
        let glitch = engine.frame(t_konami + Duration::from_millis(100), false, false, false);
        assert_eq!(glitch.expression, BuddyExpression::Glitched);
        let shades = engine.frame(t_konami + Duration::from_secs(1), false, false, false);
        assert_eq!(shades.expression, BuddyExpression::Smug);
        assert!(shades.retro_shades);

        assert!(!engine.debug_open());
        engine.on_key_sequence(
            egui::Key::B,
            egui::Modifiers::CTRL | egui::Modifiers::ALT,
            t_konami,
        );
        assert!(engine.debug_open());

        for i in 0..3 {
            engine.on_sidebar_toggled(false, t_konami + Duration::from_millis(200 * i));
        }
        let squished = engine.frame(t_konami + Duration::from_millis(500), false, false, false);
        assert!(squished.scale.x < 1.0 && squished.scale.y > 1.0);

        let mut april_midnight = tick_ctx(t_konami + Duration::from_secs(5));
        april_midnight.local_now = dt(2026, 4, 1, 2, 15);
        engine.tick(&april_midnight);
        let f_apr = engine.frame(april_midnight.now, false, false, false);
        assert!(f_apr.party_hat);
        assert_eq!(f_apr.speech.as_deref(), Some("Still awake?"));

        let mut rm_ctx = tick_ctx(april_midnight.now + Duration::from_secs(6));
        rm_ctx.reduced_motion = true;
        engine.tick(&rm_ctx);
        engine.on_app_event(BuddyAppEvent::ThemeChanged, rm_ctx.now);
        let rm_frame = engine.frame(rm_ctx.now, false, false, false);
        assert_eq!(rm_frame.scale, egui::Vec2::splat(1.0));
        assert_eq!(rm_frame.offset, egui::Vec2::ZERO);
        assert!(rm_frame.reconstruct.is_none());
    }

    #[test]
    fn all_14_app_events_and_8_system_events_transition_cleanly() {
        let t0 = Instant::now();
        let app_cases = [
            (BuddyAppEvent::AppStarted, "Oh, you're back."),
            (BuddyAppEvent::FocusStarted, "Locked in."),
            (BuddyAppEvent::TimerPaused, "Intermission?"),
            (BuddyAppEvent::TimerResumed, "Locked in."),
            (
                BuddyAppEvent::FocusCompleted {
                    all_tasks_done: false,
                },
                "Another one down.",
            ),
            (
                BuddyAppEvent::FocusCompleted {
                    all_tasks_done: true,
                },
                "WE ARE UNSTOPPABLE.",
            ),
            (BuddyAppEvent::BreakStarted, "Finally."),
            (BuddyAppEvent::BreakEnded, "Already?"),
            (BuddyAppEvent::TaskCreated, "More work. Excellent."),
            (
                BuddyAppEvent::TaskCompleted { all_done: false },
                "Nom. Gone.",
            ),
            (
                BuddyAppEvent::TaskCompleted { all_done: true },
                "WE ARE UNSTOPPABLE.",
            ),
            (BuddyAppEvent::ReminderTriggered, "Psst. It's time."),
            (BuddyAppEvent::ReminderDismissed, "Fair enough."),
            (BuddyAppEvent::ThemeChanged, "New skin acquired."),
            (BuddyAppEvent::SettingsOpened, "What are you changing?"),
            (BuddyAppEvent::AppClosing, "See you later."),
        ];
        for (ev, expected) in app_cases {
            let mut engine = BuddyEngine::new(t0);
            engine.on_app_event(ev, t0);
            let f = engine.frame(t0 + Duration::from_millis(50), false, false, false);
            assert_eq!(f.speech.as_deref(), Some(expected), "{ev:?}");
        }

        let sys_events = [
            (BuddySystemEvent::PowerPlugged, BuddyExpression::Happy),
            (BuddySystemEvent::BatteryLow(12), BuddyExpression::Exhausted),
            (BuddySystemEvent::WokeFromSuspend, BuddyExpression::Confused),
            (
                BuddySystemEvent::ExternalWallpaperChanged,
                BuddyExpression::Curious,
            ),
            (
                BuddySystemEvent::DesktopColorSchemeChanged { dark: true },
                BuddyExpression::Curious,
            ),
            (
                BuddySystemEvent::SystemDndChanged(true),
                BuddyExpression::Focused,
            ),
            (BuddySystemEvent::HighCpuLoad(92), BuddyExpression::Angry),
            (
                BuddySystemEvent::NetworkStateChanged { online: false },
                BuddyExpression::Confused,
            ),
        ];
        for (ev, expected_expr) in sys_events {
            let mut engine = BuddyEngine::new(t0);
            engine.apply_system_event(ev, t0);
            let f = engine.frame(t0 + Duration::from_millis(50), false, false, false);
            assert_eq!(f.active_tier, PriorityTier::DesktopSystem);
            assert_eq!(f.expression, expected_expr, "{ev:?}");
        }
    }

    #[test]
    fn rapid_click_burst_and_debug_ui_render_cleanly() {
        let t0 = Instant::now();
        let mut engine = BuddyEngine::new(t0);
        for i in 0..5 {
            engine.on_buddy_click(t0 + Duration::from_millis(120 * i));
        }
        let dizzy = engine.frame(t0 + Duration::from_millis(600), false, false, false);
        assert_eq!(dizzy.expression, BuddyExpression::Dizzy);
        assert!(dizzy.gravity_slump > 0.0);

        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        let palette = preset(ThemeId::SignalMatte, None);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(480.0, 320.0),
            )),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_dialogue_slot(ui, &palette, Some("Locked in."));
            });
            render_debug_panel(ctx, egui::pos2(12.0, 12.0), &palette, &engine, t0);
        });
        assert!(!out.shapes.is_empty());
    }

    #[test]
    fn wakeup_animation_flag_and_reconstruct_render_work() {
        let t0 = Instant::now();
        let mut engine = BuddyEngine::new(t0);
        assert!(!engine.needs_animation_frame(t0));
        assert!(engine.next_wakeup(t0) >= Duration::from_millis(16));

        engine.on_app_event(BuddyAppEvent::ThemeChanged, t0);
        assert!(engine.needs_animation_frame(t0 + Duration::from_millis(100)));
        assert_eq!(
            engine.next_wakeup(t0 + Duration::from_millis(100)),
            Duration::from_millis(33)
        );
        let recon = engine.frame(t0 + Duration::from_millis(260), false, false, false);
        assert!(recon.reconstruct.is_some());

        let ctx = egui::Context::default();
        crate::ui::apply_style(&ctx);
        let palette = preset(ThemeId::SignalMatte, None);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(200.0, 200.0),
            )),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let r = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(44.0, 44.0));
                paint_buddy(ui.painter(), r, &palette, &recon);
                render_dialogue_slot(ui, &palette, None);
            });
        });
        assert!(!out.shapes.is_empty());
    }

    #[test]
    fn internal_idle_sleep_dream_smile_wordmark_dwell_and_overheat_work() {
        let t0 = Instant::now();
        let mut engine = BuddyEngine::new(t0);
        engine.tick(&tick_ctx(t0 + Duration::from_secs(300)));
        assert_eq!(
            engine
                .frame(t0 + Duration::from_secs(300), false, false, false)
                .expression,
            BuddyExpression::Exhausted
        );
        engine.tick(&tick_ctx(t0 + Duration::from_secs(303)));
        let dream = engine.frame(t0 + Duration::from_secs(348), false, false, false);
        assert_eq!(dream.expression, BuddyExpression::Happy);
        assert!(dream.sleeping_z);

        let mut engine2 = BuddyEngine::new(t0);
        let mut dwell_ctx = tick_ctx(t0 + Duration::from_secs(1));
        dwell_ctx.wordmark_hovered = true;
        engine2.tick(&dwell_ctx);
        dwell_ctx.now = t0 + Duration::from_secs(6);
        engine2.tick(&dwell_ctx);
        assert!(engine2
            .frame(dwell_ctx.now, false, false, false)
            .eat_progress
            .is_some());

        engine2.apply_system_event(BuddySystemEvent::HighCpuLoad(95), dwell_ctx.now);
        let hot = engine2.frame(dwell_ctx.now + Duration::from_secs(1), false, false, false);
        assert!(hot.overheat_tint > 0.0);
        let mut p = engine2.props();
        p.decay(0.5);
        assert!(p.irritation < engine2.props().irritation);
    }

    #[test]
    fn ambient_glances_run_when_pointer_offset_is_none_and_awake() {
        let t0 = Instant::now();
        let mut engine = BuddyEngine::new(t0);

        engine.tick(&tick_ctx(t0 + Duration::from_secs(10)));
        assert_eq!(
            engine
                .frame(t0 + Duration::from_secs(10), false, false, false)
                .gaze,
            egui::Vec2::ZERO
        );

        let mut seen = Vec::new();
        for secs in [20_u64, 42, 64] {
            let now = t0 + Duration::from_secs(secs);
            engine.tick(&tick_ctx(now));
            let gaze = engine.frame(now, false, false, false).gaze;
            assert_ne!(gaze, egui::Vec2::ZERO, "expected glance at +{secs}s");
            seen.push(gaze);
        }
        assert_ne!(seen[0], seen[1]);
        assert_ne!(seen[1], seen[2]);

        let mut sleep_ctx = tick_ctx(t0 + Duration::from_secs(300));
        sleep_ctx.desktop_idle = Some(Duration::from_secs(300));
        engine.tick(&sleep_ctx);
        let mut asleep_ctx = tick_ctx(t0 + Duration::from_secs(328));
        asleep_ctx.desktop_idle = Some(Duration::from_secs(328));
        engine.tick(&asleep_ctx);
        assert_eq!(
            engine.frame(asleep_ctx.now, false, false, false).gaze,
            egui::Vec2::ZERO
        );
    }

    #[test]
    fn konami_during_focus_preserves_focused_and_reduced_motion_clears_stuck_eat() {
        let t0 = Instant::now();
        let mut engine = BuddyEngine::new(t0);

        engine.on_app_event(BuddyAppEvent::FocusStarted, t0);
        for k in KONAMI_SEQ {
            engine.on_key_sequence(k, egui::Modifiers::NONE, t0 + Duration::from_millis(50));
        }
        let during_started = engine.frame(t0 + Duration::from_millis(100), true, false, false);
        assert_eq!(during_started.expression, BuddyExpression::Focused);
        assert_eq!(during_started.active_tier, PriorityTier::CriticalTimer);

        let after_started = t0 + Duration::from_secs(5);
        for k in KONAMI_SEQ {
            engine.on_key_sequence(k, egui::Modifiers::NONE, after_started);
        }
        let glitch_window = engine.frame(
            after_started + Duration::from_millis(100),
            true,
            false,
            false,
        );
        assert_eq!(glitch_window.expression, BuddyExpression::Focused);
        assert_eq!(glitch_window.active_tier, PriorityTier::CriticalTimer);

        let mut eat_engine = BuddyEngine::new(t0);
        eat_engine.on_wordmark_click(false, false, t0);
        let t_stuck = t0 + Duration::from_millis(950);
        eat_engine.tick(&tick_ctx(t_stuck));
        assert!(matches!(eat_engine.eating, Some(EatPhase::Stuck(_))));

        let mut rm_ctx = tick_ctx(t_stuck + Duration::from_millis(50));
        rm_ctx.reduced_motion = true;
        eat_engine.tick(&rm_ctx);
        assert!(eat_engine.eating.is_none());
        let rm_frame = eat_engine.frame(rm_ctx.now, false, false, false);
        assert!(!rm_frame.eat_stuck);
        assert!(rm_frame.eat_progress.is_none());
    }

    #[test]
    fn higher_tier_reaction_beats_stunt_and_egg() {
        let t0 = Instant::now();
        let mut engine = BuddyEngine::new(t0);
        engine.on_wordmark_click(false, false, t0);
        let t_eat = t0 + Duration::from_millis(200);
        engine.apply_system_event(BuddySystemEvent::BatteryLow(15), t_eat);
        let f = engine.frame(t_eat + Duration::from_millis(50), false, false, false);
        assert_eq!(f.active_tier, PriorityTier::DesktopSystem);
        assert_eq!(f.expression, BuddyExpression::Exhausted);

        let mut idle_engine = BuddyEngine::new(t0);
        for k in KONAMI_SEQ {
            idle_engine.on_key_sequence(k, egui::Modifiers::NONE, t0);
        }
        idle_engine.set_reaction(
            PriorityTier::IdleAmbient,
            BuddyExpression::Shocked,
            Some("achoo."),
            t0 + Duration::from_millis(50),
            Duration::from_secs(2),
        );
        let f_idle = idle_engine.frame(t0 + Duration::from_millis(100), false, false, false);
        assert_eq!(f_idle.active_tier, PriorityTier::IdleAmbient);
        assert_eq!(f_idle.expression, BuddyExpression::Shocked);
    }

    #[test]
    fn far_cursor_and_unfocused_desktop_pointer_drive_buddy_gaze() {
        let t0 = Instant::now();
        let mut engine = BuddyEngine::new(t0);

        let mut mid_ctx = tick_ctx(t0 + Duration::from_secs(1));
        mid_ctx.pointer_offset = Some(egui::vec2(110.0, 0.0));
        engine.tick(&mid_ctx);
        let mid_gaze = engine.frame(mid_ctx.now, false, false, false).gaze;
        assert!((mid_gaze - egui::vec2(0.5, 0.0)).length() < 1e-4);

        let right_offset = egui::vec2(900.0, 300.0);
        let mut right_ctx = tick_ctx(t0 + Duration::from_secs(21));
        right_ctx.pointer_offset = Some(right_offset);
        engine.tick(&right_ctx);
        let right_gaze = engine.frame(right_ctx.now, false, false, false).gaze;
        let expected_right = right_offset.normalized();
        assert!(
            (right_gaze - expected_right).length() < 1e-4,
            "expected gaze {expected_right:?}, got {right_gaze:?}"
        );

        let left_offset = egui::vec2(-600.0, -150.0);
        let mut left_ctx = tick_ctx(t0 + Duration::from_secs(22));
        left_ctx.pointer_offset = Some(left_offset);
        engine.tick(&left_ctx);
        let left_gaze = engine.frame(left_ctx.now, false, false, false).gaze;
        let expected_left = left_offset.normalized();
        assert!(
            (left_gaze - expected_left).length() < 1e-4,
            "expected gaze {expected_left:?}, got {left_gaze:?}"
        );

        // Stationary far cursor for > 12s falls back to ambient glance during slot >= 20.
        let mut stale_ctx = tick_ctx(t0 + Duration::from_secs(42));
        stale_ctx.pointer_offset = Some(left_offset);
        engine.tick(&stale_ctx);
        let stale_gaze = engine.frame(stale_ctx.now, false, false, false).gaze;
        assert_ne!(stale_gaze, egui::Vec2::ZERO);
        assert!((stale_gaze - expected_left).length() > 0.1);

        // Moving the far cursor again immediately restores smooth cursor gaze.
        let mut resumed_ctx = tick_ctx(t0 + Duration::from_secs(43));
        resumed_ctx.pointer_offset = Some(right_offset);
        engine.tick(&resumed_ctx);
        let resumed_gaze = engine.frame(resumed_ctx.now, false, false, false).gaze;
        assert!((resumed_gaze - expected_right).length() < 1e-4);
    }
}
