//! DeskBuddy — wallpaper-driven themes, a pomodoro timer and a task list in one
//! resident window. See docs/superpowers/specs/.

mod care;
mod hotkeys;
mod engine;
mod pomodoro;
mod system_sense;
mod tasks;
mod tray;
mod ui;

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use pomodoro::{Event, Phase, Pomodoro, State};
use system_sense::MIN_POLL_INTERVAL;
use ui::buddy::{BuddyAppEvent, BuddyEngine, BuddyFrame, BuddyTickContext};
use ui::Palette;

/// Shared between the UI thread and the tray thread.
struct Shared {
    toggle: AtomicBool,
    /// The window was just asked to show: the heartbeat thread moves it to the current
    /// workspace, since a WM ignores a map request for a window it already manages.
    summon: AtomicBool,
    /// Another launch asked this one to show itself (see [`listen_for_launches`]).
    show: AtomicBool,
    start_pause: AtomicBool,
    quit: AtomicBool,
    /// Where the tray icon was right-clicked, in screen pixels: open the menu there.
    menu_at: Mutex<Option<(i16, i16)>>,
    /// Reminder notifications answered with an action: (task id, snoozed — else done).
    reminder_actions: Mutex<Vec<(i64, bool)>>,
    /// "Is the task done?" notifications answered with an action: (task id, answer).
    wrap_up_actions: Mutex<Vec<(i64, ui::pomodoro::WrapUp)>>,
    /// The `notify-send` still showing the "is the task done?" notification.
    wrap_up_notice: Mutex<Option<u32>>,
    /// `tray::IDLE`, `tray::FOCUS` or `tray::BREAK`
    phase: AtomicU8,
    ctx: Mutex<Option<egui::Context>>,
    /// The window is mapped on screen — the heartbeat thread's X11 ground truth.
    mapped: AtomicBool,
    /// The window's position on the root, in physical pixels.
    xwin_pos: Mutex<Option<(i32, i32)>>,
    /// The mouse position on the root, in physical pixels.
    pointer_pos: Mutex<Option<(f32, f32)>>,
    /// Global hotkey grabs parsed from the settings table.
    hotkeys: Mutex<Vec<crate::hotkeys::Hotkey>>,
    /// Set by a global hotkey press: skip the current phase.
    skip_phase: AtomicBool,
}

impl Shared {
    fn repaint(&self) {
        if let Ok(guard) = self.ctx.lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.request_repaint();
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Stats,
    Theme,
    Pomodoro,
    Tasks,
}

impl Tab {
    /// What the sidebar shows.
    fn label(self) -> &'static str {
        match self {
            Tab::Stats => "Overview",
            Tab::Theme => "Theme",
            Tab::Pomodoro => "Focus",
            Tab::Tasks => "Tasks",
        }
    }

    fn icon(self) -> ui::Icon {
        match self {
            Tab::Stats => ui::Icon::Grid,
            Tab::Theme => ui::Icon::Palette,
            Tab::Pomodoro => ui::Icon::Clock,
            Tab::Tasks => ui::Icon::Check,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EscapeLevel {
    Calendar,
    CaptureBlur,
    SettingsModal,
    TaskEditor,
    Toast,
    HideWindow,
}

struct App {
    shared: Arc<Shared>,
    visible: bool,
    /// Started without `--show`: hide the window the first time it maps.
    start_hidden: bool,
    tab: Tab,
    db: rusqlite::Connection,
    /// Shown in a full-width semantic red banner across all tabs.
    db_error: Option<String>,
    pomo: Pomodoro,
    /// The focus phase in progress: the task it is credited to, since when, and how many
    /// of its seconds were already logged to an earlier target (switched mid-focus).
    focus: Option<(Option<i64>, String, u32)>,
    /// The focus minute last written to the crash checkpoint.
    checkpoint_min: u32,
    /// Whether the focus phase that just ended completed; the next notification says so.
    focus_completed: bool,
    theme_id: ui::themes::ThemeId,
    backdrop: ui::themes::BackdropMode,
    sidebar_collapsed: bool,
    reduced_motion: bool,
    settings_open: bool,
    settings_modal: ui::settings::SettingsModal,
    toasts: ui::toast::ToastQueue,
    active_phase_started_at: Option<(Phase, chrono::NaiveDateTime)>,
    palette: Option<Palette>,
    last_tick: Instant,
    theme: ui::theme::ThemeTab,
    tasks_tab: ui::tasks::TasksTab,
    stats_tab: ui::stats::StatsTab,
    pomodoro_tab: ui::pomodoro::PomodoroTab,
    /// The Pomodoro tab's stats for a day; dropped when a session is logged.
    stats: Option<(chrono::NaiveDate, tasks::Stats)>,
    /// Reminders due before this were missed while DeskBuddy wasn't running.
    started: chrono::NaiveDateTime,
    reminder_check: Instant,
    next_reminder: Option<chrono::NaiveDateTime>,
    /// The tray menu's top-left while it is open, and whether it has had focus yet.
    menu: Option<(egui::Pos2, bool)>,
    /// Whether dunst is paused for the running focus, and by whom.
    dnd: Dnd,
    /// For asking X how long since the last key or mouse input; None without X.
    x: Option<(x11rb::rust_connection::RustConnection, u32)>,
    idle_check: Instant,
    /// The running focus was auto-paused because the user was away; cleared on resume,
    /// skip, reset, or once the welcome-back notice has been shown.
    away_paused: bool,
    /// The last buddy line spoken through the voice engine, so a bubble is spoken
    /// once instead of every frame.
    spoken_buddy: Option<String>,
    /// The task whose planned rounds just ran out, awaiting "done or one more round?".
    wrap_up: Option<(i64, String)>,
    /// Living mascot personality engine and expression arbitrator.
    buddy: BuddyEngine,
    /// Previous frame's wordmark hover state for dwell detection.
    wordmark_hovered: bool,
    /// Previous Pomodoro state for detecting pause/resume transitions from any source.
    prev_pomo_state: State,
    /// Previous `(open, done)` task counts for detecting task creation/completion.
    prev_task_counts: Option<(i64, i64)>,
    nudger: care::Nudger,
    nudge_check: Instant,
    /// Desktop/system sensor poller for Buddy; see [`App::poll_system_sense`].
    sense: system_sense::SystemSense,
    /// Last time [`App::poll_system_sense`] ran; the throttle that keeps its
    /// subprocess spawns off the per-frame path.
    last_sense: Instant,
    data_epoch: u64,
    /// `Connection::total_changes` when the fields below were read; `None` forces a read.
    db_seen: Option<u64>,
    /// The active task, re-read only after a DB write (frames render it, not query it).
    cached_active: Option<tasks::Task>,
    /// The `dnd` setting, re-read only after a DB write.
    dnd_enabled: bool,
    /// The user's interface size in percent, re-read only after a DB write.
    ui_scale_pct: i64,
}

impl App {
    fn new(shared: Arc<Shared>, visible: bool) -> Result<App, String> {
        let (db, db_error) = open_db()?;
        let settings = tasks::load_pomo_settings(&db);
        let theme = ui::theme::ThemeTab::new(&db);
        let theme_id =
            ui::themes::ThemeId::from_key(&tasks::get_setting(&db, "ui_theme").unwrap_or_default());
        let backdrop = ui::themes::BackdropMode::from_key(
            &tasks::get_setting(&db, "ui_backdrop").unwrap_or_default(),
        );
        let sidebar_collapsed =
            tasks::get_setting(&db, "ui_sidebar_collapsed").as_deref() == Some("on");
        let reduced_motion = tasks::get_setting(&db, "ui_reduced_motion").as_deref() == Some("on");
        let palette = ui::themes::preset(theme_id, engine::current_colors().as_ref());
        // dunst still at our level means DeskBuddy died mid-focus: don't keep holding
        // the user's notifications
        if dunst_level() == Some(DND_LEVEL) {
            set_dunst_level(0);
        }
        let now = Instant::now();
        let mut buddy = BuddyEngine::new(now);
        buddy.on_app_event(BuddyAppEvent::AppStarted, now);
        let prev_task_counts = tasks::counts(&db, tasks::today())
            .ok()
            .map(|c| (c.open, c.done));
        Ok(App {
            shared,
            visible,
            start_hidden: !visible,
            tab: Tab::Stats,
            db,
            db_error,
            pomo: Pomodoro::new(settings),
            focus: None,
            focus_completed: true,
            theme_id,
            backdrop,
            sidebar_collapsed,
            reduced_motion,
            settings_open: false,
            settings_modal: ui::settings::SettingsModal::new(),
            toasts: ui::toast::ToastQueue::new(),
            active_phase_started_at: None,
            palette: Some(palette),
            last_tick: now,
            theme,
            tasks_tab: ui::tasks::TasksTab::new(),
            stats_tab: ui::stats::StatsTab::new(),
            pomodoro_tab: ui::pomodoro::PomodoroTab::new(),
            stats: None,
            started: chrono::Local::now().naive_local(),
            // in the past, so the first frame checks at once: missed reminders fire on start
            reminder_check: now - Duration::from_secs(2),
            next_reminder: None,
            menu: None,
            dnd: Dnd::Off,
            x: x11rb::connect(None).ok().map(|(conn, screen)| {
                let root = x11rb::connection::Connection::setup(&conn).roots[screen].root;
                (conn, root)
            }),
            idle_check: now,
            away_paused: false,
            spoken_buddy: None,
            wrap_up: None,
            buddy,
            wordmark_hovered: false,
            prev_pomo_state: State::Idle,
            prev_task_counts,
            nudger: care::Nudger::new(care::random()),
            nudge_check: now,
            sense: system_sense::SystemSense::new(Some(engine::state::state_dir().join("current"))),
            last_sense: now,
            data_epoch: 0,
            db_seen: None,
            cached_active: None,
            dnd_enabled: true,
            ui_scale_pct: 100,
            checkpoint_min: 0,
        })
    }

    fn current_palette(&self) -> Palette {
        self.palette
            .unwrap_or_else(|| ui::themes::preset(self.theme_id, None))
    }

    /// Turn the machine's events into side effects: session rows, notifications, tray colour.
    fn handle(&mut self, events: Vec<Event>) {
        // the focus that just ended finished its task's plan: its break notice asks
        let mut ask = false;
        for event in events {
            match event {
                Event::PhaseStarted(Phase::Focus) => {
                    self.wrap_up = None;
                    self.close_wrap_up_notice();
                    // the Focus tab's Start button bypasses the plan; rounds are read at
                    // focus end and breaks start later, so applying it now still counts
                    self.apply_focus_plan();
                    self.focus = Some((self.active_task().map(|t| t.id), tasks::now(), 0));
                    self.active_phase_started_at =
                        Some((Phase::Focus, chrono::Local::now().naive_local()));
                    self.buddy
                        .on_app_event(BuddyAppEvent::FocusStarted, Instant::now());
                }
                Event::FocusEnded { completed, seconds } => {
                    self.focus_completed = completed;
                    let focus_task = self.focus.as_ref().and_then(|(task, _, _)| *task);
                    if let Some((task, started, logged)) = self.focus.take() {
                        let seconds = seconds.saturating_sub(logged);
                        if pomodoro::loggable(completed, seconds) {
                            self.log_session(task, &started, i64::from(seconds), completed);
                        }
                    }
                    self.clear_focus_checkpoint();
                    if completed {
                        ask = self.open_wrap_up(focus_task);
                        let all_tasks_done =
                            tasks::counts(&self.db, tasks::today()).is_ok_and(|c| c.open == 0);
                        self.buddy.on_app_event(
                            BuddyAppEvent::FocusCompleted { all_tasks_done },
                            Instant::now(),
                        );
                    } else if pomodoro::loggable(completed, seconds) {
                        self.buddy
                            .on_app_event(BuddyAppEvent::FocusAbandoned, Instant::now());
                    }
                }
                // a break starting: the focus that just ended is what this announces,
                // with the break's care action as a second line
                Event::PhaseStarted(next) => {
                    self.active_phase_started_at = Some((next, chrono::Local::now().naive_local()));
                    let (head, body) = focus_ended_text(
                        !self.focus_completed,
                        next,
                        self.pomo.total().as_secs() / 60,
                        self.pomo.rounds(),
                    );
                    let notify_body = match self.active_task() {
                        Some(t) => format!("{body} · {}\n{}", t.title, care::break_line()),
                        None => format!("{body}\n{}", care::break_line()),
                    };
                    match self.wrap_up.as_ref().filter(|_| ask) {
                        Some((id, _)) => self.notify_wrap_up(*id, &head, &notify_body),
                        None => {
                            Self::notify(&head, &notify_body);
                            ui::voice::speak(&self.db, ui::voice::Category::Phase, &head);
                        }
                    }
                    if self.focus_completed {
                        self.toasts.push(
                            format!("{head} — {body}"),
                            ui::toast::ToastKind::Info,
                            None,
                        );
                    }
                    self.buddy
                        .on_app_event(BuddyAppEvent::BreakStarted, Instant::now());
                }
                Event::BreakEnded(_) => {
                    let body = break_over_text(self.pomo.round(), self.pomo.rounds());
                    Self::notify("Break over", &body);
                    ui::voice::speak(&self.db, ui::voice::Category::Phase, "Break over.");
                    self.toasts.push(
                        format!("Break over · {body}"),
                        ui::toast::ToastKind::Info,
                        None,
                    );
                    self.buddy
                        .on_app_event(BuddyAppEvent::BreakEnded, Instant::now());
                }
            }
        }
        if self.pomo.state() == State::Idle {
            self.active_phase_started_at = None;
        }
        self.tray_phase();
    }

    /// Speak a buddy bubble line through the voice engine when it changes: the same
    /// line is never spoken twice in a row, and an expired bubble re-arms the line.
    fn speak_buddy_line(&mut self, line: Option<&str>) {
        match line {
            Some(text) => {
                if self.spoken_buddy.as_deref() != Some(text) {
                    self.spoken_buddy = Some(text.to_owned());
                    ui::voice::speak(&self.db, ui::voice::Category::Buddy, text);
                }
            }
            None => self.spoken_buddy = None,
        }
    }

    /// Fire the reminders whose time has come (checked once a second) and keep a frame
    /// booked for the next one: frames stop when the window is hidden and idle, and egui
    /// keeps only the wake-ups requested in the current frame.
    fn reminders(&mut self, ctx: &egui::Context) {
        let now = chrono::Local::now().naive_local();
        if self.reminder_check.elapsed() >= Duration::from_secs(1) {
            self.reminder_check = Instant::now();
            let due = tasks::due_reminders(&self.db, now).unwrap_or_else(|e| {
                // said, not swallowed: an unreadable row once silenced every reminder
                self.db_error = Some(format!("reminders not checked: {e}"));
                Vec::new()
            });
            // one chime per batch: several missed reminders at startup ring once
            if !due.is_empty() {
                self.chime();
            }
            for t in due {
                let body = if t.notes.trim().is_empty() {
                    t.title.clone()
                } else {
                    format!("{} — {}", t.title, t.notes.trim())
                };
                let head = reminder_head(t.remind_at(), self.started);
                if !self.notify_reminder(t.id, head, &body) {
                    // no notification daemon tool: say it in the app rather than not at all
                    self.toasts.push(format!("{head}: {body}"), ui::toast::ToastKind::Info, None);
                }
                self.buddy
                    .on_app_event(BuddyAppEvent::ReminderTriggered, Instant::now());
                // unmarked, it would fire again every second
                if let Err(e) = tasks::mark_reminded(&self.db, t.id) {
                    self.db_error = Some(format!("reminder not marked as fired: {e}"));
                }
            }
            self.next_reminder = tasks::next_reminder(&self.db, now).ok().flatten();
            self.recap(now);
            self.care();
        }
        // a minute at most: catches reminders added since and clock changes
        let wait = match self.next_reminder {
            Some(at) => (at - now).to_std().unwrap_or(Duration::from_secs(1)),
            None => Duration::from_secs(60),
        };
        ctx.request_repaint_after(wait.min(Duration::from_secs(60)));
    }

    /// The tray's right-click menu: a small undecorated window of its own, so it shows
    /// whether the main window is visible or not. Closes on a choice, on Esc, on a second
    /// right-click, and when it loses focus (a click anywhere else).
    fn tray_menu(&mut self, ctx: &egui::Context) {
        if let Some(click) = self.shared.menu_at.lock().ok().and_then(|mut g| g.take()) {
            self.menu = match self.menu {
                Some(_) => None,
                None => Some((menu_pos(click, ctx.pixels_per_point()), false)),
            };
        }
        let Some((pos, had_focus)) = self.menu else {
            return;
        };
        let size = egui::vec2(MENU_WIDTH, 112.0);
        let builder = egui::ViewportBuilder::default()
            .with_title("DeskBuddy menu")
            .with_position(pos)
            .with_inner_size(size)
            // min = max: tiling window managers float it, like the main window
            .with_min_inner_size(size)
            .with_max_inner_size(size)
            .with_resizable(false)
            .with_decorations(false)
            .with_always_on_top()
            .with_window_type(egui::X11WindowType::PopupMenu);
        let labels = menu_labels(self.visible, self.pomo.state());
        let fill = ctx.style().visuals.window_fill;
        let (mut choice, mut focused) = (None, None);
        let mut escape = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("tray-menu"),
            builder,
            |ctx, _| {
                let frame = egui::Frame::none().fill(fill).inner_margin(6.0);
                egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
                    for (i, label) in labels.iter().enumerate() {
                        if i == 2 {
                            ui.separator();
                        }
                        let item = egui::Button::new(*label)
                            .frame(false)
                            .min_size(egui::vec2(ui.available_width(), 26.0));
                        if ui.add(item).clicked() {
                            choice = Some(i);
                        }
                    }
                });
                focused = ctx.input(|i| i.viewport().focused);
                escape = ctx
                    .input(|i| i.key_pressed(egui::Key::Escape) || i.viewport().close_requested());
            },
        );
        let flag = match choice {
            Some(0) => Some(&self.shared.toggle),
            Some(1) => Some(&self.shared.start_pause),
            Some(_) => Some(&self.shared.quit),
            None => None,
        };
        if let Some(flag) = flag {
            flag.store(true, Ordering::Relaxed);
            ctx.request_repaint();
        }
        let lost_focus = had_focus && focused == Some(false);
        self.menu = if flag.is_some() || escape || lost_focus {
            None
        } else {
            Some((pos, had_focus || focused == Some(true)))
        };
    }

    fn hide(&mut self, ctx: &egui::Context) {
        self.visible = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    fn tray_phase(&self) {
        let phase = match (self.pomo.state(), self.pomo.phase()) {
            (State::Idle, _) => tray::IDLE,
            (_, Phase::Focus) => tray::FOCUS,
            _ => tray::BREAK,
        };
        self.shared.phase.store(phase, Ordering::Relaxed);
    }

    fn active_task(&self) -> Option<tasks::Task> {
        tasks::active(&self.db).ok().flatten()
    }

    /// Stores secrets Buddy reports as found, announcing each one the first time.
    fn record_secrets(&mut self) {
        for secret in self.buddy.take_discoveries() {
            let mut found =
                tasks::get_setting(&self.db, ui::buddy::SECRETS_KEY).unwrap_or_default();
            if secret.is_in(&found) {
                continue;
            }
            if !found.is_empty() {
                found.push(',');
            }
            found.push_str(secret.key());
            match tasks::set_setting(&self.db, ui::buddy::SECRETS_KEY, &found) {
                Ok(()) => self.toasts.push(
                    format!("Secret found: {} (see Settings)", secret.name()),
                    ui::toast::ToastKind::Info,
                    None,
                ),
                Err(e) => self.db_error = Some(format!("secret not saved: {e}")),
            }
        }
    }

    /// Re-reads what frames render from the DB, only when a write happened since the
    /// last read: a key compare per frame instead of queries per frame.
    fn refresh_db_cache(&mut self) {
        let rev = self.db.total_changes();
        if self.db_seen == Some(rev) {
            return;
        }
        // counts first: a change bumps data_epoch and tells Buddy, as the Tasks tab did
        if self.db_seen.is_some() {
            self.sync_task_count_events(Instant::now());
        }
        self.db_seen = Some(rev);
        self.cached_active = self.active_task();
        self.follow_focus_target();
        // the picked task's own rounds and break show before Start, not only after
        if self.pomo.state() == State::Idle {
            self.apply_focus_plan();
        }
        self.dnd_enabled = tasks::get_setting(&self.db, "dnd").as_deref() != Some("off");
        self.ui_scale_pct = ui::settings::ui_scale_pct(&self.db);
    }

    /// Zooms the UI to fit the window (see [`fit_zoom`]) times the user's interface size.
    fn apply_zoom(&self, ctx: &egui::Context) {
        let native = ctx.native_pixels_per_point().unwrap_or(1.0).max(0.1);
        // the window in native points: independent of the zoom being set, so no feedback
        let size = ctx.screen_rect().size() * ctx.pixels_per_point() / native;
        let zoom = fit_zoom(size.x, size.y, self.ui_scale_pct as f32 / 100.0);
        if (ctx.zoom_factor() - zoom).abs() > 0.001 {
            ctx.set_zoom_factor(zoom);
        }
    }

    /// Ctrl + / Ctrl - / Ctrl 0: the interface size, stored like the Settings stepper.
    fn handle_zoom_keys(&mut self, ctx: &egui::Context) {
        let pressed = |keys: &[egui::Key]| {
            ctx.input_mut(|i| {
                keys.iter()
                    .any(|&k| i.consume_key(egui::Modifiers::COMMAND, k))
            })
        };
        let pct = self.ui_scale_pct;
        let next = if pressed(&[egui::Key::Plus, egui::Key::Equals]) {
            ui::settings::step_ui_scale(pct, true)
        } else if pressed(&[egui::Key::Minus]) {
            ui::settings::step_ui_scale(pct, false)
        } else if pressed(&[egui::Key::Num0]) {
            100
        } else {
            return;
        };
        if next == pct {
            return;
        }
        match tasks::set_setting(&self.db, ui::settings::UI_SCALE_KEY, &next.to_string()) {
            Ok(()) => self.ui_scale_pct = next,
            Err(e) => self.db_error = Some(format!("interface size not saved: {e}")),
        }
    }

    fn log_session(&mut self, task: Option<i64>, started: &str, seconds: i64, completed: bool) {
        self.stats = None;
        self.data_epoch = self.data_epoch.wrapping_add(1);
        if let Err(e) =
            tasks::add_session(&self.db, task, started, &tasks::now(), seconds, completed)
        {
            self.db_error = Some(format!("session not saved: {e}"));
        }
    }

    /// A reminder stays up (critical: dunst also shows it through Do Not Disturb) with
    /// Snooze and Done actions; the answer comes back through `Shared`, as it may come
    /// long after.
    /// False when the notification could not be shown.
    fn notify_reminder(&self, id: i64, head: &str, body: &str) -> bool {
        let actions = ["snooze=Snooze 10 min", "done=Done"];
        self.notify_with_actions(head, body, actions, move |shared, _, key| {
            let snoozed = match key {
                "snooze" => true,
                "done" => false,
                _ => return, // dismissed or expired
            };
            if let Ok(mut actions) = shared.reminder_actions.lock() {
                actions.push((id, snoozed));
            }
        })
        .is_some()
    }

    /// The focus notice when a task's planned rounds ran out: Mark done or One more round.
    fn notify_wrap_up(&self, id: i64, head: &str, body: &str) {
        let actions = ["done=Mark done", "more=One more round"];
        self.close_wrap_up_notice();
        let pid = self.notify_with_actions(head, body, actions, move |shared, pid, key| {
            if let Ok(mut notice) = shared.wrap_up_notice.lock() {
                if *notice == Some(pid) {
                    *notice = None;
                }
            }
            let pick = match key {
                "done" => ui::pomodoro::WrapUp::Done,
                "more" => ui::pomodoro::WrapUp::OneMore,
                _ => return, // dismissed or expired: the Focus tab still asks
            };
            if let Ok(mut actions) = shared.wrap_up_actions.lock() {
                actions.push((id, pick));
            }
        });
        if let Ok(mut notice) = self.shared.wrap_up_notice.lock() {
            *notice = pid;
        }
    }

    /// Take down the "is the task done?" notification once the app has its answer or
    /// the question is moot: interrupted, `notify-send` closes what it showed.
    fn close_wrap_up_notice(&self) {
        let pid = self.shared.wrap_up_notice.lock().ok().and_then(|mut g| g.take());
        if let Some(pid) = pid {
            if !spawn_reaped("kill", &["-INT", &pid.to_string()]) {
                eprintln!("desk-buddy: kill not found, notification left up");
            }
        }
    }

    /// A critical notification with two `key=Label` actions. A thread waits for the answer
    /// and hands its pid and the picked key (empty when dismissed) to `on_pick`, then wakes
    /// the UI. Returns the pid of the waiting `notify-send`.
    fn notify_with_actions(
        &self,
        head: &str,
        body: &str,
        [first, second]: [&str; 2],
        on_pick: impl FnOnce(&Shared, u32, &str) + Send + 'static,
    ) -> Option<u32> {
        ui::voice::speak(&self.db, ui::voice::Category::Reminder, &format!("Reminder: {body}"));
        let child = Command::new("notify-send")
            .args([
                "-a",
                "DeskBuddy",
                "-u",
                "critical",
                "-A",
                first,
                "-A",
                second,
                head,
                body,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(child) = child else {
            eprintln!("desk-buddy: notify-send not found, skipped");
            return None;
        };
        let pid = child.id();
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let Ok(out) = child.wait_with_output() else {
                return;
            };
            on_pick(&shared, pid, String::from_utf8_lossy(&out.stdout).trim());
            shared.repaint();
        });
        Some(pid)
    }

    /// After a completed focus on `focus_task`: open the "is it done?" question when
    /// the task's plan has run out. True when it opened.
    fn open_wrap_up(&mut self, focus_task: Option<i64>) -> bool {
        let (round, rounds) = (self.pomo.round(), self.pomo.rounds());
        let due = self
            .active_task()
            .filter(|t| Some(t.id) == focus_task && wrap_up_due(t.rounds.is_some(), round, rounds));
        match due {
            Some(t) => {
                self.wrap_up = Some((t.id, t.title));
                true
            }
            None => false,
        }
    }

    /// Apply what was picked on "is the task done?" notifications.
    fn wrap_up_actions(&mut self) {
        let actions = self
            .shared
            .wrap_up_actions
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();
        for (id, pick) in actions {
            self.answer_wrap_up(id, pick);
        }
    }

    /// Answer the open "is the task done?" question for task `id`. A late answer to a
    /// question already answered (in the app, or superseded by a new focus) is ignored.
    fn answer_wrap_up(&mut self, id: i64, pick: ui::pomodoro::WrapUp) {
        let Some((asked, title)) = self.wrap_up.take() else {
            return;
        };
        self.close_wrap_up_notice();
        if asked != id {
            self.wrap_up = Some((asked, title));
            return;
        }
        // another target was picked, or the task was closed, since: the question is moot
        if self.active_task().map(|t| t.id) != Some(id) {
            return;
        }
        match pick {
            ui::pomodoro::WrapUp::Dismiss => {}
            ui::pomodoro::WrapUp::Done => match tasks::set_done(&self.db, id, true) {
                Err(e) => self.db_error = Some(format!("task not marked done: {e}")),
                Ok(()) => self.handle_tasks_action(ui::tasks::TasksAction::TaskToggledDone {
                    task_id: id,
                    was_done: false,
                    title,
                }),
            },
            // the break stays: the extra round is there to start when the user is ready
            ui::pomodoro::WrapUp::OneMore => {
                let task = self.active_task();
                ui::pomodoro::extend(&mut self.pomo, &self.db, task.as_ref());
                self.toasts.push(
                    format!("One more round for {title} — start it after your break"),
                    ui::toast::ToastKind::Info,
                    None,
                );
            }
        }
    }

    /// Care nudges after a stretch of activity. Critical, so they show through Do Not
    /// Disturb, but they expire on their own, don't chime, and carry a smile instead of
    /// the critical warning icon.
    fn care(&mut self) {
        let elapsed = self.nudge_check.elapsed();
        self.nudge_check = Instant::now();
        if tasks::get_setting(&self.db, "care").as_deref() == Some("off") {
            return;
        }
        // while a focus runs, care nudges hold off entirely — the pomodoro's break
        // is the care moment, and its notification carries the action
        if self.pomo.state() == State::Running && self.pomo.phase() == Phase::Focus {
            self.nudger.suppress();
            return;
        }
        if let Some(nudge) = self.nudger.tick(elapsed, self.idle(), care::random()) {
            let message = nudge.1;
            self.buddy
                .on_app_event(BuddyAppEvent::CareNudge(nudge), Instant::now());
            if !spawn_reaped(
                "notify-send",
                &[
                    "-a",
                    "DeskBuddy",
                    "-u",
                    "critical",
                    "-t",
                    "8000",
                    "-i",
                    "face-smile",
                    "Take care",
                    message,
                ],
            ) {
                eprintln!("desk-buddy: notify-send not found, skipped");
            }
            ui::voice::speak(&self.db, ui::voice::Category::Care, message);
        }
    }

    /// The end-of-day recap notification, once a day at its time.
    fn recap(&mut self, now: chrono::NaiveDateTime) {
        if tasks::get_setting(&self.db, "recap").as_deref() == Some("off") {
            return;
        }
        let last = tasks::get_setting(&self.db, "recap_last").and_then(|s| s.parse().ok());
        if !recap_due(now, ui::stats::recap_time(&self.db), last, self.started) {
            return;
        }
        let today = now.date();
        // marked first: a failing query must not retry every second
        if let Err(e) = tasks::set_setting(&self.db, "recap_last", &today.to_string()) {
            eprintln!("desk-buddy: failed to save recap_last: {e}");
        }
        match ui::stats::recap(&self.db, today) {
            Ok(body) => {
                Self::notify("Today", &body);
                ui::voice::speak(&self.db, ui::voice::Category::Recap, &body);
            }
            Err(e) => self.db_error = Some(format!("recap not made: {e}")),
        }
    }

    /// Apply what was picked on reminder notifications.
    fn reminder_actions(&mut self) {
        let actions = self
            .shared
            .reminder_actions
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();
        for (id, snoozed) in actions {
            let result = if snoozed {
                tasks::snooze(&self.db, id, snooze_at(chrono::Local::now().naive_local()))
            } else {
                tasks::set_done(&self.db, id, true)
            };
            match result {
                Err(e) => self.db_error = Some(format!("reminder not updated: {e}")),
                Ok(()) => {
                    self.data_epoch = self.data_epoch.wrapping_add(1);
                    let now = Instant::now();
                    let ev = if snoozed {
                        BuddyAppEvent::ReminderDismissed
                    } else {
                        let all_done =
                            tasks::counts(&self.db, tasks::today()).is_ok_and(|c| c.open == 0);
                        self.refresh_task_counts();
                        BuddyAppEvent::TaskCompleted { all_done }
                    };
                    self.buddy.on_app_event(ev, now);
                }
            }
            // look for the next reminder now: a snooze may be the soonest
            self.reminder_check = Instant::now() - Duration::from_secs(2);
        }
    }

    /// Once a second during a focus: away (no input) for 5 minutes pauses it, and those
    /// minutes don't count; back at a focus paused this way, one notice offers to
    /// continue. `away_paused` keeps the return notice to once per episode.
    fn away_check(&mut self) {
        let state = self.pomo.state();
        let running_focus = state == State::Running && self.pomo.phase() == Phase::Focus;
        // resumed, skipped or reset on their own: the away episode is over
        if self.away_paused && state != State::Paused {
            self.away_paused = false;
        }
        if !running_focus && !self.away_paused {
            return;
        }
        if self.idle_check.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.idle_check = Instant::now();
        let idle = self.idle();
        let (paused_by_away, action) = away_action(self.away_paused, running_focus, idle);
        self.away_paused = paused_by_away;
        match action {
            Some(Away::Pause) => {
                let idle = idle.unwrap_or(AWAY);
                self.pomo.away(idle);
                self.tray_phase();
                // critical, so dunst can't hold it while the user is out: the record of
                // the automatic pause is still on screen when they come back
                Self::notify_urgent(
                    "Focus paused",
                    &format!(
                        "You were away {} min, so it doesn't count. The timer was set back to {}.",
                        idle.as_secs() / 60,
                        ui::pomodoro::clock(self.pomo.remaining())
                    ),
                );
                ui::voice::speak(&self.db, ui::voice::Category::Phase, "Focus paused. You were away.");
            }
            Some(Away::Greet) => {
                Self::notify(
                    "Welcome back",
                    &format!(
                        "Your focus was paused while you were away, at {}. Press Space to continue.",
                        ui::pomodoro::clock(self.pomo.remaining())
                    ),
                );
            }
            None => {}
        }
    }

    /// The mouse position on screen, in physical pixels.
    fn idle(&self) -> Option<Duration> {
        use x11rb::protocol::screensaver::ConnectionExt;
        let (conn, root) = self.x.as_ref()?;
        let info = conn.screensaver_query_info(*root).ok()?.reply().ok()?;
        Some(Duration::from_millis(info.ms_since_user_input.into()))
    }

    /// Pause dunst while a focus runs, when the setting allows.
    fn do_not_disturb(&mut self) {
        let focusing = self.pomo.state() == State::Running && self.pomo.phase() == Phase::Focus;
        let (next, level) = dnd(self.dnd, focusing, self.dnd_enabled, dunst_level);
        if let Some(level) = level {
            set_dunst_level(level);
        }
        self.dnd = next;
    }

    fn notify(head: &str, body: &str) {
        if !spawn_reaped("notify-send", &["-a", "DeskBuddy", head, body]) {
            eprintln!("desk-buddy: notify-send not found, skipped");
        }
    }

    /// A critical notification: dunst shows it over Do Not Disturb and keeps it until
    /// dismissed — the record of an automatic action waits for the user to come back.
    fn notify_urgent(head: &str, body: &str) {
        if !spawn_reaped(
            "notify-send",
            &["-a", "DeskBuddy", "-u", "critical", head, body],
        ) {
            eprintln!("desk-buddy: notify-send not found, skipped");
        }
    }

    /// The phase-end sound, unless the `sound` setting is off. First player that starts wins.
    fn chime(&self) {
        if tasks::get_setting(&self.db, "sound").as_deref() == Some("off") {
            return;
        }
        static WARNED: AtomicBool = AtomicBool::new(false);
        let played = std::path::Path::new(CHIME).exists()
            && [
                ("canberra-gtk-play", &["-f", CHIME][..]),
                ("pw-play", &[CHIME][..]),
                ("paplay", &[CHIME][..]),
            ]
            .iter()
            .any(|(player, args)| spawn_reaped(player, args));
        if !played && !WARNED.swap(true, Ordering::Relaxed) {
            eprintln!("desk-buddy: no sound player or {CHIME}, chime skipped");
        }
    }

    /// Collapsible quiet sidebar: Buddy header + collapse button, dialogue slot, nav rows,
    /// and Settings/Quit footer.
    fn sidebar(&mut self, ui: &mut egui::Ui, palette: &Palette, compact: bool) {
        let now = Instant::now();
        let frame = self.sidebar_header(ui, palette, compact, now);
        // voice the bubble when its line changes (spoken once, not per frame)
        self.speak_buddy_line(frame.speech.as_deref());
        if compact {
            ui.add_space(10.0);
        } else {
            ui::buddy::render_dialogue_slot(ui, palette, frame.speech.as_deref());
            ui.add_space(6.0);
        }
        self.sidebar_nav(ui, palette, compact);
        self.sidebar_footer(ui, palette, compact);
    }

    fn sidebar_header(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        compact: bool,
        now: Instant,
    ) -> BuddyFrame {
        if compact {
            self.wordmark_hovered = false;
            return self.sidebar_header_compact(ui, palette, now);
        }
        self.sidebar_header_expanded(ui, palette, now)
    }

    fn sidebar_header_compact(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        now: Instant,
    ) -> BuddyFrame {
        let mut frame_out = None;
        ui.vertical_centered(|ui| {
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(38.0, 38.0), egui::Sense::click());
            let frame = self.tick_and_frame_buddy(ui.ctx(), rect.center(), response.hovered(), now);
            ui::buddy::paint_buddy(ui.painter(), rect, palette, &frame);
            if response.clicked() {
                self.buddy.on_buddy_click(now);
            }
            if let Some(line) = frame.speech.as_deref() {
                // no dialogue slot in the narrow sidebar: Buddy speaks in a bubble beside it
                ui::buddy::render_speech_bubble(
                    ui.ctx(),
                    egui::pos2(rect.right() + 14.0, rect.top() + 4.0),
                    palette,
                    line,
                );
            }
            frame_out = Some(frame);
        });
        ui.add_space(6.0);
        self.render_collapse_button(ui, palette, true, now);
        frame_out.unwrap_or_else(|| {
            let (focus, brk, paused) = self.pomo_buddy_flags();
            self.buddy.frame(now, focus, brk, paused)
        })
    }

    fn sidebar_header_expanded(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        now: Instant,
    ) -> BuddyFrame {
        ui.horizontal(|ui| {
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::click());
            let frame = self.tick_and_frame_buddy(ui.ctx(), rect.center(), response.hovered(), now);
            self.render_header_wordmark(ui, palette, rect, &frame, now);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.render_collapse_button(ui, palette, false, now);
            });
            ui::buddy::paint_buddy(ui.painter(), rect, palette, &frame);
            let mut clicked = response.clicked();
            if frame.eat_progress.is_some() {
                let stretch_target = buddy_body_rect(rect, &frame);
                let stretch_resp = ui.interact(
                    stretch_target,
                    ui.id().with("buddy-stretch"),
                    egui::Sense::click(),
                );
                clicked |= stretch_resp.clicked();
                if frame.eat_stuck {
                    stretch_resp.on_hover_text("Click to help!");
                }
            }
            if clicked {
                self.buddy.on_buddy_click(now);
            }
            frame
        })
        .inner
    }

    fn render_header_wordmark(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        buddy_rect: egui::Rect,
        frame: &BuddyFrame,
        now: Instant,
    ) {
        let (focus_running, _, _) = self.pomo_buddy_flags();
        let subline = if self.pomo.state() == State::Running {
            "FOCUS MODE"
        } else {
            "STANDBY"
        };
        let wordmark_text = ui::buddy::wordmark_visible_slice(frame.eat_progress, frame.eat_stuck);
        let wordmark_color = if frame.eat_stuck {
            palette.red
        } else {
            palette.fg
        };
        let full_w = ui
            .painter()
            .layout_no_wrap(
                "deskbuddy.".to_owned(),
                ui::fonts::sans(700, 16.0),
                wordmark_color,
            )
            .size()
            .x;
        let wordmark = ui.painter().layout_no_wrap(
            wordmark_text.to_owned(),
            ui::fonts::sans(700, 16.0),
            wordmark_color,
        );
        let sub = ui.painter().layout_no_wrap(
            subline.to_owned(),
            ui::fonts::mono(500, 10.0),
            palette.muted,
        );
        let text_h = wordmark.size().y + 2.0 + sub.size().y;
        let text_top = buddy_rect.center().y - text_h / 2.0;
        let text_x = buddy_rect.right() + 8.0;
        let wordmark_x = text_x + (full_w - wordmark.size().x).max(0.0);
        let wordmark_rect =
            egui::Rect::from_min_size(egui::pos2(wordmark_x, text_top), wordmark.size());
        let wordmark_resp = ui.interact(
            wordmark_rect,
            ui.id().with("wordmark"),
            egui::Sense::click(),
        );
        self.wordmark_hovered = wordmark_resp.hovered();
        if wordmark_resp.clicked() {
            self.buddy
                .on_wordmark_click(focus_running, self.reduced_motion, now);
        }
        ui.painter()
            .galley(wordmark_rect.min, wordmark, wordmark_color);
        ui.painter().galley(
            egui::pos2(text_x, text_top + wordmark_rect.height() + 2.0),
            sub,
            palette.muted,
        );
        wordmark_resp.on_hover_text("DeskBuddy");
    }

    fn render_collapse_button(
        &mut self,
        ui: &mut egui::Ui,
        palette: &Palette,
        compact: bool,
        now: Instant,
    ) {
        let icon = if compact {
            ui::Icon::CollapseRight
        } else {
            ui::Icon::CollapseLeft
        };
        let tip = if compact {
            "Expand sidebar"
        } else {
            "Collapse sidebar"
        };
        let size = if compact {
            egui::vec2(ui.available_width(), 26.0)
        } else {
            egui::vec2(24.0, 24.0)
        };
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        if response.hovered() {
            ui.painter().rect_filled(rect, 5.0, palette.elevated);
        }
        if response.has_focus() {
            ui::focus_ring(ui.painter(), rect, 5.0, palette.accent);
        }
        let color = if response.hovered() {
            palette.fg
        } else {
            palette.text_secondary
        };
        ui::icon(ui.painter(), rect.center(), icon, color, 0.85);
        if response.clicked() {
            self.sidebar_collapsed = !self.sidebar_collapsed;
            self.buddy.on_sidebar_toggled(self.reduced_motion, now);
            let val = if self.sidebar_collapsed { "on" } else { "off" };
            if let Err(e) = tasks::set_setting(&self.db, "ui_sidebar_collapsed", val) {
                eprintln!("desk-buddy: failed to save ui_sidebar_collapsed: {e}");
            }
        }
        response.on_hover_text(tip);
    }

    fn pomo_buddy_flags(&self) -> (bool, bool, bool) {
        let focus_running =
            self.pomo.state() == State::Running && self.pomo.phase() == Phase::Focus;
        let break_running =
            self.pomo.state() == State::Running && self.pomo.phase() != Phase::Focus;
        let paused = self.pomo.state() == State::Paused;
        (focus_running, break_running, paused)
    }

    fn tick_and_frame_buddy(
        &mut self,
        ctx: &egui::Context,
        center: egui::Pos2,
        buddy_hovered: bool,
        now: Instant,
    ) -> BuddyFrame {
        let (focus_running, break_running, paused) = self.pomo_buddy_flags();
        let pointer_offset = self.buddy_pointer_offset(ctx, center);
        self.buddy.tick(&BuddyTickContext {
            now,
            local_now: chrono::Local::now().naive_local(),
            focus_running,
            break_running,
            paused,
            desktop_idle: self.idle(),
            pointer_offset,
            hovered: buddy_hovered,
            wordmark_hovered: self.wordmark_hovered,
            reduced_motion: self.reduced_motion,
            open_tasks: self.prev_task_counts.map(|(open, _)| open),
        });
        self.buddy.frame(now, focus_running, break_running, paused)
    }

    fn buddy_pointer_offset(&self, ctx: &egui::Context, center: egui::Pos2) -> Option<egui::Vec2> {
        let pointer = self.shared.pointer_pos.lock().ok().and_then(|g| *g);
        let xwin = self.shared.xwin_pos.lock().ok().and_then(|g| *g);
        if let (Some((mx, my)), Some((wx, wy))) = (pointer, xwin) {
            let ppp = ctx.pixels_per_point().max(0.1);
            let local = egui::pos2((mx - wx as f32) / ppp, (my - wy as f32) / ppp);
            return Some(local - center);
        }
        ctx.input(|i| i.pointer.hover_pos()).map(|p| p - center)
    }

    fn sidebar_nav(&mut self, ui: &mut egui::Ui, palette: &Palette, compact: bool) {
        let width = ui.available_width();
        let open_count = tasks::counts(&self.db, tasks::today())
            .map(|c| c.open)
            .unwrap_or(0);
        let tabs = [Tab::Stats, Tab::Pomodoro, Tab::Tasks, Tab::Theme];
        let mut clicked_tab = None;
        for tab in tabs {
            let response = ui.allocate_response(egui::vec2(width, 34.0), egui::Sense::click());
            let selected = tab == self.tab;
            let badge = if tab == Tab::Tasks && open_count > 0 {
                Some(open_count)
            } else {
                None
            };
            paint_nav_row(
                ui.painter(),
                &response,
                palette,
                tab,
                selected,
                compact,
                badge,
            );
            if response.clicked() {
                clicked_tab = Some(tab);
            }
            if compact {
                response.on_hover_text(tab.label());
            }
        }
        if let Some(tab) = clicked_tab {
            self.tab = tab;
        }
    }

    fn sidebar_footer(&mut self, ui: &mut egui::Ui, palette: &Palette, compact: bool) {
        let width = ui.available_width();
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            let quit = ui.allocate_response(egui::vec2(width, 34.0), egui::Sense::click());
            paint_footer_row(
                ui.painter(),
                &quit,
                palette,
                FooterRow {
                    icon: ui::Icon::Power,
                    label: "Quit",
                    hotkey: None,
                    active: false,
                },
                compact,
            );
            if quit.clicked() {
                self.shared.quit.store(true, Ordering::Relaxed);
            }
            quit.on_hover_text("Quit DeskBuddy");

            ui.add_space(2.0);
            let settings = ui.allocate_response(egui::vec2(width, 34.0), egui::Sense::click());
            paint_footer_row(
                ui.painter(),
                &settings,
                palette,
                FooterRow {
                    icon: ui::Icon::Settings,
                    label: "Settings",
                    hotkey: Some(","),
                    active: self.settings_open,
                },
                compact,
            );
            if settings.clicked() {
                self.toggle_settings();
            }
            settings.on_hover_text("Settings (,)");
        });
    }

    /// Unwinds one open overlay/focus level on `Esc` in strict priority order.
    fn unwind_escape(&mut self, ctx: &egui::Context) -> EscapeLevel {
        if self.tasks_tab.escape_calendar() {
            return EscapeLevel::Calendar;
        }
        if self.tasks_tab.blur_capture(ctx) {
            return EscapeLevel::CaptureBlur;
        }
        if self.settings_open {
            self.settings_open = false;
            self.settings_modal = ui::settings::SettingsModal::new();
            self.data_epoch = self.data_epoch.wrapping_add(1);
            return EscapeLevel::SettingsModal;
        }
        if self.tasks_tab.escape_editor() {
            return EscapeLevel::TaskEditor;
        }
        if self.toasts.dismiss_newest() {
            return EscapeLevel::Toast;
        }
        self.hide(ctx);
        EscapeLevel::HideWindow
    }

    /// Processes `Esc`, Buddy shortcut/cheat keys, and global shortcuts before panels render.
    fn handle_keyboard(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.unwind_escape(ctx);
            return;
        }
        // like a browser: works even while typing
        self.handle_zoom_keys(ctx);
        let wants_kbd = ctx.wants_keyboard_input();
        self.feed_buddy_keys(ctx, wants_kbd);
        if wants_kbd {
            return;
        }
        self.handle_global_shortcuts(ctx);
    }

    fn feed_buddy_keys(&mut self, ctx: &egui::Context, wants_kbd: bool) {
        let buddy_keys: Vec<(egui::Key, egui::Modifiers)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|ev| match ev {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } if (*key == egui::Key::B && modifiers.ctrl && modifiers.alt)
                        || (!wants_kbd
                            && matches!(
                                key,
                                egui::Key::ArrowUp
                                    | egui::Key::ArrowDown
                                    | egui::Key::ArrowLeft
                                    | egui::Key::ArrowRight
                                    | egui::Key::B
                                    | egui::Key::A
                            )) =>
                    {
                        Some((*key, *modifiers))
                    }
                    _ => None,
                })
                .collect()
        });
        let now = Instant::now();
        for (key, modifiers) in buddy_keys {
            self.buddy.on_key_sequence(key, modifiers, now);
        }
    }

    fn handle_global_shortcuts(&mut self, ctx: &egui::Context) {
        let key = |k: egui::Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        if key(egui::Key::Num1) {
            self.tab = Tab::Stats;
        } else if key(egui::Key::Num2) {
            self.tab = Tab::Pomodoro;
        } else if key(egui::Key::Num3) {
            self.tab = Tab::Tasks;
        } else if key(egui::Key::Num4) {
            self.tab = Tab::Theme;
        } else if key(egui::Key::N) {
            self.tab = Tab::Tasks;
            self.tasks_tab.request_capture_focus();
        } else if key(egui::Key::Comma) {
            self.toggle_settings();
        } else if !self.settings_open && !self.tasks_tab.is_editor_open() && key(egui::Key::Space) {
            self.shared.start_pause.store(true, Ordering::Relaxed);
        }
        // the global skip hotkey fires even while typing: it's an X grab, not a key event
        if self.shared.skip_phase.swap(false, Ordering::Relaxed) {
            let events = self.pomo.skip();
            self.handle(events);
        }
    }

    fn toggle_settings(&mut self) {
        self.settings_open = !self.settings_open;
        if self.settings_open {
            self.buddy
                .on_app_event(BuddyAppEvent::SettingsOpened, Instant::now());
        } else {
            self.settings_modal = ui::settings::SettingsModal::new();
            self.data_epoch = self.data_epoch.wrapping_add(1);
        }
    }

    fn handle_toast_action(&mut self, action: ui::toast::ToastAction) {
        match action {
            ui::toast::ToastAction::UndoDone { task_id, was_done } => {
                if let Err(e) = tasks::set_done_on(&self.db, task_id, was_done, tasks::today()) {
                    self.toasts.push(
                        format!("Could not undo task: {e}"),
                        ui::toast::ToastKind::Error,
                        None,
                    );
                } else {
                    self.refresh_task_counts();
                    self.data_epoch = self.data_epoch.wrapping_add(1);
                }
            }
        }
    }

    fn sync_pomo_pause_events(&mut self, now: Instant) {
        let state = self.pomo.state();
        match (self.prev_pomo_state, state) {
            (State::Running, State::Paused) => {
                self.buddy.on_app_event(BuddyAppEvent::TimerPaused, now);
            }
            (State::Paused, State::Running) => {
                self.buddy.on_app_event(BuddyAppEvent::TimerResumed, now);
            }
            _ => {}
        }
        self.prev_pomo_state = state;
    }

    fn sync_task_count_events(&mut self, now: Instant) {
        let Ok(curr) = tasks::counts(&self.db, tasks::today()) else {
            return;
        };
        if let Some(prev) = self.prev_task_counts {
            if prev != (curr.open, curr.done) {
                self.data_epoch = self.data_epoch.wrapping_add(1);
            }
            if let Some(ev) = detect_task_count_event(prev, curr) {
                self.buddy.on_app_event(ev, now);
            }
        }
        self.prev_task_counts = Some((curr.open, curr.done));
    }

    /// One desktop/system sensor cycle for Buddy, at most once per [`MIN_POLL_INTERVAL`]:
    /// `read_sample` spawns subprocesses (`dunstctl`, `gsettings`) and reads `/sys` and
    /// `/proc`, so it must run on the throttle cadence, never per frame. Missing binaries
    /// and unreadable files collapse to no events inside `system_sense` itself.
    fn poll_system_sense(&mut self) {
        let now = Instant::now();
        if !sense_due(self.last_sense, now) {
            return;
        }
        self.last_sense = now;
        let sample = self.sense.read_sample();
        for event in self.sense.poll(sample) {
            self.buddy.apply_system_event(event, now);
        }
    }

    fn refresh_task_counts(&mut self) {
        if let Ok(curr) = tasks::counts(&self.db, tasks::today()) {
            self.prev_task_counts = Some((curr.open, curr.done));
        }
    }

    /// The focus target changed mid-focus, by any path (Tasks tab, Focus tab picker,
    /// the task finished or deleted): the time so far goes to the old target, the rest
    /// to the new one.
    fn follow_focus_target(&mut self) {
        let new = self.cached_active.as_ref().map(|t| t.id);
        let Some(old) = self.focus.as_ref().map(|f| f.0) else {
            return;
        };
        if old == new || self.pomo.state() == State::Idle || self.pomo.phase() != Phase::Focus {
            return;
        }
        self.switch_focus_credit(new);
    }

    /// The time so far goes to the current target, the rest to `id`, whose own plan
    /// applies from the next phase on.
    fn switch_focus_credit(&mut self, id: Option<i64>) {
        let elapsed = (self.pomo.total() - self.pomo.remaining()).as_secs() as u32;
        let Some((task, started, logged)) = self.focus.take() else {
            return;
        };
        let part = elapsed.saturating_sub(logged);
        if pomodoro::loggable(false, part) {
            self.log_session(task, &started, i64::from(part), false);
            self.focus = Some((id, tasks::now(), elapsed));
        } else {
            // under a minute on the old target: not worth a row, the new one gets it
            self.focus = Some((id, started, logged));
        }
        self.apply_focus_plan();
    }

    /// Once a focus minute: what a crash or logout would otherwise lose (`on_exit` doesn't
    /// run on SIGTERM), so the next start can log it.
    fn checkpoint_focus(&mut self) {
        let Some((task, started, logged)) = &self.focus else {
            return;
        };
        if self.pomo.state() == State::Idle || self.pomo.phase() != Phase::Focus {
            return;
        }
        let elapsed = (self.pomo.total() - self.pomo.remaining()).as_secs() as u32;
        if elapsed / 60 == self.checkpoint_min {
            return;
        }
        self.checkpoint_min = elapsed / 60;
        let task = task.map_or(String::new(), |t| t.to_string());
        let value = format!("{task}|{started}|{}|{}", elapsed.saturating_sub(*logged), tasks::now());
        if let Err(e) = tasks::set_setting(&self.db, FOCUS_CHECKPOINT_KEY, &value) {
            self.db_error = Some(format!("focus checkpoint not saved: {e}"));
        }
    }

    fn clear_focus_checkpoint(&mut self) {
        if self.checkpoint_min == 0 {
            return; // nothing was written for this focus
        }
        self.checkpoint_min = 0;
        if let Err(e) = tasks::set_setting(&self.db, FOCUS_CHECKPOINT_KEY, "") {
            self.db_error = Some(format!("focus checkpoint not cleared: {e}"));
        }
    }

    fn handle_tasks_action(&mut self, action: ui::tasks::TasksAction) {
        match action {
            ui::tasks::TasksAction::ToggleFocus(id) => {
                let active_id = self.active_task().map(|t| t.id);
                if active_id == Some(id) && self.pomo.state() == State::Running {
                    self.pomo.pause();
                } else {
                    if let Err(e) = tasks::set_active(&self.db, Some(id)) {
                        self.db_error = Some(format!("cannot set active task: {e}"));
                        return;
                    }
                    self.data_epoch = self.data_epoch.wrapping_add(1);
                    if self.pomo.state() == State::Idle {
                        self.apply_focus_plan();
                        let events = self.pomo.start();
                        self.handle(events);
                    } else if self.pomo.state() == State::Paused && active_id == Some(id) {
                        self.pomo.resume();
                    }
                }
                self.sync_pomo_pause_events(Instant::now());
            }
            ui::tasks::TasksAction::TaskToggledDone {
                task_id,
                was_done,
                title,
            } => {
                self.refresh_task_counts();
                self.data_epoch = self.data_epoch.wrapping_add(1);
                if !was_done {
                    let all_done =
                        tasks::counts(&self.db, tasks::today()).is_ok_and(|c| c.open == 0);
                    self.buddy
                        .on_app_event(BuddyAppEvent::TaskCompleted { all_done }, Instant::now());
                }
                let focusing_it = self.pomo.state() != State::Idle
                    && self.pomo.phase() == Phase::Focus
                    && self.focus.as_ref().is_some_and(|f| f.0 == Some(task_id));
                let (msg, kind) = if was_done {
                    (format!("{title} reopened"), ui::toast::ToastKind::Info)
                } else if focusing_it {
                    // one toast, not two stacked over the timer's buttons
                    (
                        format!("{title} completed — its time is logged; the timer goes on as free focus"),
                        ui::toast::ToastKind::Success,
                    )
                } else {
                    (format!("{title} completed"), ui::toast::ToastKind::Success)
                };
                self.toasts.push(
                    msg,
                    kind,
                    Some((
                        "Undo".into(),
                        ui::toast::ToastAction::UndoDone { task_id, was_done },
                    )),
                );
            }
        }
    }

    fn handle_theme_action(&mut self, ctx: &egui::Context, action: ui::theme::ThemeAction) {
        match action {
            ui::theme::ThemeAction::SelectTheme(id) => {
                self.theme_id = id;
                if let Err(err) = tasks::set_setting(&self.db, "ui_theme", id.key()) {
                    self.toasts.push(
                        format!("Could not save theme: {err}"),
                        ui::toast::ToastKind::Error,
                        None,
                    );
                }
                let colors = engine::current_colors();
                let p = ui::themes::preset(id, colors.as_ref());
                self.palette = Some(p);
                ui::apply_palette(ctx, &p);
                self.buddy
                    .on_app_event(BuddyAppEvent::ThemeChanged, Instant::now());
                self.toasts.push(
                    format!("Theme: {}", id.label()),
                    ui::toast::ToastKind::Info,
                    None,
                );
            }
            ui::theme::ThemeAction::SelectBackdrop(mode) => {
                self.backdrop = mode;
                if let Err(err) = tasks::set_setting(&self.db, "ui_backdrop", mode.key()) {
                    self.toasts.push(
                        format!("Could not save backdrop: {err}"),
                        ui::toast::ToastKind::Error,
                        None,
                    );
                }
                if mode == ui::themes::BackdropMode::WallpaperBlur {
                    self.theme.ensure_blur_loaded(ctx);
                }
            }
            ui::theme::ThemeAction::WallpaperApplied(c) => {
                let p = ui::themes::preset(self.theme_id, Some(&c));
                self.palette = Some(p);
                if self.theme_id == ui::themes::ThemeId::WallpaperAuto {
                    ui::apply_palette(ctx, &p);
                    self.buddy
                        .on_app_event(BuddyAppEvent::ThemeChanged, Instant::now());
                }
                if self.backdrop == ui::themes::BackdropMode::WallpaperBlur {
                    self.theme.ensure_blur_loaded(ctx);
                }
            }
        }
    }
}

fn buddy_body_rect(slot: egui::Rect, frame: &BuddyFrame) -> egui::Rect {
    let base_size = slot.width().min(slot.height()).max(1.0);
    let body_size = egui::vec2(slot.width() * frame.scale.x, slot.height() * frame.scale.y);
    let body_center = slot.center() + frame.offset * base_size;
    egui::Rect::from_center_size(body_center, body_size)
}

fn detect_task_count_event(prev: (i64, i64), curr: tasks::Counts) -> Option<BuddyAppEvent> {
    let (prev_open, prev_done) = prev;
    if curr.done > prev_done {
        Some(BuddyAppEvent::TaskCompleted {
            all_done: curr.open == 0,
        })
    } else if curr.open > prev_open && curr.open + curr.done > prev_open + prev_done {
        Some(BuddyAppEvent::TaskCreated)
    } else if curr.open + curr.done < prev_open + prev_done {
        Some(BuddyAppEvent::TaskDeleted)
    } else {
        None
    }
}

struct FooterRow<'a> {
    icon: ui::Icon,
    label: &'a str,
    hotkey: Option<&'a str>,
    active: bool,
}

fn paint_nav_row(
    painter: &egui::Painter,
    response: &egui::Response,
    palette: &Palette,
    tab: Tab,
    selected: bool,
    compact: bool,
    badge: Option<i64>,
) {
    let r = response.rect;
    if selected {
        painter.rect_filled(r, 5.0, palette.elevated);
        let bar = egui::Rect::from_min_size(
            egui::pos2(r.left(), r.top() + 5.0),
            egui::vec2(3.0, (r.height() - 10.0).max(8.0)),
        );
        painter.rect_filled(bar, 1.5, palette.accent);
    } else if response.hovered() {
        painter.rect_filled(r, 5.0, palette.elevated.gamma_multiply(0.55));
    }
    if response.has_focus() {
        ui::focus_ring(painter, r, 5.0, palette.accent);
    }
    let icon_color = if selected {
        palette.accent
    } else {
        palette.text_secondary
    };
    let text_color = if selected {
        palette.fg
    } else {
        palette.text_secondary
    };
    if compact {
        ui::icon(painter, r.center(), tab.icon(), icon_color, 0.78);
        if badge.is_some() {
            painter.circle_filled(
                egui::pos2(r.right() - 8.0, r.top() + 8.0),
                3.0,
                palette.accent,
            );
        }
        return;
    }
    ui::icon(
        painter,
        egui::pos2(r.left() + 20.0, r.center().y),
        tab.icon(),
        icon_color,
        0.78,
    );
    painter.text(
        egui::pos2(r.left() + 38.0, r.center().y),
        egui::Align2::LEFT_CENTER,
        tab.label(),
        ui::fonts::sans(if selected { 600 } else { 500 }, 13.5),
        text_color,
    );
    if let Some(count) = badge {
        let galley = painter.layout_no_wrap(
            count.to_string(),
            ui::fonts::mono(600, 10.5),
            palette.text_secondary,
        );
        let badge_w = (galley.size().x + 10.0).max(20.0);
        let badge_h = 18.0;
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(r.right() - 8.0 - badge_w, r.center().y - badge_h / 2.0),
            egui::vec2(badge_w, badge_h),
        );
        let badge_fill = if selected {
            palette.bg
        } else {
            palette.elevated
        };
        painter.rect_filled(badge_rect, 4.0, badge_fill);
        painter.rect_stroke(badge_rect, 4.0, egui::Stroke::new(1.0_f32, palette.border));
        painter.galley(
            egui::pos2(
                badge_rect.center().x - galley.size().x / 2.0,
                badge_rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            palette.text_secondary,
        );
    }
}

fn paint_footer_row(
    painter: &egui::Painter,
    response: &egui::Response,
    palette: &Palette,
    row: FooterRow<'_>,
    compact: bool,
) {
    let r = response.rect;
    if row.active {
        painter.rect_filled(r, 5.0, palette.elevated);
    } else if response.hovered() {
        painter.rect_filled(r, 5.0, palette.elevated.gamma_multiply(0.55));
    }
    if response.has_focus() {
        ui::focus_ring(painter, r, 5.0, palette.accent);
    }
    let ink = if row.active || response.hovered() {
        palette.fg
    } else {
        palette.text_secondary
    };
    if compact {
        ui::icon(painter, r.center(), row.icon, ink, 0.78);
        return;
    }
    ui::icon(
        painter,
        egui::pos2(r.left() + 20.0, r.center().y),
        row.icon,
        ink,
        0.78,
    );
    painter.text(
        egui::pos2(r.left() + 38.0, r.center().y),
        egui::Align2::LEFT_CENTER,
        row.label,
        ui::fonts::sans(500, 13.0),
        ink,
    );
    if let Some(hotkey) = row.hotkey {
        painter.text(
            egui::pos2(r.right() - 10.0, r.center().y),
            egui::Align2::RIGHT_CENTER,
            hotkey,
            ui::fonts::mono(500, 10.5),
            palette.muted,
        );
    }
}

fn render_db_error_banner(ctx: &egui::Context, palette: &Palette, err: &str) {
    let fill = palette.surface.lerp_to_gamma(palette.red, 0.18);
    let frame = egui::Frame::none()
        .fill(fill)
        .inner_margin(egui::Margin::symmetric(14.0, 8.0));
    let resp = egui::TopBottomPanel::top("db-error-banner")
        .resizable(false)
        .show_separator_line(false)
        .frame(frame)
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new("Database error:")
                        .font(ui::fonts::sans(700, 12.5))
                        .color(palette.red),
                );
                ui.label(
                    egui::RichText::new(err)
                        .font(ui::fonts::sans(500, 12.5))
                        .color(palette.fg),
                );
            });
        });
    let r = resp.response.rect;
    ctx.layer_painter(resp.response.layer_id).line_segment(
        [
            egui::pos2(r.left(), r.bottom() - 0.5),
            egui::pos2(r.right(), r.bottom() - 0.5),
        ],
        egui::Stroke::new(1.0_f32, palette.red),
    );
}

/// Settings key of the in-progress focus: `task|started|seconds|written_at`.
const FOCUS_CHECKPOINT_KEY: &str = "focus_checkpoint";

/// The database, or an in-memory one with the banner text saying why; an unfinished
/// focus from the last run is logged on the way.
fn open_db() -> Result<(rusqlite::Connection, Option<String>), String> {
    let (db, db_error) = match tasks::open(&tasks::db_path()) {
        Ok(db) => (db, None),
        Err(e) => {
            let db = tasks::open_in_memory()
                .map_err(|fallback| format!("{e}; and no in-memory fallback: {fallback}"))?;
            (db, Some(format!("database unavailable: {e}")))
        }
    };
    let db_error = match recover_focus_checkpoint(&db) {
        Ok(()) => db_error,
        Err(e) => db_error.or(Some(format!("unfinished focus not recovered: {e}"))),
    };
    Ok((db, db_error))
}

/// A focus the last run never got to log (killed, logged out, crashed) is logged now as
/// stopped early, up to its last checkpoint, and the checkpoint cleared.
fn recover_focus_checkpoint(db: &rusqlite::Connection) -> rusqlite::Result<()> {
    let Some(value) = tasks::get_setting(db, FOCUS_CHECKPOINT_KEY).filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    let parts: Vec<&str> = value.split('|').collect();
    if let [task, started, secs, written] = parts[..] {
        let secs: u32 = secs.parse().unwrap_or(0);
        if pomodoro::loggable(false, secs) {
            tasks::add_session(db, task.parse().ok(), started, written, i64::from(secs), false)?;
        }
    }
    tasks::set_setting(db, FOCUS_CHECKPOINT_KEY, "")
}

const CHIME: &str = "/usr/share/sounds/freedesktop/stereo/complete.oga";

/// Fire-and-forget with null stdio — a pipe could be held open forever — but reaped:
/// DeskBuddy lives for days, and an unreaped child lingers as a zombie. False if it
/// could not start.
/// No input for this long pauses a running focus.
const AWAY: Duration = Duration::from_secs(300);
/// Frame interval for Buddy's idle breathing: ~0.15 px steps on a 44 px Buddy, smooth to
/// the eye at a quarter of the cost of 30 fps.
const BREATHE_FRAME: Duration = Duration::from_millis(125);

/// Input within the last minute means the user is back at a focus we paused for them.
const BACK: Duration = Duration::from_secs(60);

/// The automatic action idleness calls for.
#[derive(Debug, PartialEq, Eq)]
enum Away {
    /// Pause the focus and give the away minutes back.
    Pause,
    /// The user is back at a focus paused this way: greet them once.
    Greet,
}

/// What idleness means for a focus, as (next `away_paused` flag, action). Away for
/// `AWAY` during a running focus: pause it. Back (input within `BACK`) at a focus
/// paused this way: greet once. Still away, or no idle reading (no X): keep waiting
/// quietly. The caller clears the flag itself when the focus resumed, was skipped or
/// was reset.
fn away_action(
    paused_by_away: bool,
    running_focus: bool,
    idle: Option<Duration>,
) -> (bool, Option<Away>) {
    if running_focus {
        return match idle {
            Some(idle) if idle >= AWAY => (true, Some(Away::Pause)),
            _ => (false, None),
        };
    }
    if paused_by_away {
        return match idle {
            Some(idle) if idle < BACK => (false, Some(Away::Greet)),
            _ => (true, None),
        };
    }
    (false, None)
}

/// Do Not Disturb, as far as DeskBuddy is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dnd {
    Off,
    /// We paused dunst: undo it when the focus stops.
    Ours,
    /// Not pausing this focus (setting off, no dunst, or already paused by someone else).
    Skip,
}

/// dunst's pause level while focusing: holds normal notifications (they get through from
/// 30, this setup's `override_pause_level`) and lets critical ones (60) — reminders — through.
const DND_LEVEL: u32 = 50;

/// The next DND state and, when dunst's level should change, the level to set.
/// `level` reads dunst's current one; it's only asked when a focus starts.
fn dnd(
    state: Dnd,
    focusing: bool,
    enabled: bool,
    level: impl FnOnce() -> Option<u32>,
) -> (Dnd, Option<u32>) {
    match (state, focusing) {
        (Dnd::Off, true) if !enabled => (Dnd::Skip, None),
        (Dnd::Off, true) => match level() {
            Some(0) => (Dnd::Ours, Some(DND_LEVEL)),
            _ => (Dnd::Skip, None),
        },
        (Dnd::Ours, false) => (Dnd::Off, Some(0)),
        (Dnd::Skip, false) => (Dnd::Off, None),
        (state, _) => (state, None),
    }
}

fn dunst_level() -> Option<u32> {
    let out = Command::new("dunstctl")
        .arg("get-pause-level")
        .stderr(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn set_dunst_level(level: u32) {
    if !spawn_reaped("dunstctl", &["set-pause-level", &level.to_string()]) {
        eprintln!("desk-buddy: dunstctl not found, Do Not Disturb skipped");
    }
}

/// Ten minutes on, rounded up to a whole minute (reminder times are HH:MM).
fn snooze_at(now: chrono::NaiveDateTime) -> chrono::NaiveDateTime {
    use chrono::Timelike;
    let at = now + chrono::Duration::minutes(10);
    let whole = at
        .with_second(0)
        .and_then(|t| t.with_nanosecond(0))
        .unwrap_or(at);
    if whole < at {
        whole + chrono::Duration::minutes(1)
    } else {
        whole
    }
}

fn spawn_reaped(program: &str, args: &[&str]) -> bool {
    match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                drop(child.wait());
            });
            true
        }
        Err(_) => false,
    }
}

/// Until the next frame of a running timer. A ring on screen redraws at ~30 fps — at one
/// frame a second it moved in visible jumps. Otherwise wake when the shown second changes:
/// the clock shows whole seconds left, so that is when `remaining` drops past one.
fn frame_delay(ring_on_screen: bool, remaining: Duration) -> Duration {
    if ring_on_screen {
        return Duration::from_millis(33);
    }
    match remaining.subsec_millis() {
        0 => Duration::from_secs(1),
        // a few ms late, so the tick lands past the boundary rather than just before it
        ms => Duration::from_millis(u64::from(ms) + 5),
    }
}

/// The window size the layouts are designed around (the default floating window).
const DESIGN_SIZE: (f32, f32) = (960.0, 600.0);
/// The smallest size the layouts are tested at (the window's minimum).
const MIN_LAYOUT: (f32, f32) = (640.0, 440.0);

/// The zoom for a `w`x`h` window (in native points) and the user's interface size:
/// a window bigger than the design scales the design up instead of stretching it, and
/// no zoom shrinks the layout below the size it is tested at.
fn fit_zoom(w: f32, h: f32, user: f32) -> f32 {
    let fit = (w / DESIGN_SIZE.0).min(h / DESIGN_SIZE.1).clamp(1.0, 2.0);
    let max = (w / MIN_LAYOUT.0).min(h / MIN_LAYOUT.1).max(0.5);
    let zoom = (fit * user).clamp(0.5, max);
    // 5 % steps: resizing doesn't re-layout all text on every pixel
    (zoom * 20.0).floor() / 20.0
}

/// Whether a sensor poll is due: at most one per [`MIN_POLL_INTERVAL`].
fn sense_due(last: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last) >= MIN_POLL_INTERVAL
}

/// How long the UI may sleep until the next sensor-poll boundary (zero when overdue).
fn sense_wait(last: Instant, now: Instant) -> Duration {
    MIN_POLL_INTERVAL.saturating_sub(now.saturating_duration_since(last))
}

const MENU_WIDTH: f32 = 180.0;

/// The tray menu's top-left in points: just below the click, its right edge at the click
/// (tray icons sit at a bar's right end), never off the left edge.
/// shortcut: assumes a bar at the top of the screen; a bottom bar would push the menu off
/// screen — flip it above the click if that setup ever matters.
fn menu_pos((x, y): (i16, i16), pixels_per_point: f32) -> egui::Pos2 {
    let (x, y) = (
        f32::from(x) / pixels_per_point,
        f32::from(y) / pixels_per_point,
    );
    egui::pos2((x - MENU_WIDTH).max(0.0), y + 12.0)
}

/// After a completed focus, ask whether the task is done: once its planned rounds
/// have run, or after every round when the task has no plan of its own.
fn wrap_up_due(planned: bool, round: u32, rounds: u32) -> bool {
    !planned || round >= rounds
}

/// The tray menu's items, worded for what clicking them will do now.
fn menu_labels(visible: bool, state: State) -> [&'static str; 3] {
    let window = if visible {
        "Hide window"
    } else {
        "Show window"
    };
    let timer = match state {
        State::Idle => "Start timer",
        State::Running => "Pause timer",
        State::Paused => "Resume timer",
    };
    [window, timer, "Quit DeskBuddy"]
}

/// The recap is due once its time has come today, if it wasn't sent today — and only if
/// DeskBuddy was running by then: started later, that day's recap is skipped.
fn recap_due(
    now: chrono::NaiveDateTime,
    at: chrono::NaiveTime,
    last: Option<chrono::NaiveDate>,
    started: chrono::NaiveDateTime,
) -> bool {
    let today = now.date();
    last != Some(today) && now.time() >= at && (started.date() < today || started.time() <= at)
}

/// A reminder due more than a minute before the app started fired while it wasn't running.
fn reminder_head(
    at: Option<chrono::NaiveDateTime>,
    started: chrono::NaiveDateTime,
) -> &'static str {
    match at {
        Some(at) if at < started - chrono::Duration::minutes(1) => "Missed reminder",
        _ => "Reminder",
    }
}

/// Chime for events from `tick` only: there a phase ran out on its own. Skip, Reset and
/// Quit end phases through other calls, and the user who pressed them needs no sound.
fn chime_due(ticked: &[Event]) -> bool {
    ticked
        .iter()
        .any(|e| matches!(e, Event::FocusEnded { .. } | Event::BreakEnded(_)))
}

/// (title, body) for the notification that a focus phase ended into the break `next`.
fn focus_ended_text(
    skipped: bool,
    next: Phase,
    break_minutes: u64,
    rounds: u32,
) -> (String, String) {
    let title = if skipped {
        "Focus skipped"
    } else {
        "Focus complete"
    }
    .to_string();
    let body = match next {
        Phase::LongBreak => format!("{rounds} rounds done · long break · {break_minutes} min"),
        _ => format!("short break · {break_minutes} min"),
    };
    (title, body)
}

fn break_over_text(round: u32, rounds: u32) -> String {
    format!("round {round} of {rounds} · press Start")
}

impl App {
    fn sync_shared_and_window(&mut self, ctx: &egui::Context) {
        if let Ok(mut guard) = self.shared.ctx.lock() {
            if guard.is_none() {
                *guard = Some(ctx.clone());
            }
        }
        // global-hotkey bindings: re-parse the settings and publish when they
        // change, so the heartbeat re-grabs with the current keys
        let binds: Vec<hotkeys::Hotkey> = [
            ("hotkey_pause", hotkeys::HotkeyAction::PauseResume, "Ctrl+Alt+Space"),
            ("hotkey_skip", hotkeys::HotkeyAction::SkipPhase, "Ctrl+Alt+N"),
            ("hotkey_window", hotkeys::HotkeyAction::ToggleWindow, "Ctrl+Alt+W"),
        ]
        .iter()
        .copied()
        .filter_map(|(key, action, default)| {
            let text = tasks::get_setting(&self.db, key).unwrap_or_else(|| default.to_string());
            hotkeys::parse_binding(&text).map(|(mods, code)| hotkeys::Hotkey { mods, code, action })
        })
        .collect();
        if let Ok(mut guard) = self.shared.hotkeys.lock() {
            if *guard != binds {
                *guard = binds;
            }
        }
        self.visible = self.shared.mapped.load(Ordering::Relaxed);
        // eframe shows every window after its first frame, `with_visible(false)` or not:
        // hide it on the second, so it only flashes for one frame
        if self.start_hidden {
            if ctx.cumulative_pass_nr() == 0 {
                ctx.request_repaint();
            } else {
                self.start_hidden = false;
                self.hide(ctx);
            }
        }
        self.tray_menu(ctx);
        if self.shared.quit.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let show = self.shared.show.swap(false, Ordering::Relaxed);
        if self.shared.toggle.swap(false, Ordering::Relaxed) || show {
            self.visible = show || !self.visible;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(self.visible));
            self.shared.summon.store(self.visible, Ordering::Relaxed);
        }
        if !self.shared.quit.load(Ordering::Relaxed)
            && ctx.input(|i| i.viewport().close_requested())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide(ctx);
        }
    }

    /// Per-task focus plan: when starting from Idle, the active task's rounds and
    /// break override the global settings; without overrides the globals apply.
    /// Called right before `start`, and again once a focus starts by any other path.
    fn apply_focus_plan(&mut self) {
        let global = tasks::load_pomo_settings(&self.db);
        let (rounds, break_secs) = self
            .active_task()
            .map_or((None, None), |t| (t.rounds, t.break_secs));
        self.pomo
            .set_settings(pomodoro::effective_settings(global, rounds, break_secs));
    }

    fn advance_clock(&mut self, ctx: &egui::Context) -> Vec<Event> {
        let now = Instant::now();
        let mut events = self.pomo.tick(now - self.last_tick);
        self.last_tick = now;
        if chime_due(&events) {
            self.chime();
        }
        self.reminders(ctx);
        if self.shared.start_pause.swap(false, Ordering::Relaxed) {
            events.extend(match self.pomo.state() {
                State::Idle => {
                    self.apply_focus_plan();
                    self.pomo.start()
                }
                State::Running => {
                    self.pomo.pause();
                    Vec::new()
                }
                State::Paused => {
                    self.pomo.resume();
                    Vec::new()
                }
            });
        }
        events
    }

    fn render_shell(&mut self, ctx: &egui::Context, events: &mut Vec<Event>) -> f32 {
        let anim_time = if self.reduced_motion { 0.0 } else { 1.0 / 12.0 };
        ctx.all_styles_mut(|s| s.animation_time = anim_time);

        if self.backdrop == ui::themes::BackdropMode::WallpaperBlur {
            self.theme.ensure_blur_loaded(ctx);
        }
        let palette = self.current_palette();
        ui::backdrop::paint_mode(ctx, &palette, self.backdrop, self.theme.blur_texture());
        if let Some(err) = self.db_error.as_deref() {
            render_db_error_banner(ctx, &palette, err);
        }

        let compact = self.sidebar_collapsed || ctx.screen_rect().width() < 760.0;
        let sidebar_width = if compact { 62.0 } else { 208.0 };
        let side = egui::Frame::none()
            .fill(palette.sidebar)
            .inner_margin(egui::Margin::symmetric(10.0, 12.0));
        let side_resp = egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(sidebar_width)
            .show_separator_line(false)
            .frame(side)
            .show(ctx, |ui| self.sidebar(ui, &palette, compact));
        let sr = side_resp.response.rect;
        ctx.layer_painter(side_resp.response.layer_id).line_segment(
            [
                egui::pos2(sr.right() - 0.5, sr.top()),
                egui::pos2(sr.right() - 0.5, sr.bottom()),
            ],
            egui::Stroke::new(1.0_f32, palette.border),
        );

        let central = egui::Frame::none().inner_margin(16.0);
        egui::CentralPanel::default()
            .frame(central)
            .show(ctx, |ui| self.render_central_panel(ctx, ui, events));

        if self.settings_open
            && !self.settings_modal.show(
                ctx,
                &self.db,
                &mut self.pomo,
                &palette,
                &mut self.reduced_motion,
            )
        {
            self.settings_open = false;
            self.settings_modal = ui::settings::SettingsModal::new();
            self.data_epoch = self.data_epoch.wrapping_add(1);
        }
        if let Some(action) = self.toasts.show(ctx, &palette) {
            self.handle_toast_action(action);
        }
        if self.buddy.debug_open() {
            let anchor = egui::pos2(sr.right() + 12.0, sr.top() + 12.0);
            ui::buddy::render_debug_panel(ctx, anchor, &palette, &self.buddy, Instant::now());
        }
        sr.width()
    }

    fn render_central_panel(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        events: &mut Vec<Event>,
    ) {
        match self.tab {
            Tab::Stats => self.render_overview_tab(ui),
            Tab::Theme => {
                let palette = self.current_palette();
                if let Some(action) = self.theme.show(
                    ui,
                    &self.db,
                    &palette,
                    self.theme_id,
                    self.backdrop,
                    self.reduced_motion,
                ) {
                    self.handle_theme_action(ctx, action);
                }
            }
            Tab::Pomodoro => {
                let today = tasks::today();
                let stats = match self.stats {
                    Some((day, stats)) if day == today => stats,
                    _ => {
                        let stats = tasks::stats(&self.db, today).unwrap_or_default();
                        self.stats = Some((today, stats));
                        stats
                    }
                };
                let palette = self.current_palette();
                let pick = self.wrap_up.as_ref().and_then(|(id, title)| {
                    let pick = ui::pomodoro::render_wrap_up(ui, &palette, title);
                    ui.add_space(8.0);
                    pick.map(|p| (*id, p))
                });
                self.pomodoro_tab
                    .show(ui, &mut self.pomo, &self.db, &palette, stats, events);
                if let Some((id, pick)) = pick {
                    self.answer_wrap_up(id, pick);
                }
            }
            Tab::Tasks => {
                let palette = self.current_palette();
                let active_focus = (
                    self.cached_active.as_ref().map(|t| t.id),
                    self.pomo.state() == State::Running,
                );
                if let Some(action) = self.tasks_tab.show(
                    ctx,
                    ui,
                    &self.db,
                    tasks::today(),
                    &palette,
                    Some(active_focus),
                ) {
                    self.handle_tasks_action(action);
                }
            }
        }
    }

    fn render_overview_tab(&mut self, ui: &mut egui::Ui) {
        let palette = self.current_palette();
        let active_title = self.cached_active.as_ref().map(|t| t.title.clone());
        let now = chrono::Local::now().naive_local();
        let overview_ctx = ui::stats::OverviewContext {
            db: &self.db,
            today: now.date(),
            now,
            pomo_state: self.pomo.state(),
            pomo_phase: self.pomo.phase(),
            pomo_remaining: self.pomo.remaining(),
            pomo_total: self.pomo.total(),
            pomo_round: self.pomo.round(),
            pomo_rounds: self.pomo.rounds(),
            pomo_extendable: ui::pomodoro::can_extend(&self.pomo),
            active_task_title: active_title.as_deref(),
            active_phase_started_at: self.active_phase_started_at,
            buddy_mood_line: None,
            data_epoch: self.data_epoch,
            palette: &palette,
        };
        if let Some(action) = self.stats_tab.show(ui, &overview_ctx) {
            match action {
                ui::stats::OverviewAction::OpenFocus => self.tab = Tab::Pomodoro,
                ui::stats::OverviewAction::OpenTasks => self.tab = Tab::Tasks,
                ui::stats::OverviewAction::ExtendRound => {
                    let task = self.active_task();
                    ui::pomodoro::extend(&mut self.pomo, &self.db, task.as_ref());
                }
            }
        }
    }

    fn schedule_repaint(&self, ctx: &egui::Context) {
        let now = Instant::now();
        let running = self.pomo.state() == State::Running;
        let mut delay = if self.visible && self.buddy.needs_animation_frame(now) {
            Duration::from_millis(33)
        } else if running {
            // the ring is only drawn on the Focus tab; elsewhere whole seconds suffice
            let ring_on_screen = self.visible && self.tab == Tab::Pomodoro;
            frame_delay(ring_on_screen, self.pomo.remaining())
        } else if self.away_paused {
            Duration::from_secs(1)
        } else {
            self.buddy.next_wakeup(now).min(Duration::from_secs(60))
        };
        // While visible: Buddy's blinks and idle breathing, and the sense feed, need wakes
        // of their own. The heartbeat thread only wakes frames for pointer/window moves.
        // While hidden, frames only run on the wakes already booked.
        if self.visible {
            delay = delay.min(self.buddy.next_wakeup(now));
            let focusing = running && self.pomo.phase() == Phase::Focus;
            if !focusing && self.buddy.breathing() {
                delay = delay.min(BREATHE_FRAME);
            }
            delay = delay.min(sense_wait(self.last_sense, now));
        }
        ctx.request_repaint_after(delay);
    }
}

fn log_debug_frame(visible: bool) {
    static FRAMES: AtomicU64 = AtomicU64::new(0);
    if std::env::var_os("DBG_FRAMES").is_some() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            % 100_000;
        if FRAMES.fetch_add(1, Ordering::Relaxed).is_multiple_of(30) {
            eprintln!(
                "frame {} t={} visible={}",
                FRAMES.load(Ordering::Relaxed),
                t,
                visible
            );
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        log_debug_frame(self.visible);
        self.sync_shared_and_window(ctx);
        self.handle_keyboard(ctx);
        self.poll_system_sense();
        let mut events = self.advance_clock(ctx);
        self.sync_pomo_pause_events(Instant::now());
        self.refresh_db_cache();
        self.apply_zoom(ctx);
        self.render_shell(ctx, &mut events);
        self.record_secrets();
        self.handle(events);
        self.checkpoint_focus();
        self.reminder_actions();
        self.wrap_up_actions();
        self.away_check();
        self.sync_pomo_pause_events(Instant::now());
        self.refresh_db_cache();
        self.do_not_disturb();
        if self.pomo.state() == State::Idle {
            self.active_phase_started_at = None;
        }
        self.schedule_repaint(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // a focus phase cut short by quitting is logged like any other abandoned one
        let events = self.pomo.reset();
        self.handle(events);
        self.do_not_disturb();
        self.close_wrap_up_notice();
        self.buddy
            .on_app_event(BuddyAppEvent::AppClosing, Instant::now());
    }
}

/// Resizable dialog viewport (640x440 minimum, 960x600 initial) so tiling WMs float it.
fn viewport(show: bool) -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_inner_size([960.0, 600.0])
        .with_min_inner_size([640.0, 440.0])
        .with_resizable(true)
        .with_window_type(egui::X11WindowType::Dialog)
        .with_title("DeskBuddy")
        .with_visible(show)
}

fn is_deskbuddy_window(conn: &x11rb::rust_connection::RustConnection, w: u32) -> bool {
    use x11rb::protocol::xproto::{self, ConnectionExt};
    let title = |prop: xproto::Atom, kind: xproto::Atom| -> Option<Vec<u8>> {
        let cookie = conn.get_property(false, w, prop, kind, 0, 64).ok()?;
        cookie.reply().ok().map(|p| p.value)
    };
    let atom = |name: &[u8]| -> Option<u32> {
        let cookie = conn.intern_atom(false, name).ok()?;
        cookie.reply().ok().map(|a| a.atom)
    };
    let (Some(utf8), Some(net_wm_name)) = (atom(b"UTF8_STRING"), atom(b"_NET_WM_NAME")) else {
        return false;
    };
    title(net_wm_name, utf8)
        .or_else(|| {
            title(
                xproto::AtomEnum::WM_NAME.into(),
                xproto::AtomEnum::STRING.into(),
            )
        })
        .as_deref()
        == Some(b"DeskBuddy".as_slice())
}

/// Move `w` to the current workspace and focus it, via the EWMH requests a pager sends.
/// shortcut: needs an EWMH window manager (xmonad with `ewmh`); without one this is a no-op.
fn summon_here(
    conn: &x11rb::rust_connection::RustConnection,
    root: u32,
    w: u32,
) -> Result<(), String> {
    use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt, EventMask};
    let atom = |name: &[u8]| -> Result<u32, String> {
        conn.intern_atom(false, name)
            .map_err(|e| e.to_string())?
            .reply()
            .map(|r| r.atom)
            .map_err(|e| e.to_string())
    };
    let desktop = conn
        .get_property(
            false,
            root,
            atom(b"_NET_CURRENT_DESKTOP")?,
            AtomEnum::CARDINAL,
            0,
            1,
        )
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?
        .value32()
        .and_then(|mut v| v.next())
        .ok_or("no _NET_CURRENT_DESKTOP")?;
    let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    // source indication 2 (pager): the user asked for it, so focus-stealing rules don't apply
    for (kind, data) in [
        (b"_NET_WM_DESKTOP".as_slice(), [desktop, 2, 0, 0, 0]),
        (
            b"_NET_ACTIVE_WINDOW".as_slice(),
            [2, x11rb::CURRENT_TIME, 0, 0, 0],
        ),
    ] {
        let msg = ClientMessageEvent::new(32, w, atom(kind)?, data);
        conn.send_event(false, root, mask, msg)
            .map_err(|e| e.to_string())?;
    }
    x11rb::connection::Connection::flush(conn).map_err(|e| e.to_string())
}

/// Where a running DeskBuddy listens for later launches, one per X display.
fn launch_socket() -> std::path::PathBuf {
    let display = std::env::var("DISPLAY").unwrap_or_default().replace('/', "_");
    std::env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from)
        .join(format!("desk-buddy{display}.sock"))
}

/// Each connection to `path` is a later launch: show the window, as a tray click would.
fn listen_for_launches(path: &std::path::Path, shared: Arc<Shared>) {
    // nothing answered on it (checked in main): a crashed run left it behind
    if let Err(e) = std::fs::remove_file(path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            eprintln!("desk-buddy: stale {} not removed: {e}", path.display());
        }
    }
    let listener = match std::os::unix::net::UnixListener::bind(path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("desk-buddy: {} not bound, relaunching won't show this one: {e}", path.display());
            return;
        }
    };
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stream.is_ok() {
                shared.show.store(true, Ordering::Relaxed);
                shared.repaint();
            }
        }
    });
}

/// (mapped, window position, pointer position), as the heartbeat thread last saw them.
type HeartbeatSeen = (bool, Option<(i16, i16)>, Option<(i16, i16)>);

fn spawn_heartbeat(heartbeat: Arc<Shared>) {
    std::thread::spawn(move || {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{self, ConnectionExt};
        let Ok((conn, screen)) = x11rb::connect(None) else {
            return;
        };
        let root = x11rb::connection::Connection::setup(&conn).roots[screen].root;
        let mut xwin: Option<xproto::Window> = None;
        let mut checked = Instant::now() - Duration::from_secs(10);
        // what the UI last saw: a repaint is only worth waking for when one of these moves
        let mut last: Option<HeartbeatSeen> = None;
        // the bindings currently grabbed on the X server, so a change ungrabs the old ones
        let mut grabbed: Vec<hotkeys::Hotkey> = Vec::new();
        loop {
            std::thread::sleep(Duration::from_millis(33));
            let do_check = match xwin {
                Some(_) => checked.elapsed() >= Duration::from_millis(250),
                None => checked.elapsed() >= Duration::from_secs(2),
            };
            if do_check {
                checked = Instant::now();
                if xwin.is_none() {
                    if let Some(tree) = conn.query_tree(root).ok().and_then(|c| c.reply().ok()) {
                        xwin = tree
                            .children
                            .into_iter()
                            .find(|w| is_deskbuddy_window(&conn, *w));
                    }
                }
            }
            let Some(w) = xwin else { continue };
            if heartbeat.summon.swap(false, Ordering::Relaxed) {
                if let Err(e) = summon_here(&conn, root, w) {
                    eprintln!("desk-buddy: bring window to this workspace failed: {e}");
                }
            }
            // global hotkeys: re-grab when the bindings change and poll for their
            // presses — before the mapped check, so show/hide works while hidden
            let binds = heartbeat.hotkeys.lock().ok().map(|h| h.clone()).unwrap_or_default();
            if binds != grabbed {
                for h in &grabbed {
                    for extra in [0_u16, 2, 16, 18] {
                        // CapsLock (2) and NumLock (16) variants, xmonad-style
                        let _ = conn.ungrab_key(h.code, root, xproto::ModMask::from(h.mods | extra));
                    }
                }
                for h in &binds {
                    for extra in [0_u16, 2, 16, 18] {
                        let _ = conn.grab_key(
                            false,
                            root,
                            xproto::ModMask::from(h.mods | extra),
                            h.code,
                            xproto::GrabMode::ASYNC,
                            xproto::GrabMode::ASYNC,
                        );
                    }
                }
                grabbed = binds;
            }
            while let Some(event) = conn.poll_for_event().ok().flatten() {
                if let x11rb::protocol::Event::KeyPress(press) = event {
                    for h in &grabbed {
                        // the lock bits ride along in the state; the grabs covered them
                        // as extra variants, so strip them back out before matching
                        if press.detail == h.code && u16::from(press.state) & 0xFF & !(2 | 16) == h.mods {
                            match h.action {
                                hotkeys::HotkeyAction::PauseResume => {
                                    heartbeat.start_pause.store(true, Ordering::Relaxed);
                                }
                                hotkeys::HotkeyAction::SkipPhase => {
                                    heartbeat.skip_phase.store(true, Ordering::Relaxed);
                                }
                                hotkeys::HotkeyAction::ToggleWindow => {
                                    heartbeat.toggle.store(true, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                }
            }
            let mapped = conn
                .get_window_attributes(w)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|a| a.map_state == xproto::MapState::VIEWABLE);
            heartbeat.mapped.store(mapped, Ordering::Relaxed);
            if !mapped {
                // one wake on the transition so the UI notices it was hidden
                if last.is_some_and(|(m, ..)| m) {
                    heartbeat.repaint();
                }
                last = Some((false, None, None));
                continue;
            }
            let win = conn
                .translate_coordinates(w, root, 0, 0)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|pos| (pos.dst_x, pos.dst_y));
            if let Some((x, y)) = win {
                if let Ok(mut g) = heartbeat.xwin_pos.lock() {
                    *g = Some((i32::from(x), i32::from(y)));
                }
            }
            let ptr = conn
                .query_pointer(root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|p| (p.root_x, p.root_y));
            if let Some((x, y)) = ptr {
                if let Ok(mut g) = heartbeat.pointer_pos.lock() {
                    *g = Some((f32::from(x), f32::from(y)));
                }
            }
            let now_seen = Some((true, win, ptr));
            if now_seen != last {
                last = now_seen;
                heartbeat.repaint();
            }
        }
    });
}

fn main() -> Result<(), String> {
    let show = std::env::args().any(|a| a == "--show");
    let socket = launch_socket();
    // one DeskBuddy per display: two would both fire reminders, log sessions and dock icons
    if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
        eprintln!("desk-buddy: already running, asked it to show itself");
        return Ok(());
    }
    let shared = Arc::new(Shared {
        toggle: AtomicBool::new(false),
        summon: AtomicBool::new(false),
        show: AtomicBool::new(false),
        start_pause: AtomicBool::new(false),
        quit: AtomicBool::new(false),
        menu_at: Mutex::new(None),
        reminder_actions: Mutex::new(Vec::new()),
        wrap_up_actions: Mutex::new(Vec::new()),
        wrap_up_notice: Mutex::new(None),
        phase: AtomicU8::new(tray::IDLE),
        ctx: Mutex::new(None),
        mapped: AtomicBool::new(false),
        xwin_pos: Mutex::new(None),
        pointer_pos: Mutex::new(None),
        hotkeys: Mutex::new(Vec::new()),
        skip_phase: AtomicBool::new(false),
    });
    spawn_heartbeat(Arc::clone(&shared));
    listen_for_launches(&socket, Arc::clone(&shared));
    tray::start(shared.clone());
    let native = eframe::NativeOptions {
        viewport: viewport(show),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "desk-buddy",
        native,
        Box::new(move |cc| {
            let app = App::new(shared.clone(), show)
                .map_err(Box::<dyn std::error::Error + Send + Sync>::from)?;
            ui::apply_style(&cc.egui_ctx);
            // the app owns zoom (fit to window x interface size); egui's own keys would
            // be undone on the next frame
            cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
            if let Some(p) = app.palette {
                ui::apply_palette(&cc.egui_ctx, &p);
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pomodoro::Settings;

    #[test]
    fn wrap_up_asks_after_the_last_planned_round_or_every_unplanned_one() {
        assert!(wrap_up_due(false, 1, 4));
        assert!(!wrap_up_due(true, 3, 4));
        assert!(wrap_up_due(true, 4, 4));
        assert!(wrap_up_due(true, 1, 1));
    }

    #[test]
    fn a_finished_focus_announces_the_break_that_follows() {
        assert_eq!(
            focus_ended_text(false, Phase::ShortBreak, 5, 4),
            (
                "Focus complete".to_string(),
                "short break · 5 min".to_string()
            )
        );
        assert_eq!(
            focus_ended_text(true, Phase::LongBreak, 15, 4),
            (
                "Focus skipped".to_string(),
                "4 rounds done · long break · 15 min".to_string()
            )
        );
    }

    #[test]
    fn a_finished_break_says_which_round_is_next() {
        assert_eq!(break_over_text(3, 4), "round 3 of 4 · press Start");
    }

    #[test]
    fn the_tray_menu_opens_under_the_click_right_aligned() {
        // 1.5× scale: a click at x 3000 px is 2000 points; the 180-point menu ends there
        assert_eq!(menu_pos((3000, 30), 1.5), egui::pos2(1820.0, 32.0));
        // near the left edge it can't go negative
        assert_eq!(menu_pos((90, 30), 1.5), egui::pos2(0.0, 32.0));
    }

    #[test]
    fn the_tray_menu_names_what_each_item_will_do() {
        assert_eq!(
            menu_labels(true, State::Idle),
            ["Hide window", "Start timer", "Quit DeskBuddy"]
        );
        assert_eq!(
            menu_labels(false, State::Running),
            ["Show window", "Pause timer", "Quit DeskBuddy"]
        );
        assert_eq!(menu_labels(false, State::Paused)[1], "Resume timer");
    }

    #[test]
    fn away_pauses_a_focus_and_greets_the_return() {
        let away = Duration::from_secs(400);
        // idle past AWAY during a focus: pause
        assert_eq!(
            away_action(false, true, Some(away)),
            (true, Some(Away::Pause))
        );
        // still away at the paused focus: keep waiting quietly
        assert_eq!(away_action(true, false, Some(away)), (true, None));
        // back — input within a minute: one welcome, and the episode ends
        assert_eq!(
            away_action(true, false, Some(Duration::from_secs(2))),
            (false, Some(Away::Greet))
        );
        assert_eq!(
            away_action(false, false, Some(Duration::from_secs(2))),
            (false, None)
        );
        // present at a running focus, or no idle reading at all: nothing
        assert_eq!(
            away_action(false, true, Some(Duration::from_secs(2))),
            (false, None)
        );
        assert_eq!(away_action(false, true, None), (false, None));
        assert_eq!(away_action(true, false, None), (true, None));
    }

    #[test]
    fn do_not_disturb_pauses_dunst_only_if_nobody_else_had() {
        // a focus starts, dunst unpaused: pause it, and own that
        assert_eq!(
            dnd(Dnd::Off, true, true, || Some(0)),
            (Dnd::Ours, Some(DND_LEVEL))
        );
        // the user had paused dunst: leave it, and don't ask again this focus
        assert_eq!(dnd(Dnd::Off, true, true, || Some(100)), (Dnd::Skip, None));
        assert_eq!(
            dnd(Dnd::Off, true, true, || None),
            (Dnd::Skip, None),
            "no dunstctl"
        );
        assert_eq!(
            dnd(Dnd::Off, true, false, || unreachable!()),
            (Dnd::Skip, None),
            "setting off"
        );
        assert_eq!(
            dnd(Dnd::Ours, true, true, || unreachable!()),
            (Dnd::Ours, None),
            "already paused"
        );
        // the focus ends: restore only what we changed
        assert_eq!(
            dnd(Dnd::Ours, false, true, || unreachable!()),
            (Dnd::Off, Some(0))
        );
        assert_eq!(
            dnd(Dnd::Skip, false, true, || unreachable!()),
            (Dnd::Off, None)
        );
        assert_eq!(
            dnd(Dnd::Off, false, true, || unreachable!()),
            (Dnd::Off, None)
        );
    }

    #[test]
    fn a_snooze_lands_ten_minutes_on_rounded_up_to_the_minute() {
        let at = |s| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").unwrap();
        assert_eq!(
            snooze_at(at("2026-12-05T15:45:00")),
            at("2026-12-05T15:55:00")
        );
        assert_eq!(
            snooze_at(at("2026-12-05T15:45:20")),
            at("2026-12-05T15:56:00")
        );
        assert_eq!(
            snooze_at(at("2026-12-05T23:55:30")),
            at("2026-12-06T00:06:00")
        );
    }

    #[test]
    fn the_recap_comes_once_a_day_at_its_time_while_running() {
        let at = |s| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").unwrap();
        let nine = chrono::NaiveTime::from_hms_opt(21, 0, 0).unwrap();
        let morning = at("2026-12-05T08:00");
        assert!(
            !recap_due(at("2026-12-05T20:59"), nine, None, morning),
            "not yet"
        );
        assert!(recap_due(at("2026-12-05T21:00"), nine, None, morning));
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 5);
        assert!(
            !recap_due(at("2026-12-05T21:30"), nine, today, morning),
            "already sent today"
        );
        assert!(
            !recap_due(at("2026-12-05T22:10"), nine, None, at("2026-12-05T22:00")),
            "started after it: skipped"
        );
        assert!(
            recap_due(at("2026-12-06T21:00"), nine, today, at("2026-12-05T22:00")),
            "next day it comes"
        );
    }

    #[test]
    fn a_reminder_due_before_startup_is_announced_as_missed() {
        let t = |s: &str| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").unwrap();
        let started = t("2026-12-05T09:00");
        assert_eq!(
            reminder_head(Some(t("2026-12-05T08:30")), started),
            "Missed reminder"
        );
        // due in the minute the app started: on time, not missed
        assert_eq!(
            reminder_head(Some(t("2026-12-05T09:00")), started),
            "Reminder"
        );
        assert_eq!(
            reminder_head(Some(t("2026-12-05T10:00")), started),
            "Reminder"
        );
    }

    #[test]
    fn the_ring_on_screen_redraws_smoothly_else_on_each_new_second() {
        let ms = Duration::from_millis;
        assert_eq!(
            frame_delay(true, ms(12_400)),
            ms(33),
            "visible ring: ~30 fps"
        );
        // the clock shows whole seconds: 12.4 s left reads 12 until 0.4 s from now
        assert_eq!(frame_delay(false, ms(12_400)), ms(405));
        assert_eq!(frame_delay(false, ms(12_000)), ms(1_000));
    }

    #[test]
    fn only_a_phase_that_runs_out_chimes() {
        let short = Duration::from_secs(10);
        let mut pomo = Pomodoro::new(Settings {
            focus: short,
            short,
            long: short,
            rounds: 4,
        });
        assert!(!chime_due(&pomo.start()), "a phase starting is silent");
        assert!(
            !chime_due(&pomo.tick(Duration::from_secs(5))),
            "mid-phase is silent"
        );
        assert!(
            chime_due(&pomo.tick(Duration::from_secs(5))),
            "focus ran out"
        );
        assert!(
            chime_due(&pomo.tick(Duration::from_secs(10))),
            "break ran out"
        );
    }

    #[test]
    fn the_window_can_resize_from_640x440_and_is_a_dialog() {
        let v = viewport(false);
        assert_eq!(v.inner_size, Some(egui::vec2(960.0, 600.0)));
        assert_eq!(v.min_inner_size, Some(egui::vec2(640.0, 440.0)));
        assert_eq!(v.max_inner_size, None);
        assert_eq!(v.resizable, Some(true));
        assert_eq!(v.window_type, Some(egui::X11WindowType::Dialog));
    }

    fn test_app() -> App {
        let db = tasks::open_in_memory().unwrap();
        let shared = Arc::new(Shared {
            toggle: AtomicBool::new(false),
        summon: AtomicBool::new(false),
        show: AtomicBool::new(false),
            start_pause: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            menu_at: Mutex::new(None),
            reminder_actions: Mutex::new(Vec::new()),
        wrap_up_actions: Mutex::new(Vec::new()),
        wrap_up_notice: Mutex::new(None),
            phase: AtomicU8::new(tray::IDLE),
            ctx: Mutex::new(None),
            mapped: AtomicBool::new(true),
            xwin_pos: Mutex::new(None),
            pointer_pos: Mutex::new(None),
            hotkeys: Mutex::new(Vec::new()),
            skip_phase: AtomicBool::new(false),
        });
        let theme_id = ui::themes::ThemeId::SignalMatte;
        let palette = ui::themes::preset(theme_id, None);
        let prev_task_counts = tasks::counts(&db, tasks::today())
            .ok()
            .map(|c| (c.open, c.done));
        App {
            shared,
            visible: true,
            start_hidden: false,
            tab: Tab::Stats,
            theme: ui::theme::ThemeTab::new(&db),
            db,
            db_error: None,
            pomo: Pomodoro::new(Settings::default()),
            focus: None,
            focus_completed: true,
            theme_id,
            backdrop: ui::themes::BackdropMode::Solid,
            sidebar_collapsed: false,
            reduced_motion: false,
            settings_open: false,
            settings_modal: ui::settings::SettingsModal::new(),
            toasts: ui::toast::ToastQueue::new(),
            active_phase_started_at: None,
            palette: Some(palette),
            last_tick: Instant::now(),
            tasks_tab: ui::tasks::TasksTab::new(),
            stats_tab: ui::stats::StatsTab::new(),
            pomodoro_tab: ui::pomodoro::PomodoroTab::new(),
            stats: None,
            started: chrono::Local::now().naive_local(),
            reminder_check: Instant::now(),
            next_reminder: None,
            menu: None,
            dnd: Dnd::Off,
            x: None,
            idle_check: Instant::now(),
            away_paused: false,
            spoken_buddy: None,
            wrap_up: None,
            buddy: BuddyEngine::new(Instant::now()),
            wordmark_hovered: false,
            prev_pomo_state: State::Idle,
            prev_task_counts,
            nudger: care::Nudger::new(care::random()),
            nudge_check: Instant::now(),
            sense: system_sense::SystemSense::new(None),
            last_sense: Instant::now(),
            data_epoch: 0,
            db_seen: None,
            cached_active: None,
            dnd_enabled: true,
            ui_scale_pct: 100,
            checkpoint_min: 0,
        }
    }

    fn key_event(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn the_sense_feed_polls_on_its_throttle_cadence_only() {
        let now = Instant::now();
        assert!(
            !sense_due(now, now + MIN_POLL_INTERVAL - Duration::from_millis(1)),
            "just inside the window: not due"
        );
        assert!(sense_due(now, now + MIN_POLL_INTERVAL), "past the boundary");
        assert_eq!(
            sense_wait(now, now),
            MIN_POLL_INTERVAL,
            "fresh poll: full wait"
        );
        assert_eq!(
            sense_wait(now, now + Duration::from_secs(5)),
            Duration::ZERO,
            "overdue: no wait"
        );
        assert_eq!(
            sense_wait(now, now + Duration::from_millis(500)),
            MIN_POLL_INTERVAL - Duration::from_millis(500),
            "mid-window: remainder of the cadence"
        );
    }

    #[test]
    fn sense_polling_is_gated_by_the_throttle_and_rearms_it() {
        let mut app = test_app();
        let t0 = Instant::now();
        app.last_sense = t0;
        app.poll_system_sense();
        assert_eq!(
            app.last_sense, t0,
            "inside the window: read_sample's subprocess spawns must not run"
        );
        // past the boundary: the poll runs (real I/O) and re-arms the throttle
        app.last_sense = t0 - MIN_POLL_INTERVAL;
        app.poll_system_sense();
        assert!(app.last_sense > t0, "the due poll ran and re-armed");
    }

    #[test]
    fn tab_labels_match_overview_focus_tasks_theme() {
        assert_eq!(Tab::Stats.label(), "Overview");
        assert_eq!(Tab::Pomodoro.label(), "Focus");
        assert_eq!(Tab::Tasks.label(), "Tasks");
        assert_eq!(Tab::Theme.label(), "Theme");
    }

    #[test]
    fn esc_unwind_follows_strict_six_level_priority() {
        let ctx = egui::Context::default();
        ui::apply_style(&ctx);
        let mut app = test_app();
        app.tab = Tab::Tasks;
        app.tasks_tab.open_test_editor();
        app.tasks_tab.open_test_calendar();
        app.tasks_tab.request_capture_focus();
        app.settings_open = true;
        app.toasts.push("Done", ui::toast::ToastKind::Info, None);

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        // Render two frames so the quick-capture TextEdit actually acquires focus.
        for _ in 0..2 {
            let mut events = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            drop(ctx.run(input, |ctx| {
                app.render_shell(ctx, &mut events);
            }));
        }
        assert!(ctx.memory(|m| m.has_focus(egui::Id::new("tasks-quick-capture"))));

        assert_eq!(app.unwind_escape(&ctx), EscapeLevel::Calendar);
        assert_eq!(app.unwind_escape(&ctx), EscapeLevel::CaptureBlur);
        assert!(!ctx.memory(|m| m.has_focus(egui::Id::new("tasks-quick-capture"))));
        assert_eq!(app.unwind_escape(&ctx), EscapeLevel::SettingsModal);
        assert!(!app.settings_open);
        assert_eq!(app.unwind_escape(&ctx), EscapeLevel::TaskEditor);
        assert!(!app.tasks_tab.is_editor_open());
        assert_eq!(app.unwind_escape(&ctx), EscapeLevel::Toast);
        assert!(app.toasts.is_empty());
        assert_eq!(app.unwind_escape(&ctx), EscapeLevel::HideWindow);
        assert!(!app.visible);
    }

    #[test]
    fn global_shortcuts_switch_tabs_focus_capture_toggle_settings_and_gate_space() {
        let ctx = egui::Context::default();
        ui::apply_style(&ctx);
        let mut app = test_app();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));

        let step = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut pomo_events = Vec::new();
            drop(ctx.run(input, |ctx| {
                app.handle_keyboard(ctx);
                app.render_shell(ctx, &mut pomo_events);
            }));
        };

        step(&mut app, vec![key_event(egui::Key::Num2)]);
        assert_eq!(app.tab, Tab::Pomodoro);
        step(&mut app, vec![key_event(egui::Key::Num3)]);
        assert_eq!(app.tab, Tab::Tasks);
        step(&mut app, vec![key_event(egui::Key::Num4)]);
        assert_eq!(app.tab, Tab::Theme);
        step(&mut app, vec![key_event(egui::Key::Num1)]);
        assert_eq!(app.tab, Tab::Stats);

        // N switches to Tasks and focuses the quick-capture TextEdit.
        step(&mut app, vec![key_event(egui::Key::N)]);
        assert_eq!(app.tab, Tab::Tasks);
        step(&mut app, vec![]);
        assert!(ctx.memory(|m| m.has_focus(egui::Id::new("tasks-quick-capture"))));

        // While typing, global shortcuts are suppressed.
        step(
            &mut app,
            vec![
                key_event(egui::Key::Num1),
                key_event(egui::Key::Comma),
                key_event(egui::Key::Space),
            ],
        );
        assert_eq!(app.tab, Tab::Tasks);
        assert!(!app.settings_open);
        assert!(!app.shared.start_pause.load(Ordering::Relaxed));

        // Esc blurs capture; then `,` toggles settings and Space is gated while settings is open.
        step(&mut app, vec![key_event(egui::Key::Escape)]);
        step(&mut app, vec![key_event(egui::Key::Comma)]);
        assert!(app.settings_open);
        step(&mut app, vec![key_event(egui::Key::Space)]);
        assert!(!app.shared.start_pause.load(Ordering::Relaxed));

        step(&mut app, vec![key_event(egui::Key::Comma)]);
        assert!(!app.settings_open);

        // Space is also gated while the task editor dialog is open.
        app.tasks_tab.open_test_editor();
        step(&mut app, vec![key_event(egui::Key::Space)]);
        assert!(!app.shared.start_pause.load(Ordering::Relaxed));
        step(&mut app, vec![key_event(egui::Key::Escape)]);
        assert!(!app.tasks_tab.is_editor_open());

        // With no modal/editor/input focus, Space toggles start_pause.
        step(&mut app, vec![key_event(egui::Key::Space)]);
        assert!(app.shared.start_pause.load(Ordering::Relaxed));
    }

    #[test]
    fn sidebar_auto_collapses_below_760_and_db_banner_and_undo_toast_work() {
        let ctx = egui::Context::default();
        ui::apply_style(&ctx);
        let mut app = test_app();
        app.db_error = Some("disk full".into());

        let run_at = |app: &mut App, w: f32, h: f32| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w, h),
                )),
                ..Default::default()
            };
            let mut events = Vec::new();
            let mut sidebar_w = 0.0;
            let out = ctx.run(input, |ctx| {
                sidebar_w = app.render_shell(ctx, &mut events);
            });
            (out, sidebar_w)
        };

        let (out_wide, wide_w) = run_at(&mut app, 960.0, 600.0);
        assert!(
            (wide_w - 208.0).abs() < 1.0,
            "expected 208px expanded sidebar, got {wide_w}"
        );
        assert!(out_wide
            .shapes
            .iter()
            .any(|c| matches!(&c.shape, egui::Shape::Text(t) if t.galley.text() == "disk full")));

        let (_, narrow_w) = run_at(&mut app, 720.0, 500.0);
        assert!(
            (narrow_w - 62.0).abs() < 1.0,
            "expected 62px auto-collapsed sidebar, got {narrow_w}"
        );

        app.sidebar_collapsed = true;
        let (_, collapsed_w) = run_at(&mut app, 960.0, 600.0);
        assert!(
            (collapsed_w - 62.0).abs() < 1.0,
            "expected 62px manually collapsed sidebar, got {collapsed_w}"
        );

        // UndoDone toast action restores task status.
        let t = tasks::add(&app.db, "Finish report", "pomodoro").unwrap();
        tasks::set_done_on(&app.db, t.id, true, tasks::today()).unwrap();
        app.handle_toast_action(ui::toast::ToastAction::UndoDone {
            task_id: t.id,
            was_done: false,
        });
        assert!(!tasks::done(&app.db)
            .unwrap()
            .iter()
            .any(|row| row.id == t.id));

        // active_phase_started_at tracks active phase and clears on Idle.
        let started = app.pomo.start();
        app.handle(started);
        assert!(matches!(
            app.active_phase_started_at,
            Some((Phase::Focus, _))
        ));
        let reset = app.pomo.reset();
        app.handle(reset);
        assert!(app.active_phase_started_at.is_none());
    }

    #[test]
    fn a_focus_cut_off_by_a_crash_is_logged_on_the_next_start() {
        let mut app = test_app();
        let a = tasks::add(&app.db, "A", "pomodoro").unwrap().id;
        app.handle_tasks_action(ui::tasks::TasksAction::ToggleFocus(a));
        let ev = app.pomo.tick(Duration::from_secs(7 * 60 + 5));
        app.handle(ev);
        app.checkpoint_focus();
        // the process dies here: no FocusEnded, no on_exit
        recover_focus_checkpoint(&app.db).unwrap();
        let (secs, done): (i64, i64) = app
            .db
            .query_row("SELECT seconds, completed FROM sessions WHERE task_id = ?1", [a], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((secs, done), (425, 0));
        assert_eq!(tasks::get_setting(&app.db, FOCUS_CHECKPOINT_KEY).as_deref(), Some(""));
        recover_focus_checkpoint(&app.db).unwrap();
        let n: i64 = app.db.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1, "recovered once");
    }

    #[test]
    fn a_focus_that_ends_normally_leaves_no_checkpoint() {
        let mut app = test_app();
        app.handle_tasks_action(ui::tasks::TasksAction::ToggleFocus(tasks::add(&app.db, "A", "pomodoro").unwrap().id));
        let total = app.pomo.total();
        let ev = app.pomo.tick(Duration::from_secs(120));
        app.handle(ev);
        app.checkpoint_focus();
        let ev = app.pomo.tick(total);
        app.handle(ev);
        recover_focus_checkpoint(&app.db).unwrap();
        let n: i64 = app.db.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1, "only the real session, nothing recovered twice");
    }

    fn secs_on(app: &App, id: i64) -> (i64, i64) {
        app.db
            .query_row(
                "SELECT COALESCE(SUM(seconds), 0), COALESCE(MAX(completed), 0) FROM sessions WHERE task_id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    }

    #[test]
    fn finishing_the_target_mid_focus_logs_it_and_keeps_the_timer_going() {
        let mut app = test_app();
        let a = tasks::add(&app.db, "Report", "pomodoro").unwrap().id;
        app.handle_tasks_action(ui::tasks::TasksAction::ToggleFocus(a));
        app.refresh_db_cache();
        let ev = app.pomo.tick(Duration::from_secs(300));
        app.handle(ev);
        let toasts = app.toasts.len();
        tasks::set_done(&app.db, a, true).unwrap();
        app.refresh_db_cache();
        assert_eq!(secs_on(&app, a), (300, 1), "credited, and counted as completed work");
        assert_eq!(app.pomo.state(), State::Running);
        assert_eq!(app.focus.as_ref().map(|f| f.0), Some(None), "free focus from here");
        assert_eq!(app.toasts.len(), toasts, "the completion toast says it; no second one");
    }

    #[test]
    fn picking_a_task_on_the_focus_tab_mid_focus_splits_the_credit() {
        let mut app = test_app();
        let a = tasks::add(&app.db, "A", "pomodoro").unwrap().id;
        let b = tasks::add(&app.db, "B", "pomodoro").unwrap().id;
        app.handle_tasks_action(ui::tasks::TasksAction::ToggleFocus(a));
        app.refresh_db_cache();
        let ev = app.pomo.tick(Duration::from_secs(240));
        app.handle(ev);
        tasks::set_active(&app.db, Some(b)).unwrap(); // what the picker does
        app.refresh_db_cache();
        assert_eq!(secs_on(&app, a).0, 240);
        assert_eq!(app.focus.as_ref().map(|f| f.0), Some(Some(b)));
    }

    #[test]
    fn one_more_round_adds_a_round_without_starting_anything() {
        let mut app = test_app();
        let t = tasks::add(&app.db, "Essay", "pomodoro").unwrap();
        tasks::set_focus_plan(&app.db, t.id, Some(1), None).unwrap();
        app.handle_tasks_action(ui::tasks::TasksAction::ToggleFocus(t.id));
        app.refresh_db_cache();
        let total = app.pomo.total();
        let ev = app.pomo.tick(total);
        app.handle(ev);
        assert!(app.wrap_up.is_some(), "the plan ran out: it asks");
        let phase = app.pomo.phase();
        app.answer_wrap_up(t.id, ui::pomodoro::WrapUp::OneMore);
        assert_eq!((app.pomo.phase(), app.pomo.rounds()), (phase, 2), "the break goes on");
        let plan = tasks::active(&app.db).unwrap().unwrap().rounds;
        assert_eq!(plan, Some(2), "the task keeps the extra round");
        let ev = app.pomo.tick(app.pomo.remaining());
        app.handle(ev);
        assert_eq!((app.pomo.state(), app.pomo.round()), (State::Idle, 2), "waits for Start");
    }

    #[test]
    fn switching_the_target_mid_focus_splits_the_credit() {
        let mut app = test_app();
        let a = tasks::add(&app.db, "A", "pomodoro").unwrap().id;
        let b = tasks::add(&app.db, "B", "pomodoro").unwrap().id;
        app.handle_tasks_action(ui::tasks::TasksAction::ToggleFocus(a));
        let total = app.pomo.total();
        let ev = app.pomo.tick(Duration::from_secs(600));
        app.handle(ev);
        app.handle_tasks_action(ui::tasks::TasksAction::ToggleFocus(b));
        app.refresh_db_cache();
        assert_eq!(app.pomo.state(), State::Running, "the focus keeps running");
        let ev = app.pomo.tick(total - Duration::from_secs(600));
        app.handle(ev);
        let secs = |id| -> i64 {
            app.db
                .query_row("SELECT COALESCE(SUM(seconds), 0) FROM sessions WHERE task_id = ?1", [id], |r| r.get(0))
                .unwrap()
        };
        assert_eq!((secs(a), secs(b)), (600, total.as_secs() as i64 - 600));
        assert_eq!(tasks::focus_total(&app.db, b), total.as_secs() as i64 - 600, "B's part completed");
    }

    #[test]
    fn a_focus_start_uses_the_active_tasks_plan() {
        let mut app = test_app();
        let today = tasks::today();
        let t = tasks::add_with(
            &app.db,
            "Planned sprint",
            "pomodoro",
            "",
            Some(today),
            None,
            Some(6),
            Some(600),
        )
        .unwrap();
        tasks::set_active(&app.db, Some(t.id)).unwrap();

        // the override arms rounds 6 and a 10 min break for this task's focus
        app.apply_focus_plan();
        let started = app.pomo.start();
        app.handle(started);
        assert_eq!(app.pomo.rounds(), 6);
        assert_eq!(app.pomo.settings().short, Duration::from_secs(600));

        // a task without a plan follows the globals
        let plain = tasks::add_with(
            &app.db,
            "Plain task",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        tasks::set_active(&app.db, Some(plain.id)).unwrap();
        app.pomo.reset();
        app.apply_focus_plan();
        let global = tasks::load_pomo_settings(&app.db);
        assert_eq!(app.pomo.rounds(), global.rounds);
        assert_eq!(app.pomo.settings().short, global.short);
    }

    #[test]
    fn buddy_app_event_transitions_fire_on_focus_pause_theme_and_exit() {
        use eframe::App as _;
        use ui::buddy::BuddyExpression;

        let mut app = test_app();

        let started = app.pomo.start();
        app.handle(started);
        app.sync_pomo_pause_events(Instant::now());
        let focus_frame = app.buddy.frame(Instant::now(), true, false, false);
        assert_eq!(focus_frame.expression, BuddyExpression::Focused);
        assert_eq!(focus_frame.speech.as_deref(), Some("Locked in."));

        // Advance past FocusStarted's 4 s CriticalTimer reaction before pausing.
        let after_hold = Instant::now() + Duration::from_secs(5);
        app.pomo.pause();
        app.sync_pomo_pause_events(after_hold);
        let paused_frame = app.buddy.frame(after_hold, false, false, true);
        assert_eq!(paused_frame.expression, BuddyExpression::Confused);
        assert_eq!(paused_frame.speech.as_deref(), Some("Intermission?"));

        app.pomo.resume();
        app.sync_pomo_pause_events(after_hold);
        let resumed_frame = app.buddy.frame(after_hold, true, false, false);
        assert_eq!(resumed_frame.expression, BuddyExpression::Focused);
        // the second turn of the locked-in pool: lines rotate instead of repeating
        assert_eq!(resumed_frame.speech.as_deref(), Some("Go get it."));

        let after_resume = after_hold + Duration::from_secs(5);
        app.buddy
            .on_app_event(BuddyAppEvent::ThemeChanged, after_resume);
        let themed = app.buddy.frame(after_resume, false, false, false);
        assert_eq!(themed.expression, BuddyExpression::Smug);
        assert_eq!(themed.speech.as_deref(), Some("New skin acquired."));
        assert!(themed.reconstruct.is_some());

        app.on_exit(None);
        let closing = app.buddy.frame(Instant::now(), false, false, false);
        assert_eq!(closing.expression, BuddyExpression::Sad);
        assert_eq!(closing.speech.as_deref(), Some("See you later."));
    }

    #[test]
    fn big_windows_zoom_the_design_up_and_small_ones_never_shrink_below_the_minimum() {
        assert_eq!(fit_zoom(960.0, 600.0, 1.0), 1.0, "design size: as designed");
        assert_eq!(fit_zoom(1904.0, 1050.0, 1.0), 1.75, "full 1080p tile: fits the height");
        assert_eq!(fit_zoom(950.0, 1050.0, 1.0), 1.0, "narrow tile: never below 1");
        assert_eq!(fit_zoom(960.0, 600.0, 1.3), 1.3, "user size on top");
        assert_eq!(fit_zoom(960.0, 600.0, 1.5), 1.35, "capped: 600 / 440 = 1.36");
        assert_eq!(fit_zoom(960.0, 600.0, 0.8), 0.8);
        let z = fit_zoom(700.0, 460.0, 1.5);
        assert!(700.0 / z >= 640.0 && 460.0 / z >= 440.0, "layout stays >= 640x440");
    }

    #[test]
    fn a_found_secret_is_stored_and_announced_only_the_first_time() {
        let mut app = test_app();
        let t0 = Instant::now();
        for round in 0..2_u64 {
            for i in 0..3 {
                let t = t0 + Duration::from_secs(10 * round) + Duration::from_millis(100 * i);
                app.buddy.on_buddy_click(t);
            }
            app.record_secrets();
        }
        assert_eq!(
            tasks::get_setting(&app.db, ui::buddy::SECRETS_KEY).as_deref(),
            Some("poke")
        );
        assert_eq!(app.toasts.len(), 1, "one toast: the second find is old news");
    }

    #[test]
    fn task_count_change_detector_distinguishes_created_completed_and_undone() {
        use ui::buddy::BuddyExpression;

        assert_eq!(
            detect_task_count_event(
                (2, 1),
                tasks::Counts {
                    open: 3,
                    overdue: 0,
                    reminders: 0,
                    done: 1,
                },
            ),
            Some(BuddyAppEvent::TaskCreated)
        );
        assert_eq!(
            detect_task_count_event(
                (2, 1),
                tasks::Counts {
                    open: 1,
                    overdue: 0,
                    reminders: 0,
                    done: 2,
                },
            ),
            Some(BuddyAppEvent::TaskCompleted { all_done: false })
        );
        assert_eq!(
            detect_task_count_event(
                (1, 2),
                tasks::Counts {
                    open: 0,
                    overdue: 0,
                    reminders: 0,
                    done: 3,
                },
            ),
            Some(BuddyAppEvent::TaskCompleted { all_done: true })
        );
        assert_eq!(
            detect_task_count_event(
                (1, 2),
                tasks::Counts {
                    open: 2,
                    overdue: 0,
                    reminders: 0,
                    done: 1,
                },
            ),
            None
        );
        assert_eq!(
            detect_task_count_event(
                (2, 1),
                tasks::Counts {
                    open: 1,
                    overdue: 0,
                    reminders: 0,
                    done: 1,
                },
            ),
            Some(BuddyAppEvent::TaskDeleted),
            "one fewer task in total: deleted"
        );

        let mut app = test_app();
        let task = tasks::add(&app.db, "Ship Buddy", "pomodoro").unwrap();
        app.sync_task_count_events(Instant::now());
        let created = app.buddy.frame(Instant::now(), false, false, false);
        assert_eq!(created.expression, BuddyExpression::Suspicious);

        tasks::set_done_on(&app.db, task.id, true, tasks::today()).unwrap();
        app.sync_task_count_events(Instant::now());
        let completed = app.buddy.frame(Instant::now(), false, false, false);
        assert_eq!(completed.expression, BuddyExpression::Happy);
        assert_eq!(completed.speech.as_deref(), Some("WE ARE UNSTOPPABLE."));
    }

    /// Frames tick Buddy on the real clock: run 00:00-04:00, its one-off "Still awake?"
    /// would outrank a line a test waits for. Spend it up front, already expired.
    fn spend_midnight_line(buddy: &mut ui::buddy::BuddyEngine) {
        let late = chrono::NaiveDate::from_ymd_opt(2026, 12, 8)
            .and_then(|d| d.and_hms_opt(1, 0, 0))
            .unwrap();
        buddy.tick(&BuddyTickContext {
            now: Instant::now() - Duration::from_secs(3600),
            local_now: late,
            focus_running: false,
            break_running: false,
            paused: false,
            desktop_idle: None,
            pointer_offset: None,
            hovered: false,
            wordmark_hovered: false,
            reduced_motion: false,
            open_tasks: None,
        });
        // the night-owl secret that tick found is the test's setup, not a discovery
        drop(buddy.take_discoveries());
    }

    #[test]
    fn keyboard_feeds_debug_toggle_and_konami_without_breaking_typing() {
        let ctx = egui::Context::default();
        ui::apply_style(&ctx);
        let mut app = test_app();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        spend_midnight_line(&mut app.buddy);

        let step = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut pomo_events = Vec::new();
            drop(ctx.run(input, |ctx| {
                app.handle_keyboard(ctx);
                app.render_shell(ctx, &mut pomo_events);
            }));
        };

        // Ctrl+Alt+B toggles the debug overlay even when a TextEdit has focus.
        app.tab = Tab::Tasks;
        app.tasks_tab.request_capture_focus();
        step(&mut app, vec![]);
        step(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::B,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL | egui::Modifiers::ALT,
            }],
        );
        step(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::B,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(app.buddy.debug_open());

        // Esc blurs capture; switch to Stats (no TextEdit) and verify Konami code works.
        step(&mut app, vec![key_event(egui::Key::Escape)]);
        step(&mut app, vec![key_event(egui::Key::Num1)]);
        assert_eq!(app.tab, Tab::Stats);
        assert!(!ctx.wants_keyboard_input(), "no text input focused");
        for key in [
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
        ] {
            step(&mut app, vec![key_event(key)]);
            step(
                &mut app,
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        let glitched = app.buddy.frame(Instant::now(), false, false, false);
        assert_eq!(glitched.speech.as_deref(), Some("0xDEADBEEF"));
    }

    #[test]
    fn tasks_actions_wire_focus_toggle_and_done_undo_toasts() {
        let mut app = test_app();
        let t = tasks::add(&app.db, "Write integration tests", "pomodoro").unwrap();

        app.handle_tasks_action(ui::tasks::TasksAction::ToggleFocus(t.id));
        assert_eq!(app.pomo.state(), State::Running);
        assert_eq!(app.active_task().map(|row| row.id), Some(t.id));

        app.handle_tasks_action(ui::tasks::TasksAction::ToggleFocus(t.id));
        assert_eq!(app.pomo.state(), State::Paused);

        app.handle_tasks_action(ui::tasks::TasksAction::ToggleFocus(t.id));
        assert_eq!(app.pomo.state(), State::Running);

        tasks::set_done_on(&app.db, t.id, true, tasks::today()).unwrap();
        app.handle_tasks_action(ui::tasks::TasksAction::TaskToggledDone {
            task_id: t.id,
            was_done: false,
            title: t.title.clone(),
        });
        assert_eq!(app.toasts.len(), 1);
    }

    #[test]
    fn theme_action_select_theme_updates_state_setting_and_emits_buddy_event() {
        use ui::buddy::BuddyExpression;

        let ctx = egui::Context::default();
        ui::apply_style(&ctx);
        let mut app = test_app();

        app.handle_theme_action(
            &ctx,
            ui::theme::ThemeAction::SelectTheme(ui::themes::ThemeId::CobaltNight),
        );
        assert_eq!(app.theme_id, ui::themes::ThemeId::CobaltNight);
        assert_eq!(
            tasks::get_setting(&app.db, "ui_theme").as_deref(),
            Some("cobalt_night")
        );
        assert_eq!(
            app.current_palette().accent,
            ui::themes::preset(ui::themes::ThemeId::CobaltNight, None).accent
        );
        assert_eq!(app.toasts.len(), 1);
        let frame = app.buddy.frame(Instant::now(), false, false, false);
        assert_eq!(frame.expression, BuddyExpression::Smug);
        assert_eq!(frame.speech.as_deref(), Some("New skin acquired."));

        app.handle_theme_action(
            &ctx,
            ui::theme::ThemeAction::SelectBackdrop(ui::themes::BackdropMode::WallpaperBlur),
        );
        assert_eq!(app.backdrop, ui::themes::BackdropMode::WallpaperBlur);
        assert_eq!(
            tasks::get_setting(&app.db, "ui_backdrop").as_deref(),
            Some("wallpaper_blur")
        );
    }

    fn seed_layout_probe_app() -> App {
        let mut app = test_app();
        let today = tasks::today();
        let yesterday = today - chrono::Duration::days(1);
        let remind_time = chrono::NaiveTime::from_hms_opt(15, 30, 0).unwrap();

        let active = tasks::add_with(
            &app.db,
            "Refactor focus ring layout",
            "pomodoro",
            "Keep contrast >= 4.5:1",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        tasks::set_active(&app.db, Some(active.id)).unwrap();

        tasks::add_with(
            &app.db,
            "Audit overdue checklist",
            "pomodoro",
            "",
            Some(yesterday),
            None,
            None,
            None,
        )
        .unwrap();

        tasks::add_with(
            &app.db,
            "Stand up & stretch",
            "reminder",
            "",
            Some(today),
            Some(remind_time),
            None,
            None,
        )
        .unwrap();

        let done = tasks::add_with(
            &app.db,
            "Ship matte palette tokens",
            "pomodoro",
            "",
            Some(today),
            None,
            None,
            None,
        )
        .unwrap();
        tasks::set_done_on(&app.db, done.id, true, today).unwrap();

        let started_at = format!("{today}T09:00:00");
        let ended_at = format!("{today}T09:25:00");
        tasks::add_session(&app.db, Some(active.id), &started_at, &ended_at, 1500, true).unwrap();
        app.refresh_task_counts();
        app.data_epoch = app.data_epoch.wrapping_add(1);
        app
    }

    fn assert_text_within_screen(out: &egui::FullOutput, screen: egui::Rect, context_label: &str) {
        assert!(
            !out.shapes.is_empty(),
            "expected painted shapes for {context_label}"
        );
        for clipped in &out.shapes {
            if let egui::Shape::Text(t) = &clipped.shape {
                let r = t.galley.rect.translate(t.pos.to_vec2());
                assert!(
                    r.is_finite() && r.width() >= 0.0 && r.height() >= 0.0,
                    "invalid text rect {r:?} ({:?}) for {context_label}",
                    t.galley.text()
                );
                assert!(
                    r.left() >= screen.left() - 1.0 && r.right() <= screen.right() + 1.0,
                    "horizontal text overflow for {:?} at {r:?} in {screen:?} ({context_label})",
                    t.galley.text()
                );
            }
        }
    }

    fn probe_settings_modal_layout(app: &mut App, palette: &Palette, size: [f32; 2]) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0], size[1]));
        let ctx = egui::Context::default();
        ui::apply_style(&ctx);
        ui::apply_palette(&ctx, palette);
        app.sidebar_collapsed = false;
        app.tab = Tab::Stats;
        app.settings_open = true;

        let mut last_out = None;
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut events = Vec::new();
            let out = ctx.run(input, |ctx| {
                app.render_shell(ctx, &mut events);
            });
            last_out = Some(out);
        }
        let out = last_out.expect("two frames should produce output");
        assert_text_within_screen(&out, screen, &format!("SettingsModal {size:?}"));

        for expected in ["Settings", "Done"] {
            let found = out.shapes.iter().find_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text() == expected => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()))
                }
                _ => None,
            });
            let rect = found.unwrap_or_else(|| {
                panic!("{expected:?} should appear in SettingsModal at {size:?}")
            });
            assert!(
                screen.contains_rect(rect),
                "{expected:?} rect {rect:?} should sit inside {screen:?}"
            );
        }
    }

    #[test]
    fn app_renders_all_tabs_and_settings_without_overflow_at_640x440_960x600_and_1440x900() {
        let mut app = seed_layout_probe_app();
        let palette = app.current_palette();

        for size in [[640.0_f32, 440.0], [960.0, 600.0], [1440.0, 900.0]] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0], size[1]));
            for collapsed in [false, true] {
                let ctx = egui::Context::default();
                ui::apply_style(&ctx);
                ui::apply_palette(&ctx, &palette);
                app.sidebar_collapsed = collapsed;
                app.settings_open = false;

                for tab in [Tab::Stats, Tab::Pomodoro, Tab::Tasks, Tab::Theme] {
                    app.tab = tab;
                    let mut last_out = None;
                    let mut sidebar_w = 0.0;
                    for _ in 0..2 {
                        let input = egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        };
                        let mut events = Vec::new();
                        let out = ctx.run(input, |ctx| {
                            sidebar_w = app.render_shell(ctx, &mut events);
                        });
                        last_out = Some(out);
                    }
                    let expected_sidebar = if collapsed || size[0] < 760.0 {
                        62.0
                    } else {
                        208.0
                    };
                    assert!(
                        (sidebar_w - expected_sidebar).abs() < 1.0,
                        "expected {expected_sidebar}px sidebar at {size:?} collapsed={collapsed}, got {sidebar_w}"
                    );
                    if let Some(out) = last_out {
                        assert_text_within_screen(
                            &out,
                            screen,
                            &format!("{tab:?} {size:?} collapsed={collapsed}"),
                        );
                    }
                }
            }
        }

        for size in [[640.0_f32, 440.0], [960.0, 600.0]] {
            probe_settings_modal_layout(&mut app, &palette, size);
        }
    }

    #[test]
    fn buddy_pointer_offset_tracks_cursor_outside_screen_rect_and_falls_back_to_hover() {
        let app = test_app();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 600.0));
        let center = egui::pos2(104.0, 48.0);

        if let Ok(mut xwin) = app.shared.xwin_pos.lock() {
            *xwin = Some((100, 200));
        }
        if let Ok(mut pointer) = app.shared.pointer_pos.lock() {
            *pointer = Some((1600.0, 950.0));
        }

        let ctx = egui::Context::default();
        let mut outside_offset = None;
        drop(ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                outside_offset = app.buddy_pointer_offset(ctx, center);
            },
        ));
        assert_eq!(
            outside_offset,
            Some(egui::vec2(1500.0 - 104.0, 750.0 - 48.0))
        );

        if let Ok(mut pointer) = app.shared.pointer_pos.lock() {
            *pointer = None;
        }
        let mut hover_offset = None;
        drop(ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(egui::pos2(250.0, 180.0))],
                ..Default::default()
            },
            |ctx| {
                hover_offset = app.buddy_pointer_offset(ctx, center);
            },
        ));
        assert_eq!(hover_offset, Some(egui::vec2(146.0, 132.0)));
    }
}
