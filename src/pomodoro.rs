//! Pomodoro state machine. Pure: time enters as elapsed deltas through `tick`, and
//! phase changes come back as events for the caller to act on (log, notify, tray).

use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Focus,
    ShortBreak,
    LongBreak,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    PhaseStarted(Phase),
    FocusEnded { completed: bool, seconds: u32 },
    BreakEnded(Phase),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Running,
    Paused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub focus: Duration,
    pub short: Duration,
    pub long: Duration,
    pub rounds: u32,
}

impl Default for Settings {
    /// 25 / 5 / 15 minutes, 4 rounds.
    fn default() -> Self {
        Self { focus: mins(25), short: mins(5), long: mins(15), rounds: 4 }
    }
}

/// A focus phase is worth a session row when it completed, or ran a minute.
pub fn loggable(completed: bool, seconds: u32) -> bool {
    completed || seconds >= 60
}

pub struct Pomodoro {
    settings: Settings,
    state: State,
    phase: Phase,
    round: u32,
    remaining: Duration,
    total: Duration,
    /// The last focus ran to zero: the break after it moves the cycle on. A skipped
    /// focus still gets its break, but the round doesn't count toward the long one.
    earned: bool,
}

impl Pomodoro {
    pub fn new(settings: Settings) -> Self {
        let settings = sane(settings);
        Self {
            settings,
            state: State::Idle,
            phase: Phase::Focus,
            round: 1,
            remaining: settings.focus,
            total: settings.focus,
            earned: false,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// The running phase; `Focus` when idle, i.e. what `start` will begin.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn remaining(&self) -> Duration {
        self.remaining
    }

    /// Full length of the current phase.
    pub fn total(&self) -> Duration {
        self.total
    }

    /// 1-based.
    pub fn round(&self) -> u32 {
        self.round
    }

    pub fn rounds(&self) -> u32 {
        self.settings.rounds
    }

    /// The last focus ran to zero, so the break under way moves the cycle on.
    pub fn earned(&self) -> bool {
        self.earned
    }

    pub fn settings(&self) -> Settings {
        self.settings
    }

    pub fn start(&mut self) -> Vec<Event> {
        if self.state != State::Idle {
            return Vec::new();
        }
        self.state = State::Running;
        self.begin(self.phase)
    }

    pub fn pause(&mut self) {
        if self.state == State::Running {
            self.state = State::Paused;
        }
    }

    pub fn resume(&mut self) {
        if self.state == State::Paused {
            self.state = State::Running;
        }
    }

    /// The user was away for `idle` during a running focus: pause it and give that time
    /// back, so it isn't counted as focus. True when it paused.
    pub fn away(&mut self, idle: Duration) -> bool {
        if self.state != State::Running || self.phase != Phase::Focus {
            return false;
        }
        self.state = State::Paused;
        self.remaining = (self.remaining + idle).min(self.total);
        true
    }

    /// End the current phase now: a focus counts as abandoned, a break as over.
    pub fn skip(&mut self) -> Vec<Event> {
        match self.state {
            State::Idle => Vec::new(),
            State::Running | State::Paused => self.end_phase(false),
        }
    }

    /// Switch the phase by hand, the way the phase picker does. Idle arms the picked phase
    /// for `start`, silently. Paused ends the current phase the way `skip` would — an
    /// abandoned focus starts the picked break, a cut-short break goes idle with the picked
    /// phase armed — and picking the phase already paused in changes nothing. A running
    /// phase is left alone: no mid-focus reconfiguration. An explicitly picked break needs
    /// no rounds to earn it; that rule governs automatic progression only.
    pub fn select_phase(&mut self, phase: Phase) -> Vec<Event> {
        match self.state {
            State::Running => Vec::new(),
            State::Idle => {
                self.arm(phase);
                Vec::new()
            }
            State::Paused if phase == self.phase => Vec::new(),
            State::Paused => match self.phase {
                Phase::Focus => {
                    let mut events = vec![self.focus_ended(false)];
                    self.earned = false;
                    self.state = State::Running;
                    events.extend(self.begin(phase));
                    events
                }
                Phase::ShortBreak | Phase::LongBreak => {
                    let events = self.end_phase(false);
                    self.arm(phase);
                    events
                }
            },
        }
    }

    /// Back to idle at round 1; a running focus counts as abandoned.
    pub fn reset(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        if self.state != State::Idle && self.phase == Phase::Focus {
            events.push(self.focus_ended(false));
        }
        self.go_idle(1);
        events
    }

    /// Advance the clock. One call may cross several phases; every event comes back in order.
    pub fn tick(&mut self, elapsed: Duration) -> Vec<Event> {
        let mut events = Vec::new();
        let mut left = elapsed;
        while self.state == State::Running && left >= self.remaining {
            left -= self.remaining;
            self.remaining = Duration::ZERO;
            events.extend(self.end_phase(true));
        }
        if self.state == State::Running {
            self.remaining -= left;
        }
        events
    }

    /// One more round in the cycle in progress, up to [`ROUNDS_MAX`]; nothing starts.
    /// After a long break the cycle goes on to that round instead of starting over.
    pub fn extend(&mut self) {
        self.settings.rounds = (self.settings.rounds + 1).min(ROUNDS_MAX);
    }

    /// Durations apply to phases started from now on; `rounds` is read when a focus ends.
    pub fn set_settings(&mut self, s: Settings) {
        self.settings = sane(s);
        if self.state == State::Idle {
            // re-arm what is armed: an idle break picked by hand stays a break
            self.arm(self.phase);
        }
    }

    fn begin(&mut self, phase: Phase) -> Vec<Event> {
        self.arm(phase);
        vec![Event::PhaseStarted(phase)]
    }

    /// Arm `phase` at full length: what `start` will begin.
    fn arm(&mut self, phase: Phase) {
        self.phase = phase;
        self.total = match phase {
            Phase::Focus => self.settings.focus,
            Phase::ShortBreak => self.settings.short,
            Phase::LongBreak => self.settings.long,
        };
        self.remaining = self.total;
    }

    /// The current phase is over, by countdown (`completed`) or by skip. Starts whatever follows.
    /// The long break is earned by a multi-round cycle: with a single round, every break is short.
    fn end_phase(&mut self, completed: bool) -> Vec<Event> {
        match self.phase {
            Phase::Focus => {
                let mut events = vec![self.focus_ended(completed)];
                self.earned = completed;
                let next = if completed && self.settings.rounds > 1 && self.round >= self.settings.rounds {
                    Phase::LongBreak
                } else {
                    Phase::ShortBreak
                };
                self.state = State::Running;
                events.extend(self.begin(next));
                events
            }
            over @ (Phase::ShortBreak | Phase::LongBreak) => {
                let round = if self.earned && self.round < self.settings.rounds {
                    self.round + 1 // extended during a long break included
                } else if self.earned || over == Phase::LongBreak {
                    1
                } else {
                    self.round // a skipped focus is done again, not counted
                };
                self.earned = false;
                self.go_idle(round);
                vec![Event::BreakEnded(over)]
            }
        }
    }

    fn focus_ended(&self, completed: bool) -> Event {
        Event::FocusEnded { completed, seconds: (self.total - self.remaining).as_secs() as u32 }
    }

    fn go_idle(&mut self, round: u32) {
        self.state = State::Idle;
        self.phase = Phase::Focus;
        self.round = round;
        self.total = self.settings.focus;
        self.remaining = self.total;
    }
}

fn mins(n: u64) -> Duration {
    Duration::from_secs(n * 60)
}

/// Guards: a zero-length phase would let `tick` loop forever, and a cycle needs a round.
fn sane(s: Settings) -> Settings {
    Settings {
        focus: s.focus.max(Duration::from_secs(1)),
        short: s.short.max(Duration::from_secs(1)),
        long: s.long.max(Duration::from_secs(1)),
        rounds: s.rounds.max(1),
    }
}

/// Per-task rounds-plan bounds, matching the settings' rounds stepper.
pub const ROUNDS_MIN: u32 = 1;
/// Per-task rounds-plan bounds, matching the settings' rounds stepper.
pub const ROUNDS_MAX: u32 = 12;
/// Per-task break-plan bounds in seconds, matching the duration steppers (10 s – 2 h).
pub const BREAK_SECS_MIN: u64 = 10;
/// Per-task break-plan bounds in seconds, matching the duration steppers (10 s – 2 h).
pub const BREAK_SECS_MAX: u64 = 7200;

/// The settings a focus on a task runs with: its own focus plan where set, the globals
/// where `None`. An override touches the round count and the per-round (short) break;
/// the focus length and the earned long break keep the global values. Out-of-range
/// plan values clamp to the same bounds the steppers enforce.
#[must_use]
pub fn effective_settings(
    global: Settings,
    task_rounds: Option<u32>,
    task_break_secs: Option<u64>,
) -> Settings {
    Settings {
        rounds: task_rounds.map_or(global.rounds, |r| r.clamp(ROUNDS_MIN, ROUNDS_MAX)),
        short: task_break_secs.map_or(global.short, |s| {
            Duration::from_secs(s.clamp(BREAK_SECS_MIN, BREAK_SECS_MAX))
        }),
        ..global
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings { focus: mins(25), short: mins(5), long: mins(15), rounds: 2 }
    }

    /// A timer in the first focus round, just started.
    fn running() -> Pomodoro {
        let mut p = Pomodoro::new(settings());
        p.start();
        p
    }

    #[test]
    fn away_pauses_a_focus_and_gives_the_idle_time_back() {
        let mut p = running();
        p.tick(mins(12));
        assert!(p.away(mins(5)));
        assert_eq!(p.state(), State::Paused);
        assert_eq!(p.remaining(), mins(18), "13 left + 5 given back");
        assert!(!p.away(mins(5)), "already paused");
    }

    #[test]
    fn away_never_gives_back_more_than_the_phase() {
        let mut p = running();
        p.tick(mins(2));
        p.away(mins(9));
        assert_eq!(p.remaining(), mins(25));
    }

    #[test]
    fn away_leaves_breaks_alone() {
        let mut p = running();
        p.tick(mins(25));
        assert_eq!(p.phase(), Phase::ShortBreak);
        assert!(!p.away(mins(5)));
        assert_eq!(p.state(), State::Running);
    }

    fn focus_done(seconds: u32) -> Event {
        Event::FocusEnded { completed: true, seconds }
    }

    #[test]
    fn start_begins_the_first_focus_round() {
        let mut p = Pomodoro::new(settings());
        assert_eq!(p.state(), State::Idle);
        assert_eq!(p.start(), vec![Event::PhaseStarted(Phase::Focus)]);
        assert_eq!(
            (p.state(), p.phase(), p.round(), p.remaining(), p.total()),
            (State::Running, Phase::Focus, 1, mins(25), mins(25))
        );
    }

    #[test]
    fn focus_counting_to_zero_completes_it_and_starts_a_short_break() {
        let mut p = running();
        assert!(p.tick(mins(10)).is_empty());
        assert_eq!(p.remaining(), mins(15));
        assert_eq!(
            p.tick(mins(15)),
            vec![focus_done(1500), Event::PhaseStarted(Phase::ShortBreak)]
        );
        assert_eq!((p.state(), p.phase(), p.remaining()), (State::Running, Phase::ShortBreak, mins(5)));
    }

    #[test]
    fn one_tick_may_cross_several_phases_and_reports_them_in_order() {
        let mut p = running();
        assert_eq!(
            p.tick(mins(25) + mins(2)),
            vec![focus_done(1500), Event::PhaseStarted(Phase::ShortBreak)]
        );
        assert_eq!(p.remaining(), mins(3));
        // the rest of the break, then nine minutes nobody was watching: nothing starts by itself
        assert_eq!(p.tick(mins(3) + mins(9)), vec![Event::BreakEnded(Phase::ShortBreak)]);
        assert_eq!((p.state(), p.round(), p.remaining()), (State::Idle, 2, mins(25)));
    }

    #[test]
    fn a_finished_break_does_not_start_the_next_focus() {
        let mut p = running();
        p.tick(mins(25));
        assert_eq!(p.tick(mins(5)), vec![Event::BreakEnded(Phase::ShortBreak)]);
        assert_eq!(p.state(), State::Idle);
        assert!(p.tick(mins(40)).is_empty());
        assert_eq!((p.phase(), p.remaining()), (Phase::Focus, mins(25)));
    }

    #[test]
    fn the_last_round_earns_a_long_break() {
        let mut p = running();
        p.tick(mins(25));
        p.tick(mins(5));
        assert_eq!(p.start(), vec![Event::PhaseStarted(Phase::Focus)]);
        assert_eq!(
            p.tick(mins(25)),
            vec![focus_done(1500), Event::PhaseStarted(Phase::LongBreak)]
        );
        assert_eq!(p.remaining(), mins(15));
    }

    #[test]
    fn a_finished_long_break_returns_to_round_one() {
        let mut p = running();
        p.tick(mins(25));
        p.tick(mins(5));
        p.start();
        p.tick(mins(25));
        assert_eq!(p.tick(mins(15)), vec![Event::BreakEnded(Phase::LongBreak)]);
        assert_eq!((p.state(), p.phase(), p.round()), (State::Idle, Phase::Focus, 1));
    }

    #[test]
    fn pause_freezes_the_countdown_and_resume_continues_it() {
        let mut p = running();
        p.tick(mins(5));
        p.pause();
        assert_eq!(p.state(), State::Paused);
        assert!(p.tick(mins(30)).is_empty());
        assert_eq!(p.remaining(), mins(20));
        p.resume();
        assert_eq!(p.state(), State::Running);
        assert_eq!(p.tick(mins(20)), vec![focus_done(1500), Event::PhaseStarted(Phase::ShortBreak)]);
    }

    #[test]
    fn start_is_ignored_while_running_or_paused() {
        let mut p = running();
        assert!(p.start().is_empty());
        p.pause();
        assert!(p.start().is_empty());
        assert_eq!((p.state(), p.round()), (State::Paused, 1));
    }

    #[test]
    fn skipping_a_focus_reports_it_abandoned_and_starts_the_break() {
        let mut p = running();
        p.tick(mins(3) + Duration::from_secs(30));
        assert_eq!(
            p.skip(),
            vec![
                Event::FocusEnded { completed: false, seconds: 210 },
                Event::PhaseStarted(Phase::ShortBreak)
            ]
        );
        assert_eq!(p.state(), State::Running);
    }

    #[test]
    fn skipping_a_break_goes_idle_and_advances_the_round() {
        let mut p = running();
        p.tick(mins(25));
        assert_eq!(p.skip(), vec![Event::BreakEnded(Phase::ShortBreak)]);
        assert_eq!((p.state(), p.round()), (State::Idle, 2));
    }

    #[test]
    fn a_single_round_plan_starts_over_at_round_one() {
        let mut p = Pomodoro::new(Settings { rounds: 1, ..Settings::default() });
        p.start();
        p.tick(mins(25));
        assert_eq!(p.skip(), vec![Event::BreakEnded(Phase::ShortBreak)]);
        assert_eq!(p.round(), 1);
    }

    #[test]
    fn new_settings_keep_an_idle_break_armed() {
        let mut p = Pomodoro::new(Settings::default());
        p.select_phase(Phase::ShortBreak);
        p.set_settings(Settings { focus: mins(50), ..Settings::default() });
        assert_eq!((p.phase(), p.remaining()), (Phase::ShortBreak, mins(5)));
    }

    #[test]
    fn extending_during_the_long_break_goes_on_to_the_extra_round() {
        let mut p = running();
        p.tick(mins(25));
        p.tick(mins(5));
        p.start();
        p.tick(mins(25));
        assert_eq!(p.phase(), Phase::LongBreak);
        p.extend();
        assert!(p.tick(mins(15)).contains(&Event::BreakEnded(Phase::LongBreak)));
        assert_eq!((p.state(), p.round(), p.rounds()), (State::Idle, 3, 3), "idle, not started");
    }

    #[test]
    fn extending_stops_at_the_rounds_cap() {
        let mut p = Pomodoro::new(Settings { rounds: ROUNDS_MAX, ..Settings::default() });
        p.extend();
        assert_eq!(p.rounds(), ROUNDS_MAX);
    }

    #[test]
    fn skipped_focuses_never_earn_a_long_break() {
        let mut p = running();
        for _ in 0..3 {
            p.tick(mins(1));
            assert_eq!(p.skip()[1], Event::PhaseStarted(Phase::ShortBreak));
            p.skip();
            assert_eq!((p.state(), p.round()), (State::Idle, 1), "the round is done again");
            p.start();
        }
    }

    #[test]
    fn skip_works_while_paused() {
        let mut p = running();
        p.tick(mins(1));
        p.pause();
        assert_eq!(
            p.skip(),
            vec![
                Event::FocusEnded { completed: false, seconds: 60 },
                Event::PhaseStarted(Phase::ShortBreak)
            ]
        );
        assert_eq!((p.state(), p.phase()), (State::Running, Phase::ShortBreak));
    }

    #[test]
    fn inputs_outside_their_states_change_nothing() {
        let mut p = Pomodoro::new(settings());
        p.pause();
        p.resume();
        assert!(p.skip().is_empty());
        assert_eq!((p.state(), p.round()), (State::Idle, 1));
        p.start();
        p.pause();
        assert!(p.start().is_empty());
        assert_eq!(p.state(), State::Paused);
        p.resume();
        p.resume();
        assert_eq!(p.state(), State::Running);
    }

    #[test]
    fn resetting_a_focus_reports_it_abandoned_and_returns_to_round_one() {
        let mut p = running();
        p.tick(mins(25));
        p.tick(mins(5));
        p.start();
        p.tick(mins(2));
        assert_eq!(p.reset(), vec![Event::FocusEnded { completed: false, seconds: 120 }]);
        assert_eq!(
            (p.state(), p.phase(), p.round(), p.remaining()),
            (State::Idle, Phase::Focus, 1, mins(25))
        );
    }

    #[test]
    fn resetting_a_break_or_an_idle_timer_is_silent() {
        let mut p = Pomodoro::new(settings());
        assert!(p.reset().is_empty());
        p.start();
        p.tick(mins(25));
        assert_eq!(p.phase(), Phase::ShortBreak);
        assert!(p.reset().is_empty());
        assert_eq!((p.state(), p.round()), (State::Idle, 1));
    }

    #[test]
    fn new_settings_apply_to_later_phases_and_leave_the_running_one_alone() {
        let mut p = running();
        p.tick(mins(5));
        p.set_settings(Settings { focus: mins(50), short: mins(10), long: mins(30), rounds: 3 });
        assert_eq!(p.remaining(), mins(20));
        assert_eq!(
            p.tick(mins(20)),
            vec![focus_done(1500), Event::PhaseStarted(Phase::ShortBreak)]
        );
        assert_eq!(p.remaining(), mins(10));
        assert_eq!(p.rounds(), 3);
    }

    #[test]
    fn new_settings_while_idle_change_the_upcoming_focus() {
        let mut p = Pomodoro::new(settings());
        p.set_settings(Settings { focus: mins(50), ..settings() });
        assert_eq!((p.remaining(), p.total()), (mins(50), mins(50)));
    }

    #[test]
    fn shrinking_the_rounds_makes_the_current_round_the_last() {
        // round 2 of a 2-round cycle is the last: its break is the long one
        let mut p = running();
        p.tick(mins(25));
        p.tick(mins(5));
        p.start();
        p.tick(mins(10));
        p.set_settings(Settings { rounds: 2, ..settings() });
        let events = p.tick(mins(15));
        assert_eq!(events[1], Event::PhaseStarted(Phase::LongBreak));
        // a one-round cycle never earns the long break: every break is short
        let mut p = running();
        p.set_settings(Settings { rounds: 1, ..settings() });
        let events = p.tick(mins(25));
        assert_eq!(events[1], Event::PhaseStarted(Phase::ShortBreak));
    }

    #[test]
    fn zero_durations_cannot_spin_forever() {
        let zero = Duration::ZERO;
        let mut p = Pomodoro::new(Settings { focus: zero, short: zero, long: zero, rounds: 0 });
        assert_eq!(p.rounds(), 1);
        p.start();
        assert_eq!(p.tick(Duration::from_secs(3600)).len(), 3);
        assert_eq!(p.state(), State::Idle);
    }

    #[test]
    fn a_focus_is_logged_when_complete_or_at_least_a_minute_long() {
        assert!(loggable(true, 0));
        assert!(!loggable(false, 59));
        assert!(loggable(false, 60));
    }

    #[test]
    fn default_settings_are_25_5_and_15_minutes_times_4() {
        assert_eq!(
            Settings::default(),
            Settings { focus: mins(25), short: mins(5), long: mins(15), rounds: 4 }
        );
    }

    #[test]
    fn selecting_a_phase_while_idle_arms_it_silently() {
        let mut p = Pomodoro::new(settings());
        assert_eq!(p.select_phase(Phase::ShortBreak), Vec::new(), "arming is silent");
        assert_eq!(
            (p.state(), p.phase(), p.remaining(), p.total()),
            (State::Idle, Phase::ShortBreak, mins(5), mins(5))
        );
        assert_eq!(p.settings(), settings(), "settings untouched");
        // start begins what was selected, not always the focus
        assert_eq!(p.start(), vec![Event::PhaseStarted(Phase::ShortBreak)]);
        assert_eq!((p.state(), p.phase(), p.remaining()), (State::Running, Phase::ShortBreak, mins(5)));
    }

    #[test]
    fn selecting_focus_while_idle_returns_to_the_focus_arm() {
        let mut p = Pomodoro::new(settings());
        p.select_phase(Phase::LongBreak);
        assert_eq!(p.select_phase(Phase::Focus), Vec::new());
        assert_eq!((p.phase(), p.remaining(), p.total()), (Phase::Focus, mins(25), mins(25)));
        p.start();
        assert_eq!(p.phase(), Phase::Focus);
    }

    #[test]
    fn an_explicit_long_break_starts_without_being_earned() {
        // the earned-long-break rule governs automatic progression only
        let mut p = Pomodoro::new(settings());
        p.select_phase(Phase::LongBreak);
        p.start();
        assert_eq!((p.state(), p.phase(), p.remaining()), (State::Running, Phase::LongBreak, mins(15)));
    }

    #[test]
    fn selecting_a_break_while_paused_ends_the_focus_like_a_skip() {
        let mut p = running();
        p.tick(mins(3) + Duration::from_secs(30));
        p.pause();
        assert_eq!(
            p.select_phase(Phase::ShortBreak),
            vec![
                Event::FocusEnded { completed: false, seconds: 210 },
                Event::PhaseStarted(Phase::ShortBreak)
            ],
            "skip's exact event pattern"
        );
        assert_eq!((p.state(), p.phase(), p.remaining()), (State::Running, Phase::ShortBreak, mins(5)));
        assert_eq!(p.settings(), settings(), "settings untouched");
    }

    #[test]
    fn selecting_focus_while_paused_in_a_break_ends_the_break_like_a_skip() {
        let mut p = running();
        p.tick(mins(25));
        assert_eq!(p.phase(), Phase::ShortBreak);
        p.pause();
        assert_eq!(p.select_phase(Phase::Focus), vec![Event::BreakEnded(Phase::ShortBreak)]);
        assert_eq!(
            (p.state(), p.phase(), p.round(), p.remaining()),
            (State::Idle, Phase::Focus, 2, mins(25)),
            "breaks end to idle: nothing starts by itself"
        );
    }

    #[test]
    fn selecting_the_running_phase_changes_nothing() {
        // conservative: no mid-focus reconfiguration while the clock runs
        let mut p = running();
        p.tick(mins(2));
        assert_eq!(p.select_phase(Phase::ShortBreak), Vec::new());
        assert_eq!(
            (p.state(), p.phase(), p.remaining(), p.round()),
            (State::Running, Phase::Focus, mins(23), 1)
        );
        // the phase already paused in is no switch either
        p.pause();
        assert_eq!(p.select_phase(Phase::Focus), Vec::new());
        assert_eq!((p.state(), p.phase(), p.remaining()), (State::Paused, Phase::Focus, mins(23)));
    }

    #[test]
    fn a_task_plan_overrides_only_its_own_rounds_and_break() {
        let global = Settings { focus: mins(25), short: mins(5), long: mins(15), rounds: 4 };
        // both overrides set
        assert_eq!(
            effective_settings(global, Some(2), Some(600)),
            Settings { rounds: 2, short: mins(10), ..global }
        );
        // either one alone, the other falls through
        assert_eq!(
            effective_settings(global, Some(6), None),
            Settings { rounds: 6, ..global }
        );
        assert_eq!(
            effective_settings(global, None, Some(90)),
            Settings { short: Duration::from_secs(90), ..global }
        );
        // no plan at all: the globals stand
        assert_eq!(effective_settings(global, None, None), global);
        // focus and the earned long break are never overridden by a task plan
        assert_eq!(effective_settings(global, Some(1), Some(7200)).focus, global.focus);
        assert_eq!(effective_settings(global, Some(1), Some(7200)).long, global.long);
    }

    #[test]
    fn a_task_plan_clamps_to_the_stepper_bounds() {
        let global = Settings { focus: mins(25), short: mins(5), long: mins(15), rounds: 4 };
        // rounds 1..=12
        assert_eq!(effective_settings(global, Some(0), None).rounds, 1);
        assert_eq!(effective_settings(global, Some(13), None).rounds, 12);
        assert_eq!(effective_settings(global, Some(7), None).rounds, 7);
        // break 10 s ..= 2 h
        assert_eq!(
            effective_settings(global, None, Some(0)).short,
            Duration::from_secs(10)
        );
        assert_eq!(
            effective_settings(global, None, Some(100_000)).short,
            Duration::from_secs(7200)
        );
        assert_eq!(
            effective_settings(global, None, Some(1500)).short,
            Duration::from_secs(1500)
        );
    }

}
