//! DeskBuddy — wallpaper-driven themes, a pomodoro timer and a task list in one
//! resident window. See docs/superpowers/specs/.

mod care;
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
use pomodoro::{Event, Phase, Pomodoro, Settings, State};
use ui::{surface, Palette};

/// Shared between the UI thread and the tray thread.
struct Shared {
    toggle: AtomicBool,
    start_pause: AtomicBool,
    quit: AtomicBool,
    /// Where the tray icon was right-clicked, in screen pixels: open the menu there.
    menu_at: Mutex<Option<(i16, i16)>>,
    /// Reminder notifications answered with an action: (task id, snoozed — else done).
    reminder_actions: Mutex<Vec<(i64, bool)>>,
    /// `tray::IDLE`, `tray::FOCUS` or `tray::BREAK`
    phase: AtomicU8,
    ctx: Mutex<Option<egui::Context>>,
    /// The window is mapped on screen — the heartbeat thread's X11 ground truth.
    mapped: AtomicBool,
    /// The window's position on the root, in physical pixels.
    xwin_pos: Mutex<Option<(i32, i32)>>,
    /// The mouse position on the root, in physical pixels.
    pointer_pos: Mutex<Option<(f32, f32)>>,
}

impl Shared {
    fn repaint(&self) {
        if let Some(ctx) = self.ctx.lock().unwrap().as_ref() {
            ctx.request_repaint();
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
            Tab::Stats => "Stats",
            Tab::Theme => "Theme",
            Tab::Pomodoro => "Timer",
            Tab::Tasks => "Tasks",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Tab::Stats => "stats",
            Tab::Theme => "theme",
            Tab::Pomodoro => "pomodoro",
            Tab::Tasks => "tasks",
        }
    }

    /// Anything unknown opens on Stats, the home screen.
    fn from_name(name: &str) -> Self {
        match name {
            "theme" => Tab::Theme,
            "pomodoro" => Tab::Pomodoro,
            "tasks" => Tab::Tasks,
            _ => Tab::Stats,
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

struct App {
    shared: Arc<Shared>,
    visible: bool,
    tab: Tab,
    db: rusqlite::Connection,
    /// Shown in a red banner on the Tasks tab.
    db_error: Option<String>,
    pomo: Pomodoro,
    /// The focus-target task and the start time of the focus phase in progress.
    focus: Option<(Option<i64>, String)>,
    /// Whether the focus phase that just ended completed; the next notification says so.
    focus_completed: bool,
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
    /// The sidebar brand's clicks and sleep.
    face: FaceState,
    nudger: care::Nudger,
    nudge_check: Instant,
}

impl App {
    fn new(shared: Arc<Shared>, visible: bool) -> Result<App, String> {
        let (db, db_error) = match tasks::open(&tasks::db_path()) {
            Ok(db) => (db, None),
            Err(e) => {
                let db = tasks::open_in_memory().map_err(|fallback| format!("{e}; and no in-memory fallback: {fallback}"))?;
                (db, Some(format!("database unavailable: {e}")))
            }
        };
        let secs = |key: &str, default: i64| Duration::from_secs(tasks::get_int(&db, key, default).max(1) as u64);
        let settings = Settings {
            focus: secs("pomo_focus_sec", 1500),
            short: secs("pomo_short_sec", 300),
            long: secs("pomo_long_sec", 900),
            rounds: tasks::get_int(&db, "pomo_rounds", 4).max(1) as u32,
        };
        let theme = ui::theme::ThemeTab::new(&db);
        // dunst still at our level means DeskBuddy died mid-focus: don't keep holding
        // the user's notifications
        if dunst_level() == Some(DND_LEVEL) {
            set_dunst_level(0);
        }
        Ok(App {
            shared,
            visible,
            // the last tab is remembered; a fresh database opens on Stats
            tab: Tab::from_name(&tasks::get_setting(&db, "ui_tab").unwrap_or_default()),
            db,
            db_error,
            pomo: Pomodoro::new(settings),
            focus: None,
            focus_completed: true,
            palette: engine::current_colors().as_ref().and_then(Palette::from_colors),
            last_tick: Instant::now(),
            theme,
            tasks_tab: ui::tasks::TasksTab::new(),
            stats_tab: ui::stats::StatsTab::new(),
            pomodoro_tab: ui::pomodoro::PomodoroTab::new(),
            stats: None,
            started: chrono::Local::now().naive_local(),
            // in the past, so the first frame checks at once: missed reminders fire on start
            reminder_check: Instant::now() - Duration::from_secs(2),
            next_reminder: None,
            menu: None,
            dnd: Dnd::Off,
            x: x11rb::connect(None).ok().map(|(conn, screen)| {
                let root = x11rb::connection::Connection::setup(&conn).roots[screen].root;
                (conn, root)
            }),
            idle_check: Instant::now(),
            away_paused: false,
            face: FaceState::new(Instant::now()),
            nudger: care::Nudger::new(care::random()),
            nudge_check: Instant::now(),
        })
    }

    /// Turn the machine's events into side effects: session rows, notifications, tray colour.
    fn handle(&mut self, events: Vec<Event>) {
        for event in events {
            match event {
                Event::PhaseStarted(Phase::Focus) => {
                    self.focus = Some((self.active_task().map(|t| t.id), tasks::now()));
                }
                Event::FocusEnded { completed, seconds } => {
                    self.focus_completed = completed;
                    if let Some((task, started)) = self.focus.take() {
                        if pomodoro::loggable(completed, seconds) {
                            self.log_session(task, &started, i64::from(seconds), completed);
                        }
                    }
                }
                // a break starting: the focus that just ended is what this announces,
                // with the break's care action as a second line
                Event::PhaseStarted(next) => {
                    let (head, body) = focus_ended_text(
                        !self.focus_completed,
                        next,
                        self.pomo.total().as_secs() / 60,
                        self.pomo.rounds(),
                    );
                    let body = match self.active_task() {
                        Some(t) => format!("{body} · {}\n{}", t.title, care::break_line()),
                        None => format!("{body}\n{}", care::break_line()),
                    };
                    Self::notify(&head, &body);
                }
                Event::BreakEnded(_) => Self::notify("Break over", &break_over_text(self.pomo.round(), self.pomo.rounds())),
            }
        }
        self.tray_phase();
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
            for t in due {
                let body = if t.notes.trim().is_empty() { t.title.clone() } else { format!("{} — {}", t.title, t.notes.trim()) };
                self.notify_reminder(t.id, reminder_head(t.remind_at(), self.started), &body);
                self.chime();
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
        if let Some(click) = self.shared.menu_at.lock().unwrap().take() {
            self.menu = match self.menu {
                Some(_) => None,
                None => Some((menu_pos(click, ctx.pixels_per_point()), false)),
            };
        }
        let Some((pos, had_focus)) = self.menu else { return };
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
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("tray-menu"), builder, |ctx, _| {
            let frame = egui::Frame::none().fill(fill).inner_margin(6.0);
            egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
                for (i, label) in labels.iter().enumerate() {
                    if i == 2 {
                        ui.separator();
                    }
                    let item = egui::Button::new(*label).frame(false).min_size(egui::vec2(ui.available_width(), 26.0));
                    if ui.add(item).clicked() {
                        choice = Some(i);
                    }
                }
            });
            focused = ctx.input(|i| i.viewport().focused);
            escape = ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.viewport().close_requested());
        });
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
        self.menu = if flag.is_some() || escape || lost_focus { None } else { Some((pos, had_focus || focused == Some(true))) };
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

    fn log_session(&mut self, task: Option<i64>, started: &str, seconds: i64, completed: bool) {
        self.stats = None;
        if let Err(e) = tasks::add_session(&self.db, task, started, &tasks::now(), seconds, completed) {
            self.db_error = Some(format!("session not saved: {e}"));
        }
    }

    /// A reminder stays up (critical: dunst also shows it through Do Not Disturb) with
    /// Snooze and Done actions; the answer comes back through `Shared`, as it may come
    /// long after.
    fn notify_reminder(&self, id: i64, head: &str, body: &str) {
        let child = Command::new("notify-send")
            .args(["-a", "DeskBuddy", "-u", "critical", "-A", "snooze=Snooze 10 min", "-A", "done=Done", head, body])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(child) = child else {
            eprintln!("desk-buddy: notify-send not found, skipped");
            return;
        };
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let Ok(out) = child.wait_with_output() else { return };
            let snoozed = match String::from_utf8_lossy(&out.stdout).trim() {
                "snooze" => true,
                "done" => false,
                _ => return, // dismissed or expired
            };
            shared.reminder_actions.lock().unwrap().push((id, snoozed));
            shared.repaint();
        });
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
        if let Some(message) = self.nudger.tick(elapsed, self.idle(), care::random()) {
            if !spawn_reaped("notify-send", &["-a", "DeskBuddy", "-u", "critical", "-t", "8000", "-i", "face-smile", "Take care", message]) {
                eprintln!("desk-buddy: notify-send not found, skipped");
            }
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
        let _ = tasks::set_setting(&self.db, "recap_last", &today.to_string());
        match ui::stats::recap(&self.db, today) {
            Ok(body) => Self::notify("Today", &body),
            Err(e) => self.db_error = Some(format!("recap not made: {e}")),
        }
    }

    /// Apply what was picked on reminder notifications.
    fn reminder_actions(&mut self) {
        let actions = std::mem::take(&mut *self.shared.reminder_actions.lock().unwrap());
        for (id, snoozed) in actions {
            let result = if snoozed {
                tasks::snooze(&self.db, id, snooze_at(chrono::Local::now().naive_local()))
            } else {
                tasks::set_done(&self.db, id, true)
            };
            if let Err(e) = result {
                self.db_error = Some(format!("reminder not updated: {e}"));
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
        let enabled = || tasks::get_setting(&self.db, "dnd").as_deref() != Some("off");
        let (next, level) = dnd(self.dnd, focusing, enabled(), dunst_level);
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
        if !spawn_reaped("notify-send", &["-a", "DeskBuddy", "-u", "critical", head, body]) {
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
            && [("canberra-gtk-play", &["-f", CHIME][..]), ("pw-play", &[CHIME][..]), ("paplay", &[CHIME][..])]
                .iter()
                .any(|(player, args)| spawn_reaped(player, args));
        if !played && !WARNED.swap(true, Ordering::Relaxed) {
            eprintln!("desk-buddy: no sound player or {CHIME}, chime skipped");
        }
    }

    /// (warning, error) text colours: the palette's yellow and red, which the engine
    /// has already contrast-checked against the background.
    fn status_colors(&self) -> (egui::Color32, egui::Color32) {
        let p = match &self.palette {
            Some(p) => p,
            None => return (egui::Color32::from_rgb(0xc9, 0x8a, 0x00), egui::Color32::from_rgb(0xd0, 0x40, 0x40)),
        };
        (p.yellow, p.red)
    }

    /// The sidebar: the DeskBuddy mark, icon + label per tab with the selected one
    /// accent-tinted, and Quit as a full row at the foot. Switching persists the tab.
    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let v = ui.visuals().clone();
        let (accent, on_accent) = (v.selection.bg_fill, v.selection.stroke.color);
        let width = ui.available_width();
        let now = Instant::now();

        // the brand: a pixellated buddy — glasses through a focus, a yawn and a doze
        // when left alone, cute faces when poked, and every so often it eats the
        // wordmark and spits it back out
        ui.add_space(8.0);
        let (home_poked, stretch_target, stretched) = ui.horizontal(|ui| {
            let (rect, response) = ui.allocate_exact_size(egui::vec2(46.0, 46.0), egui::Sense::click());
            let focus = self.pomo.state() == State::Running && self.pomo.phase() == Phase::Focus;
            let brk = self.pomo.state() == State::Running && self.pomo.phase() != Phase::Focus;
            let paused = self.pomo.state() == State::Paused;
            // the face watches the desk: mutters when it is left alone, teases on return
            if self.face.eating.is_none() {
                self.face.chat_tick(self.idle(), self.pomo.state() == State::Running, now);
            }
            let frame = self.face.frame(focus, brk, paused, now);
            // while the stunt runs the buddy stretches right from its home spot over
            // the text — it just ate it — and the face gets fat with it. At full
            // stretch it covers everything to the sidebar's right edge.
            let paint_rect = match frame.stretch {
                None => rect,
                Some(p) => {
                    // consume everything to the right, divider included: the full row
                    // plus the sidebar's own margin
                    let full = ui.max_rect().right() + 10.0 - rect.left();
                    let t = p.clamp(-0.3, 1.3);
                    egui::Rect::from_min_size(rect.min, egui::vec2(full * t, rect.height()))
                }
            };
            // the wordmark paints BEFORE the body: as the buddy stretches over it,
            // the text visibly disappears into its mouth, and reappears on the way
            // back. One unbreakable galley at an exact rect — ui.label would wrap at
            // the stretched row width and leave stray glyphs behind.
            let mark_rect = egui::Rect::from_min_max(
                egui::pos2(rect.right() + 8.0, rect.top()),
                egui::pos2(ui.max_rect().right() + 10.0, rect.bottom()),
            );
            let mark = ui.painter().layout_no_wrap(
                "DeskBuddy".to_owned(),
                egui::FontId::proportional(16.0),
                ui.visuals().text_color(),
            );
            ui.painter()
                .galley(egui::pos2(mark_rect.left(), rect.center().y - mark.size().y / 2.0), mark, ui.visuals().text_color());
            ui.painter().rect_filled(paint_rect, 8.0, accent);
            let grid = paint_rect.shrink(3.0);
            let cell_w = grid.width() / 10.0;
            let cell_h = grid.height() / 10.0;
            // queasy: the whole face shivers, half a cell side to side
            let jitter = if frame.queasy.is_some() && (now.duration_since(self.face.born).as_millis() / 90) % 2 == 0 {
                cell_w / 2.0
            } else {
                0.0
            };
            // half a pixel of overlap: at stretched sizes the cells are fractional and
            // exact float boundaries leave hairline seams between them
            let pixel = |painter: &egui::Painter, x: usize, y: usize| {
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(grid.left() + x as f32 * cell_w + jitter, grid.top() + y as f32 * cell_h),
                        egui::vec2(cell_w + 0.6, cell_h + 0.6),
                    ),
                    0.0,
                    on_accent,
                );
            };
            if frame.stretch.map_or(false, |p| p >= 0.999) {
                // fully stretched: the sketch face — spread rounded eyes and a
                // two-segment mouth, drawn as clean shapes instead of stretched cells,
                // shivering with the rest of the body
                let (w, h) = (paint_rect.width(), paint_rect.height());
                let at = |fx: f32, fy: f32, fw: f32, fh: f32| {
                    egui::Rect::from_min_size(
                        egui::pos2(paint_rect.left() + fx * w + jitter, paint_rect.top() + fy * h),
                        egui::vec2(fw * w, fh * h),
                    )
                };
                let painter = ui.painter();
                painter.rect_filled(at(0.14, 0.20, 0.13, 0.26), 3.0, on_accent);
                painter.rect_filled(at(0.72, 0.20, 0.13, 0.26), 3.0, on_accent);
                painter.rect_filled(at(0.10, 0.56, 0.76, 0.24), 6.0, on_accent);
            } else {
            for (y, row) in frame.mask.iter().enumerate() {
                // a blink closes the eyes: row 2 empties, row 3 becomes the closed pair
                let row = if frame.blink {
                    match y {
                        2 => "..........",
                        3 => ".###..###.",
                        _ => *row,
                    }
                } else {
                    *row
                };
                for (x, c) in row.chars().enumerate() {
                    if c == '#' {
                        pixel(ui.painter(), x, y);
                    }
                }
            }
            }
            // the eyes follow the mouse across the desk — they only move when it does;
            // the heartbeat publishes both positions from its X11 watcher
            let (gx, gy) = if frame.glasses {
                let ppp = ui.input(|i| i.viewport().native_pixels_per_point).unwrap_or(1.0);
                let center = rect.center();
                let mouse = self.shared.pointer_pos.lock().unwrap();
                let win = self.shared.xwin_pos.lock().unwrap();
                match (*mouse, *win) {
                    (Some((mx, my)), Some((wx, wy))) => {
                        gaze_towards((mx - wx as f32) / ppp - center.x, (my - wy as f32) / ppp - center.y)
                    }
                    _ => (0.0, 0.0),
                }
            } else {
                (0.0, 0.0)
            };
            let eye_blinking = frame.glasses && eye_blink(now.duration_since(self.face.born).as_millis());
            if frame.glasses {
                // nerd glasses at half-cell resolution: two thick-rimmed rectangular
                // lenses with open interiors, a shared bridge wall, small eyes behind
                // the glass, and temple arms running to the edges
                let u = cell_w / 2.0;
                let at_units = |gx0: f32, gy0: f32, gx1: f32, gy1: f32| {
                    egui::Rect::from_min_max(
                        egui::pos2(grid.left() + gx0 * u, grid.top() + gy0 * u),
                        egui::pos2(grid.left() + gx1 * u, grid.top() + gy1 * u),
                    )
                };
                let painter = ui.painter();
                for ox0 in [0.0_f32, 10.0] {
                    let ox1 = ox0 + 10.0;
                    let ix0 = ox0 + 2.0;
                    let ix1 = ox1 - 2.0;
                    // the frames ride a little high: the mouth keeps a clear row below
                    let (oy0, oy1) = (4.0, 14.0);
                    let (iy0, iy1) = (6.0, 12.0);
                    painter.rect_filled(at_units(ox0, oy0, ox1, iy0), 0.0, on_accent);
                    painter.rect_filled(at_units(ox0, iy1, ox1, oy1), 0.0, on_accent);
                    painter.rect_filled(at_units(ox0, oy0, ix0, oy1), 0.0, on_accent);
                    painter.rect_filled(at_units(ix1, oy0, ox1, oy1), 0.0, on_accent);
                }
                // the eyes, behind the glass: glancing around like someone reading,
                // blinking behind the lenses
                let (ey0, ey1) = if eye_blinking { (9.5, 10.0) } else { (7.0 + gy, 10.0 + gy) };
                painter.rect_filled(at_units(4.0 + gx, ey0, 6.0 + gx, ey1), 0.0, on_accent);
                painter.rect_filled(at_units(14.0 + gx, ey0, 16.0 + gx, ey1), 0.0, on_accent);
            }
            if frame.asleep {
                paint_z(ui.painter(), grid, cell_w / 2.0, now.duration_since(self.face.born).as_millis(), on_accent);
            }
            let poked = response.clicked() && frame.stretch.is_none();
            let _ = response.on_hover_text("Poke it. It likes that.");
            (poked, paint_rect, frame.stretch.is_some())
        })
        .inner;
        // the speech slot: always reserved between the brand and the tabs, so nothing
        // jumps when it talks. One line, shrinking to fit the sidebar's width — never
        // wraps into the rows below.
        let now = Instant::now();
        let mut line = None;
        if let Some((text, until)) = self.face.speech.clone() {
            if now < until {
                let color = ui.visuals().text_color();
                // the bubble starts 24 px into the slot and pads 7 px before the text
                let max_w = ui.available_width() - 24.0 - 7.0 - 2.0;
                for size in [12.0_f32, 11.0, 10.0, 9.0, 8.0] {
                    let galley = ui.painter().layout_no_wrap(text.clone(), egui::FontId::proportional(size), color);
                    if galley.size().x <= max_w {
                        line = Some(galley);
                        break;
                    }
                }
                if line.is_none() {
                    // even the smallest size overflows: elide at 8 pt instead of clipping
                    let mut t = text.clone();
                    while t.chars().count() > 4 {
                        t.pop();
                        let galley = ui.painter().layout_no_wrap(format!("{t}…"), egui::FontId::proportional(8.0), color);
                        if galley.size().x <= max_w {
                            line = Some(galley);
                            break;
                        }
                    }
                }
            }
        }
        let slot_h = line.as_ref().map_or(24.0, |g| (g.size().y + 10.0).max(24.0));
        let (slot, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), slot_h), egui::Sense::hover());
        if let Some(galley) = line {
            let v = ui.visuals().clone();
            let (fill, edge) = surface(&v);
            let pad = egui::vec2(7.0, 4.0);
            let bubble = egui::Rect::from_min_size(
                egui::pos2(slot.left() + 24.0, slot.center().y - (galley.size().y + 2.0 * pad.y) / 2.0),
                galley.size() + 2.0 * pad,
            );
            let painter = ui.painter_at(slot.expand(2.0));
            painter.rect_filled(bubble, 6.0, fill);
            painter.rect_stroke(bubble, 6.0, egui::Stroke::new(1.0_f32, edge));
            // the tail: from the bubble's top up toward the face
            let tip = egui::pos2(slot.left() + 22.0, slot.top());
            painter.add(egui::Shape::convex_polygon(
                vec![egui::pos2(bubble.left() + 4.0, bubble.top() + 0.5), egui::pos2(bubble.left() + 16.0, bubble.top() + 0.5), tip],
                fill,
                egui::Stroke::NONE,
            ));
            painter.galley(egui::pos2(bubble.left() + pad.x, bubble.center().y - galley.size().y / 2.0), galley, v.text_color());
        }
        ui.add_space(6.0);

        let rows: Vec<(Tab, egui::Response)> = [Tab::Stats, Tab::Pomodoro, Tab::Tasks, Tab::Theme]
            .into_iter()
            .map(|tab| (tab, ui.allocate_response(egui::vec2(width, 38.0), egui::Sense::click())))
            .collect();
        let painter = ui.painter();
        for (tab, response) in &rows {
            let r = response.rect;
            let selected = *tab == self.tab;
            if selected {
                painter.rect_filled(r, 10.0, accent.gamma_multiply(0.16));
            } else if response.hovered() {
                painter.rect_filled(r, 10.0, v.text_color().gamma_multiply(0.05));
            }
            let chip = egui::Rect::from_center_size(egui::pos2(r.left() + 24.0, r.center().y), egui::vec2(22.0, 22.0));
            if selected {
                painter.rect_filled(chip, 8.0, accent);
            }
            let ink = if selected { v.text_color() } else { v.text_color().gamma_multiply(0.72) };
            ui::icon(painter, chip.center(), tab.icon(), if selected { on_accent } else { ink }, 0.72);
            painter.text(
                egui::pos2(r.left() + 46.0, r.center().y),
                egui::Align2::LEFT_CENTER,
                tab.label(),
                egui::FontId::proportional(15.0),
                ink,
            );
        }
        for (tab, response) in rows {
            if response.clicked() && self.tab != tab {
                self.tab = tab;
                let _ = tasks::set_setting(&self.db, "ui_tab", tab.name());
            }
        }
        // the stretched buddy is clickable across its whole stretched body; allocating
        // late wins it the overlap over the tabs it now covers
        let mut poked = home_poked;
        if stretched {
            let sit_click = ui.allocate_rect(stretch_target, egui::Sense::click());
            poked |= sit_click.clicked();
            let _ = sit_click.on_hover_text("Click to help!");
        }
        if poked {
            self.face.on_click(now);
        }

        // Quit: a full row like the tabs above, not a stray glyph
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(10.0);
            let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 38.0), egui::Sense::click());
            if response.hovered() {
                ui.painter().rect_filled(rect, 10.0, v.text_color().gamma_multiply(0.05));
            }
            let ink = v.text_color().gamma_multiply(0.72);
            ui::icon(ui.painter(), egui::pos2(rect.left() + 24.0, rect.center().y), ui::Icon::Power, ink, 0.72);
            ui.painter().text(
                egui::pos2(rect.left() + 46.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                "Quit",
                egui::FontId::proportional(15.0),
                ink,
            );
            if response.clicked() {
                self.shared.quit.store(true, Ordering::Relaxed);
            }
            let _ = response.on_hover_text("Quit DeskBuddy");
        });
    }
}

const CHIME: &str = "/usr/share/sounds/freedesktop/stereo/complete.oga";

/// Fire-and-forget with null stdio — a pipe could be held open forever — but reaped:
/// DeskBuddy lives for days, and an unreaped child lingers as a zombie. False if it
/// could not start.
/// No input for this long pauses a running focus.
const AWAY: Duration = Duration::from_secs(300);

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
fn away_action(paused_by_away: bool, running_focus: bool, idle: Option<Duration>) -> (bool, Option<Away>) {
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
fn dnd(state: Dnd, focusing: bool, enabled: bool, level: impl FnOnce() -> Option<u32>) -> (Dnd, Option<u32>) {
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
    let out = Command::new("dunstctl").arg("get-pause-level").stderr(Stdio::null()).output().ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn set_dunst_level(level: u32) {
    if !spawn_reaped("dunstctl", &["set-pause-level", &level.to_string()]) {
        eprintln!("desk-buddy: dunstctl not found, Do Not Disturb skipped");
    }
}

/// The brand face: 10×10 pixel frames, `#` lit, on the accent chip.
const FACE_HAPPY: [&str; 10] = [
    "..........", "..........", "..##..##..", "..##..##..", "..........", "..........", ".##....##.", "..######..", "..........", "..........",
];
/// The photo face: arched eyes and a smile — on a break.
const FACE_BREAK: [&str; 10] = [
    "..........", "..........", ".###..###.", ".#.#..#.#.", "..........", "..........", "..#....#..", "..######..", "..........", "..........",
];
/// The focus face: no eyes (they are drawn behind the half-cell glasses) and a flat,
/// working mouth a row below the frames, so the two never touch.
const FACE_FOCUS: [&str; 10] = [
    "..........", "..........", "..........", "..........", "..........", "..........", "..........", "..........", "..######..", "..........",
];
const FACE_PAUSED: [&str; 10] = [
    "..........", "..........", "..##..##..", "..##..##..", "..........", "...####...", "..######..", "..######..", "...####...", "..........",
];
const FACE_SLEEP: [&str; 10] = [
    "..........", "..........", "..........", ".###..###.", "..........", "..........", "..........", "...####...", "..........", "..........",
];
const FACE_YAWN1: [&str; 10] = [
    "..........", "..........", "..........", ".###..###.", "..........", "..........", "..######..", "..######..", "..........", "..........",
];
const FACE_YAWN2: [&str; 10] = [
    "..........", "..........", "..........", ".##....##.", "..........", "..######..", ".########.", ".########.", "..######..", "..........",
];
/// The reactions rapid clicking cycles through.
const FACE_TONGUE: [&str; 10] = [
    "..........", "..........", "..##..##..", "..##..##..", "..........", "..........", "..######..", "...####...", "....##....", "..........",
];
const FACE_WINK: [&str; 10] = [
    "..........", "..........", "......##..", "..##..##..", "..........", "..........", "..######..", "...####...", "..........", "..........",
];
const FACE_DIZZY: [&str; 10] = [
    "..........", "..........", ".#.#..#.#.", "..#....#..", ".#.#..#.#.", "..........", "...####...", "...####...", "..........", "..........",
];
/// Queasy: X eyes and a wavy mouth, while the face shivers.
const FACE_QUEASY: [&str; 10] = [
    "..........", "..........", ".#.#..#.#.", "..#....#..", ".#.#..#.#.", "..........", ".##.##.##.", "..........", "..........", "..........",
];
/// Fully stretched over the wordmark: the features spread to the corners and the mouth
/// opens into one wide bar across the whole body.
const FACE_STRETCHED: [&str; 10] = [
    "..........", "..........", ".##....##.", ".##....##.", "..........", "..........", ".########.", ".########.", "..........", "..........",
];
const FACE_GRIN: [&str; 10] = [
    "..........", "..........", "..##..##..", "..##..##..", "..........", "..........", ".########.", ".########.", "..######..", "..........",
];
const FACE_CUTE: [&[&str; 10]; 4] = [&FACE_TONGUE, &FACE_WINK, &FACE_DIZZY, &FACE_GRIN];
/// Clicks within this window of each other count as rapid.
const FACE_STREAK: Duration = Duration::from_millis(900);
/// How long a reaction face holds when the clicking stops.
const FACE_REACTION: Duration = Duration::from_millis(900);
/// Untouched for this long: yawn, then sleep.
const FACE_SLEEP_AFTER: Duration = Duration::from_secs(5);
/// No input for this long and the face starts talking to itself.
const CHAT_AWAY: Duration = Duration::from_secs(60);
/// Input again after having been away: it has something to say about that.
const CHAT_BACK: Duration = Duration::from_secs(5);
/// Idle-chatter milestones: how long away, and what it mutters.
const CHAT_MILESTONES: [(Duration, &str); 3] = [
    (Duration::from_secs(60), "Hello? Anyone there?"),
    (Duration::from_secs(180), "Drink some water."),
    (Duration::from_secs(420), "I napped. Twice."),
];
const STARTUP_LINES: [&str; 3] = ["Reporting for duty.", "Ready when you are.", "Let's get things done."];
const RETURN_LINES: [&str; 3] = ["Getting distracted, hm?", "The tasks missed you.", "Back from the void."];
const FOCUS_LINES: [&str; 3] = ["Let's do it!", "Glasses on. Focus.", "Locked in. Go."];
const BREAK_LINES: [&str; 3] = ["Remember to take a walk.", "Drink some water!", "Stretch. Blink. Breathe."];
const STUCK_LINES: [&str; 3] = ["Mmph!", "It won't budge!", "Pull!"];
const RESCUED_LINES: [&str; 3] = ["Phew!", "It's out!", "Free at last!"];
/// A blink every so often, for this long.
const FACE_BLINK_EVERY: Duration = Duration::from_secs(4);
const FACE_BLINK_FOR: Duration = Duration::from_millis(150);
/// The eat-the-wordmark stunt: the buddy stretches right from its home spot, wide and
/// fat over the text — it just ate it — shouting for help, and only snaps back once it
/// has been clicked free.
const EAT_STRETCH: Duration = Duration::from_millis(900);
const EAT_SHRINK: Duration = Duration::from_millis(900);
/// Sat ignored for this long, it gives up and hops home by itself.
const EAT_STUCK_LIMIT: Duration = Duration::from_secs(45);
/// How many clicks free the wordmark.
const EAT_RESCUE_CLICKS: u32 = 3;

/// What the frame draws: the pixel mask, whether the glasses overlay is on, whether
/// this frame blinks, whether it is asleep (a `z` drifts), how far the buddy has
/// stretched over the text (None = normal size), and — while queasy — the sweat
/// drop's progress down the temple.
#[derive(Debug, PartialEq)]
struct FaceFrame {
    mask: &'static [&'static str; 10],
    glasses: bool,
    blink: bool,
    asleep: bool,
    stretch: Option<f32>,
    queasy: Option<f32>,
}

/// The brand face's memory: clicks, the sleep choreography, and the eating stunt.
struct FaceState {
    /// When it was constructed: blinks are phased against this.
    born: Instant,
    /// When it was last touched (constructed, clicked, or the timer kept it busy).
    last_touched: Instant,
    /// Clicks kept alive by `FACE_STREAK` between them.
    streak: u32,
    /// (index into FACE_CUTE, since) the reaction the clicking started.
    playing: Option<(usize, Instant)>,
    /// The yawn in progress.
    yawning: Option<Instant>,
    /// Yawned and gone to sleep.
    asleep: bool,
    /// The wordmark stunt in progress.
    eating: Option<Eat>,
    /// When the next stunt may start (awake idle only; postponed while busy).
    next_eat: Instant,
    /// What it is saying, and until when the bubble stays up.
    speech: Option<(String, Instant)>,
    /// When the user was last seen going idle, if they are away right now.
    away_since: Option<Instant>,
    /// The next chatter milestone to mutter.
    chat_stage: usize,
    /// Whether the previous frame was a running focus: the "let's do it" line fires on
    /// the rising edge only.
    was_focus: bool,
    /// Same for a running break: the care reminder fires once.
    was_brk: bool,
}

/// The stages of the wordmark stunt.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Eat {
    /// Stretching right over the text, mouth open.
    Stretch(Instant),
    /// Fully stretched, stuck, shouting for help. `clicks` counts the rescue attempts.
    Stuck { clicks: u32, since: Instant },
    /// Snapping back to normal with the wordmark free.
    Shrink(Instant),
}

impl FaceState {
    fn new(now: Instant) -> Self {
        // first stunt a comfortable while after launch; later ones 45–75 s apart
        let jitter = u64::from(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_millis() / 32 % 30);
        let mut face = FaceState {
            born: now,
            last_touched: now,
            streak: 0,
            playing: None,
            yawning: None,
            asleep: false,
            eating: None,
            next_eat: now + Duration::from_secs(45 + jitter),
            speech: None,
            away_since: None,
            chat_stage: 0,
            was_focus: false,
            was_brk: false,
        };
        face.say(pick(&STARTUP_LINES), now, Duration::from_secs(5));
        face
    }

    /// Say something for a while.
    fn say(&mut self, text: String, now: Instant, hold: Duration) {
        self.speech = Some((text, now + hold));
    }

    /// The away/back watcher: mutter at the empty desk, tease on the return. Silence
    /// while the timer runs — the face is working, and the focus has its own notices.
    fn chat_tick(&mut self, idle: Option<Duration>, busy: bool, now: Instant) {
        if self.speech.as_ref().map_or(false, |(_, until)| now >= *until) {
            self.speech = None;
        }
        let Some(idle) = idle else { return };
        if busy {
            self.away_since = None;
            self.chat_stage = 0;
            return;
        }
        if idle >= CHAT_AWAY {
            if self.away_since.is_none() {
                self.away_since = Some(now);
            }
            let away = now.duration_since(self.away_since.unwrap());
            // catch up to the newest passed milestone and mutter only that one
            let mut passed = None;
            while self.chat_stage < CHAT_MILESTONES.len() && away >= CHAT_MILESTONES[self.chat_stage].0 {
                passed = Some(CHAT_MILESTONES[self.chat_stage].1);
                self.chat_stage += 1;
            }
            if let Some(text) = passed {
                self.say(text.into(), now, Duration::from_secs(6));
            }
        } else if idle < CHAT_BACK && self.away_since.take().is_some() {
            self.chat_stage = 0;
            if now.duration_since(self.away_since.unwrap_or(now)) >= CHAT_AWAY {
                self.say(pick(&RETURN_LINES), now, Duration::from_secs(5));
            }
        }
    }

    /// A tap on the face: wake, count the streak, start the next reaction face. If the
    /// face is stuck on the wordmark, clicks are rescue attempts instead —
    /// `EAT_RESCUE_CLICKS` of them pop the wordmark free.
    fn on_click(&mut self, now: Instant) {
        if matches!(self.eating, Some(Eat::Stuck { .. })) {
            let rescued = match self.eating {
                Some(Eat::Stuck { clicks, .. }) => clicks + 1 >= EAT_RESCUE_CLICKS,
                _ => false,
            };
            self.streak = self.streak.wrapping_add(1);
            self.last_touched = now;
            self.asleep = false;
            self.yawning = None;
            self.playing = Some(((self.streak as usize - 1) % FACE_CUTE.len(), now));
            if rescued {
                // clear the reaction so the snap-back plays cleanly
                self.playing = None;
                self.eating = Some(Eat::Shrink(now));
                self.say(pick(&RESCUED_LINES), now, Duration::from_secs(5));
            } else {
                if let Some(Eat::Stuck { clicks, .. }) = self.eating.as_mut() {
                    *clicks += 1;
                }
                // the next reaction face plays in place, as the rescue attempt
                self.playing = Some(((self.streak as usize - 1) % FACE_CUTE.len(), now));
                self.say(pick(&STUCK_LINES), now, Duration::from_millis(1500));
            }
            return;
        }
        self.streak = match self.last_touched {
            t if now.duration_since(t) < FACE_STREAK => self.streak + 1,
            _ => 1,
        };
        self.last_touched = now;
        self.asleep = false;
        self.yawning = None;
        self.eating = None;
        self.playing = Some(((self.streak as usize - 1) % FACE_CUTE.len(), now));
    }

    /// The frame to draw. While a focus runs it wears glasses and stays awake; on a
    /// break it grins with closed eyes; paused it gapes; untouched for five seconds it
    /// yawns and dozes off; rapid clicks cycle the reaction faces; and every minute or
    /// so of quiet it eats the wordmark and spits it back out.
    fn frame(&mut self, focus: bool, brk: bool, paused: bool, now: Instant) -> FaceFrame {
        // expired speech goes away this frame, whatever else is going on — chat_tick
        // is gated during the stunt and could never clear it there
        if self.speech.as_ref().map_or(false, |(_, until)| now >= *until) {
            self.speech = None;
        }
        if let Some((i, since)) = self.playing {
            if now.duration_since(since) < FACE_REACTION {
                // stuck over the wordmark: reactions play in place, stretched
                let stretch = if matches!(self.eating, Some(Eat::Stuck { .. })) { Some(1.0) } else { None };
                return FaceFrame { mask: FACE_CUTE[i], glasses: focus, blink: false, asleep: false, stretch, queasy: None };
            }
            self.playing = None;
        }
        // the timer keeps it busy: no dozing off during a focus or its break, and the
        // stunt waits for a quiet moment
        if focus || brk || paused {
            if self.eating.is_none() {
                self.next_eat = self.next_eat.max(now + Duration::from_secs(30));
            }
        }
        if focus || brk {
            self.last_touched = now;
            self.asleep = false;
            self.yawning = None;
        }
        let since_born = now.duration_since(self.born);
        // no blinking behind the glasses: the rims would cut the closed eyes off
        let blink = !focus
            && since_born.as_millis() % (FACE_BLINK_EVERY.as_millis() + FACE_BLINK_FOR.as_millis()) < FACE_BLINK_FOR.as_millis();
        // a focus starting deserves a word of encouragement; a break starting, a
        // reminder to actually rest
        if focus && !self.was_focus {
            self.say(pick(&FOCUS_LINES), now, Duration::from_secs(5));
        }
        self.was_focus = focus;
        if brk && !self.was_brk {
            self.say(pick(&BREAK_LINES), now, Duration::from_secs(6));
        }
        self.was_brk = brk;
        if focus {
            return FaceFrame { mask: &FACE_FOCUS, glasses: true, blink, asleep: false, stretch: None, queasy: None };
        }
        if brk {
            return FaceFrame { mask: &FACE_BREAK, glasses: false, blink: false, asleep: false, stretch: None, queasy: None };
        }
        if paused {
            return FaceFrame { mask: &FACE_PAUSED, glasses: false, blink: false, asleep: false, stretch: None, queasy: None };
        }
        // the stunt fires on schedule even out of a nap — it wakes the face up — and
        // counts as activity, so the sleep countdown restarts after it
        if self.eating.is_none() && now >= self.next_eat {
            self.eating = Some(Eat::Stretch(now));
            self.asleep = false;
            self.yawning = None;
            self.last_touched = now;
        }
        if self.asleep {
            // no pushing the schedule here: when the stunt comes due it wakes the face
            return FaceFrame { mask: &FACE_SLEEP, glasses: false, blink: false, asleep: true, stretch: None, queasy: None };
        }
        if let Some(y) = self.yawning {
            // two frames of yawn, then straight into the sleeping face
            let since = now.duration_since(y);
            if since >= Duration::from_millis(1200) {
                self.asleep = true;
                return FaceFrame { mask: &FACE_SLEEP, glasses: false, blink: false, asleep: true, stretch: None, queasy: None };
            }
            let mask = if since < Duration::from_millis(600) { &FACE_YAWN1 } else { &FACE_YAWN2 };
            return FaceFrame { mask, glasses: false, blink: false, asleep: false, stretch: None, queasy: None };
        }
        // the doze countdown restarted at the last touch (a click, the timer, the stunt)
        // — and it holds off while the stunt is in flight, so its final frame can land
        if self.eating.is_none() && now.duration_since(self.last_touched) >= FACE_SLEEP_AFTER {
            self.yawning = Some(now);
            return FaceFrame { mask: &FACE_YAWN1, glasses: false, blink: false, asleep: false, stretch: None, queasy: None };
        }
        if let Some(e) = self.eating {
            // smoothstep for the stretch; the snap-back overshoots and springs
            let smooth = |part: f32| {
                let c = part.clamp(0.0, 1.0);
                c * c * (3.0 - 2.0 * c)
            };
            let bounce = |part: f32| {
                let t = part.clamp(0.0, 1.0);
                let (c1, c3) = (1.70158_f32, 2.70158_f32);
                1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
            };
            let (mask, stretch, queasy) = match e {
                Eat::Stretch(start) => {
                    let t = now.duration_since(start);
                    if t < EAT_STRETCH {
                        // chomping: the mouth opens and closes while the body stretches
                        let mask = if (t.as_millis() / 110) % 2 == 0 { &FACE_GRIN } else { &FACE_HAPPY };
                        (mask, Some(smooth(t.as_secs_f32() / EAT_STRETCH.as_secs_f32())), None)
                    } else {
                        // fully stretched over the text: stuck, shouting for help
                        self.eating = Some(Eat::Stuck { clicks: 0, since: now });
                        self.say("HELP ME!".into(), now, Duration::from_secs(4));
                        (&FACE_QUEASY, Some(1.0), Some(0.4))
                    }
                }
                Eat::Stuck { clicks: _, since } => {
                    // stuck: keep shouting, and give up eventually if nobody comes
                    if self.speech.is_none() {
                        self.say("HELP ME!".into(), now, Duration::from_secs(4));
                    }
                    if now.duration_since(since) >= EAT_STUCK_LIMIT {
                        self.eating = Some(Eat::Shrink(now));
                        self.say("Fine, I'll let it go.".into(), now, Duration::from_secs(5));
                        (&FACE_HAPPY, Some(1.0), None)
                    } else {
                        (&FACE_STRETCHED, Some(1.0), Some(0.5))
                    }
                }
                Eat::Shrink(start) => {
                    let t = now.duration_since(start);
                    if t >= EAT_SHRINK {
                        // normal again, the wordmark back where it belongs
                        self.eating = None;
                        self.last_touched = now;
                        self.next_eat = now
                            + Duration::from_secs(45 + u64::from((now.duration_since(self.born).as_millis() / 700 % 30) as u32));
                        (&FACE_HAPPY, None, None)
                    } else {
                        // snapping back, squashing a little past normal and springing up
                        (&FACE_HAPPY, Some(1.0 - bounce(t.as_secs_f32() / EAT_SHRINK.as_secs_f32())), None)
                    }
                }
            };
            return FaceFrame { mask, glasses: false, blink: false, asleep: false, stretch, queasy };
        }
        FaceFrame { mask: &FACE_HAPPY, glasses: false, blink, asleep: false, stretch: None, queasy: None }
    }
}

/// Eye offsets (half-cells) for a pointer `dx`/`dy` away from the face, in logical
/// points: the eyes lead toward the mouse and clamp at the lens edges — they only move
/// when the mouse does.
fn gaze_towards(dx: f32, dy: f32) -> (f32, f32) {
    ((dx / 150.0).clamp(-2.0, 2.0), (dy / 100.0).clamp(-1.5, 1.5))
}

/// Whether the eyes are mid-blink at `ms` since the face was born.
fn eye_blink(ms: u128) -> bool {
    let t = ms % 5200;
    t >= 500 && t < 1000
}

/// A random line, by the clock's low bits.
fn pick(lines: &[&str]) -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_millis();
    lines[(ms as usize) % lines.len()].to_string()
}

/// The `z` over a sleeping face: a proper five-unit Z at the chip's top-right corner,
/// clear of the eyes, drifting two spots with the milliseconds given.
fn paint_z(painter: &egui::Painter, grid: egui::Rect, u: f32, ms: u128, ink: egui::Color32) {
    let ox = if (ms / 700) % 2 == 0 { 14.0 } else { 15.0 };
    let at = |x0: f32, y0: f32, x1: f32, y1: f32| {
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(grid.left() + (ox + x0) * u, grid.top() + y0 * u),
                egui::pos2(grid.left() + (ox + x1) * u, grid.top() + y1 * u),
            ),
            0.0,
            ink,
        );
    };
    at(0.0, 0.0, 4.0, 1.0); // top bar
    at(2.0, 1.0, 3.0, 2.0); // diagonal, upper
    at(1.0, 2.0, 2.0, 3.0); // diagonal, lower
    at(0.0, 3.0, 4.0, 4.0); // bottom bar
}

/// Ten minutes on, rounded up to a whole minute (reminder times are HH:MM).
fn snooze_at(now: chrono::NaiveDateTime) -> chrono::NaiveDateTime {
    use chrono::Timelike;
    let at = now + chrono::Duration::minutes(10);
    let whole = at.with_second(0).unwrap().with_nanosecond(0).unwrap();
    if whole < at { whole + chrono::Duration::minutes(1) } else { whole }
}

fn spawn_reaped(program: &str, args: &[&str]) -> bool {
    match Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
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

const MENU_WIDTH: f32 = 180.0;

/// The tray menu's top-left in points: just below the click, its right edge at the click
/// (tray icons sit at a bar's right end), never off the left edge.
/// shortcut: assumes a bar at the top of the screen; a bottom bar would push the menu off
/// screen — flip it above the click if that setup ever matters.
fn menu_pos((x, y): (i16, i16), pixels_per_point: f32) -> egui::Pos2 {
    let (x, y) = (f32::from(x) / pixels_per_point, f32::from(y) / pixels_per_point);
    egui::pos2((x - MENU_WIDTH).max(0.0), y + 12.0)
}

/// The tray menu's items, worded for what clicking them will do now.
fn menu_labels(visible: bool, state: State) -> [&'static str; 3] {
    let window = if visible { "Hide window" } else { "Show window" };
    let timer = match state {
        State::Idle => "Start timer",
        State::Running => "Pause timer",
        State::Paused => "Resume timer",
    };
    [window, timer, "Quit DeskBuddy"]
}

/// The recap is due once its time has come today, if it wasn't sent today — and only if
/// DeskBuddy was running by then: started later, that day's recap is skipped.
fn recap_due(now: chrono::NaiveDateTime, at: chrono::NaiveTime, last: Option<chrono::NaiveDate>, started: chrono::NaiveDateTime) -> bool {
    let today = now.date();
    last != Some(today) && now.time() >= at && (started.date() < today || started.time() <= at)
}

/// A reminder due more than a minute before the app started fired while it wasn't running.
fn reminder_head(at: Option<chrono::NaiveDateTime>, started: chrono::NaiveDateTime) -> &'static str {
    match at {
        Some(at) if at < started - chrono::Duration::minutes(1) => "Missed reminder",
        _ => "Reminder",
    }
}

/// Chime for events from `tick` only: there a phase ran out on its own. Skip, Reset and
/// Quit end phases through other calls, and the user who pressed them needs no sound.
fn chime_due(ticked: &[Event]) -> bool {
    ticked.iter().any(|e| matches!(e, Event::FocusEnded { .. } | Event::BreakEnded(_)))
}

/// (title, body) for the notification that a focus phase ended into the break `next`.
fn focus_ended_text(skipped: bool, next: Phase, break_minutes: u64, rounds: u32) -> (String, String) {
    let title = if skipped { "Focus skipped" } else { "Focus complete" }.to_string();
    let body = match next {
        Phase::LongBreak => format!("{rounds} rounds done · long break · {break_minutes} min"),
        _ => format!("short break · {break_minutes} min"),
    };
    (title, body)
}

fn break_over_text(round: u32, rounds: u32) -> String {
    format!("round {round} of {rounds} · press Start")
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        static FRAMES: AtomicU64 = AtomicU64::new(0);
        if std::env::var_os("DBG_FRAMES").is_some() {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() % 100000;
            if FRAMES.fetch_add(1, Ordering::Relaxed) % 30 == 0 {
                eprintln!("frame {} t={} visible={}", FRAMES.load(Ordering::Relaxed), t, self.visible);
            }
        }
        // first frame: publish the context so the tray thread can wake us
        if self.shared.ctx.lock().unwrap().is_none() {
            *self.shared.ctx.lock().unwrap() = Some(ctx.clone());
        }
        // the heartbeat's X11 ground truth wins over bookkeeping: the window can be
        // mapped by anyone, and the tray menu's Show/Hide label and the face
        // animation have to follow what is actually on screen
        self.visible = self.shared.mapped.load(Ordering::Relaxed);
        self.tray_menu(ctx);
        if self.shared.quit.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if self.shared.toggle.swap(false, Ordering::Relaxed) {
            self.visible = !self.visible;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(self.visible));
        }
        // window X button hides instead of quitting (the sidebar's Quit actually quits)
        if !self.shared.quit.load(Ordering::Relaxed) && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide(ctx);
        }
        // Space acts like the tray's right-click, except while typing. Consumed, so a
        // focused button (Start, after a click) doesn't take it too and undo the toggle.
        let typing = ctx.wants_keyboard_input();
        if !typing && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space)) {
            self.shared.start_pause.store(true, Ordering::Relaxed);
        }
        // Esc closes the innermost open popup, else hides
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) && !self.tasks_tab.escape() {
            self.hide(ctx);
        }

        // the clock: whatever passed since the last frame
        let now = Instant::now();
        let mut events = self.pomo.tick(now - self.last_tick);
        self.last_tick = now;
        if chime_due(&events) {
            self.chime();
        }
        self.reminders(ctx);
        if self.shared.start_pause.swap(false, Ordering::Relaxed) {
            events.extend(match self.pomo.state() {
                State::Idle => self.pomo.start(),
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

        let colors = self.status_colors();
        let v = ctx.style().visuals.clone();
        let bg = self.palette.map(|p| p.bg).unwrap_or(v.window_fill);
        ui::backdrop::paint(ctx, bg, ui::backdrop::shade_of(bg, v.dark_mode));
        // the sidebar: a slightly recessed sheet over the background, a hairline at its edge
        let side_fill = if ctx.style().visuals.dark_mode { egui::Color32::from_black_alpha(45) } else { ui::white(90) };
        let side = egui::Frame::none()
            .fill(side_fill)
            .stroke(egui::Stroke::new(1.0_f32, ui::surface(&ctx.style().visuals).1))
            .inner_margin(egui::Margin::symmetric(10.0, 0.0));
        egui::SidePanel::left("sidebar").resizable(false).exact_width(170.0).frame(side).show(ctx, |ui| self.sidebar(ui));
        let central = egui::Frame::none().inner_margin(16.0);
        egui::CentralPanel::default().frame(central).show(ctx, |ui| match self.tab {
            Tab::Stats => self.stats_tab.show(ui, &self.db, tasks::today()),
            Tab::Theme => {
                if let Some(c) = self.theme.show(ui, &self.db, colors) {
                    self.palette = Palette::from_colors(&c);
                    if let Some(p) = self.palette {
                        ui::apply_palette(ctx, &p);
                    }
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
                self.pomodoro_tab.show(ui, &mut self.pomo, &self.db, &self.palette, stats, &mut events)
            }
            Tab::Tasks => self.tasks_tab.show(ctx, ui, &self.db, tasks::today(), colors, self.db_error.as_deref()),
        });
        self.handle(events);
        self.reminder_actions();
        self.away_check();
        self.do_not_disturb();

        // keep frames coming: a running phase ticks the clock (hidden or not), an
        // away-paused one keeps watch for the user's return, and otherwise the brand
        // face blinks and yawns on its own schedule. Frames also drive sync_visible,
        // so they can never stop entirely.
        if self.pomo.state() == State::Running {
            // a visible window animates the ring AND the face's mouse-following eyes
            if self.visible {
                ctx.request_repaint_after(Duration::from_millis(33));
            } else {
                ctx.request_repaint_after(frame_delay(false, self.pomo.remaining()));
            }
        } else if self.away_paused {
            ctx.request_repaint_after(Duration::from_secs(1));
        } else if self.face.eating.is_some() || self.visible {
            // the stunt and the face animations need ~30 fps to read as smooth
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // a focus phase cut short by quitting is logged like any other abandoned one
        let events = self.pomo.reset();
        self.handle(events);
        self.do_not_disturb();
    }
}

/// Fixed size, so tiling window managers float it: xmonad, i3, dwm and sway float a
/// window whose min and max size are equal; the dialog type covers i3, KDE, GNOME, Hyprland.
fn viewport(show: bool) -> egui::ViewportBuilder {
    let size = [960.0, 600.0];
    egui::ViewportBuilder::default()
        .with_inner_size(size)
        .with_min_inner_size(size)
        .with_max_inner_size(size)
        .with_resizable(false)
        .with_window_type(egui::X11WindowType::Dialog)
        .with_title("DeskBuddy")
        .with_visible(show)
}

fn main() -> Result<(), String> {
    let show = std::env::args().any(|a| a == "--show");
    let shared = Arc::new(Shared {
        toggle: AtomicBool::new(false),
        start_pause: AtomicBool::new(false),
        quit: AtomicBool::new(false),
        menu_at: Mutex::new(None),
        reminder_actions: Mutex::new(Vec::new()),
        phase: AtomicU8::new(tray::IDLE),
        ctx: Mutex::new(None),
        mapped: AtomicBool::new(false),
        xwin_pos: Mutex::new(None),
        pointer_pos: Mutex::new(None),
    });
    // heartbeat: a self-contained X11 watcher that wakes the UI at ~30 fps while the
    // window is mapped. Repaint timers (request_repaint_after) don't reliably fire for
    // this window — mouse input inside it was the only thing animating the face — so
    // the wake-ups must come from a thread. It also publishes the map state, the
    // window's root position and the pointer position for the mouse-following eyes.
    {
        let heartbeat = Arc::clone(&shared);
        std::thread::spawn(move || {
            let Ok((conn, screen)) = x11rb::connect(None) else { return };
            let root = x11rb::connection::Connection::setup(&conn).roots[screen].root;
            use x11rb::protocol::xproto::{self, ConnectionExt};
            let named = |w: &u32| -> bool {
                let title = |prop: xproto::Atom, kind: xproto::Atom| -> Option<Vec<u8>> {
                    let cookie = conn.get_property(false, *w, prop, kind, 0, 64).ok()?;
                    cookie.reply().ok().map(|p| p.value)
                };
                let atom = |name: &[u8]| -> Option<u32> {
                    let cookie = conn.intern_atom(false, name).ok()?;
                    cookie.reply().ok().map(|a| a.atom)
                };
                // both title properties: modern toolkits only set _NET_WM_NAME (UTF8_STRING)
                let (Some(utf8), Some(net_wm_name)) = (atom(b"UTF8_STRING"), atom(b"_NET_WM_NAME")) else {
                    return false;
                };
                title(net_wm_name, utf8)
                    .or_else(|| title(xproto::AtomEnum::WM_NAME.into(), xproto::AtomEnum::STRING.into()))
                    .as_deref()
                    == Some(b"DeskBuddy".as_slice())
            };
            let mut xwin: Option<xproto::Window> = None;
            let mut checked = Instant::now() - Duration::from_secs(10);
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
                            xwin = tree.children.into_iter().find(|w| named(w));
                        }
                    }
                }
                let Some(w) = xwin else { continue };
                let mapped = conn
                    .get_window_attributes(w)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .map(|a| a.map_state == xproto::MapState::VIEWABLE)
                    .unwrap_or(false);
                heartbeat.mapped.store(mapped, Ordering::Relaxed);
                if !mapped {
                    continue;
                }
                if let Some(pos) = conn.translate_coordinates(w, root, 0, 0).ok().and_then(|c| c.reply().ok()) {
                    *heartbeat.xwin_pos.lock().unwrap() = Some((i32::from(pos.dst_x), i32::from(pos.dst_y)));
                }
                if let Some(p) = conn.query_pointer(root).ok().and_then(|c| c.reply().ok()) {
                    *heartbeat.pointer_pos.lock().unwrap() = Some((f32::from(p.root_x), f32::from(p.root_y)));
                }
                if let Some(ctx) = heartbeat.ctx.lock().unwrap().as_ref() {
                    ctx.request_repaint();
                }
            }
        });
    }
    tray::start(shared.clone());
    let native = eframe::NativeOptions { viewport: viewport(show), centered: true, ..Default::default() };
    eframe::run_native(
        "desk-buddy",
        native,
        Box::new(move |cc| {
            let app = App::new(shared.clone(), show).map_err(|e| Box::<dyn std::error::Error + Send + Sync>::from(e))?;
            ui::apply_style(&cc.egui_ctx);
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

    #[test]
    fn a_finished_focus_announces_the_break_that_follows() {
        assert_eq!(
            focus_ended_text(false, Phase::ShortBreak, 5, 4),
            ("Focus complete".to_string(), "short break · 5 min".to_string())
        );
        assert_eq!(
            focus_ended_text(true, Phase::LongBreak, 15, 4),
            ("Focus skipped".to_string(), "4 rounds done · long break · 15 min".to_string())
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
        assert_eq!(menu_labels(true, State::Idle), ["Hide window", "Start timer", "Quit DeskBuddy"]);
        assert_eq!(menu_labels(false, State::Running), ["Show window", "Pause timer", "Quit DeskBuddy"]);
        assert_eq!(menu_labels(false, State::Paused)[1], "Resume timer");
    }

    #[test]
    fn the_face_reacts_to_clicks_yawns_and_sleeps() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut f = FaceState::new(at(0));
        // awake and happy by default, with the occasional blink
        let frame = f.frame(false, false, false, at(100));
        assert_eq!(frame.mask, &FACE_HAPPY);
        // each rapid click starts the next reaction face
        f.on_click(at(200));
        assert_eq!(f.frame(false, false, false, at(300)).mask, FACE_CUTE[0]);
        f.on_click(at(500));
        assert_eq!(f.frame(false, false, false, at(600)).mask, FACE_CUTE[1]);
        // clicking stops: the reaction holds, then the face is itself again
        assert_eq!(f.frame(false, false, false, at(1200)).mask, FACE_CUTE[1]);
        assert_eq!(f.frame(false, false, false, at(1500)).mask, &FACE_HAPPY);
        // five untouched seconds: a yawn, then out like a light
        let frame = f.frame(false, false, false, at(6500));
        assert_eq!(frame.mask, &FACE_YAWN1);
        let _ = f.frame(false, false, false, at(7200));
        let frame = f.frame(false, false, false, at(7800));
        assert_eq!(frame.mask, &FACE_SLEEP);
        assert!(frame.asleep);
        // a click wakes it, and the streak starts over
        f.on_click(at(7900));
        let frame = f.frame(false, false, false, at(7950));
        assert_eq!(frame.mask, FACE_CUTE[0]);
        // a running focus: glasses on and awake, even mid-doze; a break is the photo face
        f.playing = None;
        f.yawning = Some(at(8000));
        f.asleep = true;
        let frame = f.frame(true, false, false, at(8100));
        assert_eq!((frame.mask, frame.glasses, frame.asleep), (&FACE_FOCUS, true, false));
        assert_eq!(f.frame(false, true, false, at(8200)).mask, &FACE_BREAK);
        // paused gapes; the focus glasses pair with the blink transform's closed eyes
        assert_eq!(f.frame(false, false, true, at(8300)).mask, &FACE_PAUSED);
        // four rapid clicks land on the last reaction; the fifth wraps around
        let mut f = FaceState::new(at(0));
        f.on_click(at(0));
        f.on_click(at(100));
        f.on_click(at(200));
        f.on_click(at(300));
        assert_eq!(f.frame(false, false, false, at(400)).mask, FACE_CUTE[3], "the fourth click");
        f.on_click(at(500));
        assert_eq!(f.frame(false, false, false, at(600)).mask, FACE_CUTE[0], "the reactions cycle");
        // the z drifts between two spots
        assert_eq!(f.frame(false, false, false, at(6500)).asleep, false, "still yawning here");
    }

    #[test]
    fn the_buddy_stretches_over_the_wordmark_and_needs_rescuing() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut f = FaceState::new(at(0));
        f.next_eat = at(5000);
        // the schedule hits while it is dozing: the yawn yields to the lunge
        let frame = f.frame(false, false, false, at(5100));
        assert_eq!(frame.mask, &FACE_GRIN);
        assert_eq!(frame.stretch, Some(0.0), "the stretch starts");
        let frame = f.frame(false, false, false, at(5400));
        let early = frame.stretch.expect("stretching");
        assert!(0.0 < early && early < 0.5, "mid-stretch at {early}");
        // landed: fully stretched over the wordmark, shouting for help
        let frame = f.frame(false, false, false, at(6100));
        assert_eq!(frame.stretch, Some(1.0));
        assert_eq!(frame.mask, &FACE_QUEASY);
        assert!(f.speech.as_ref().is_some_and(|(s, _)| s == "HELP ME!"), "shouting");
        // left alone it keeps shouting
        let _ = f.frame(false, false, false, at(10000));
        assert!(f.speech.as_ref().is_some_and(|(s, _)| s == "HELP ME!"), "still shouting");
        // three clicks pop the wordmark free; the first two only get stuck lines
        f.on_click(at(10100));
        assert!(f.speech.as_ref().is_some_and(|(s, _)| s != "HELP ME!"), "a stuck line");
        f.on_click(at(10200));
        let frame = f.frame(false, false, false, at(10250));
        assert_eq!(frame.stretch, Some(1.0), "still stuck after two clicks");
        f.on_click(at(10300));
        let frame = f.frame(false, false, false, at(10400));
        let shrink = frame.stretch.expect("snapping back");
        assert!(shrink < 1.0, "snapping back at {shrink}");
        // landed back: wordmark restored, home spot, relieved
        let frame = f.frame(false, false, false, at(11200));
        assert_eq!(frame.stretch, None);
        assert_eq!(frame.mask, &FACE_HAPPY);
        assert!(f.speech.as_ref().is_some_and(|(s, _)| s != "HELP ME!"), "relieved");
        // a click mid-lunge cancels the whole stunt outright
        f.next_eat = at(20000);
        let _ = f.frame(false, false, false, at(20100));
        f.on_click(at(20200));
        assert_eq!(f.frame(false, false, false, at(20250)).stretch, None);
        // and it never fires while the timer is busy
        f.next_eat = at(30000);
        let _ = f.frame(true, false, false, at(30500));
        assert!(f.eating.is_none(), "no stunt during a focus");
        // it even wakes the sleeper up to do it
        let mut f = FaceState::new(at(0));
        f.next_eat = at(3000);
        f.asleep = true;
        let frame = f.frame(false, false, false, at(3200));
        assert!(!frame.asleep, "the stunt wakes it");
        assert_eq!(frame.stretch, Some(0.0));
        // a focus starting gets a word of encouragement — said once, not on every frame
        let mut f = FaceState::new(at(0));
        f.speech = None;
        let _ = f.frame(true, false, false, at(100));
        assert!(f.speech.is_some(), "glasses on, a line is said");
        f.speech = None;
        let _ = f.frame(true, false, false, at(300));
        assert!(f.speech.is_none(), "no re-saying while the focus runs");
        // a break starting gets a care reminder — also once
        let mut f = FaceState::new(at(0));
        f.speech = None;
        let _ = f.frame(false, true, false, at(100));
        assert!(f.speech.is_some(), "break start, a care line is said");
        f.speech = None;
        let _ = f.frame(false, true, false, at(300));
        assert!(f.speech.is_none(), "no re-saying while the break runs");
        // ignored for 45 s: it gives up and hops home by itself
        let mut f = FaceState::new(at(0));
        f.next_eat = at(5000);
        f.frame(false, false, false, at(5100));
        f.frame(false, false, false, at(6100));
        let frame = f.frame(false, false, false, at(6100 + 46_500));
        assert_eq!(frame.stretch, Some(1.0), "the snap-back starts");
        let frame = f.frame(false, false, false, at(6100 + 46_900));
        let given_up = frame.stretch.expect("snapping back");
        assert!(given_up < 1.0, "gave up and is snapping back at {given_up}");
    }

    #[test]
    fn the_gaze_follows_the_pointer_and_the_eyes_blink() {
        // the eyes lead toward the mouse, clamped at the lens edges
        assert_eq!(gaze_towards(0.0, 0.0), (0.0, 0.0));
        assert_eq!(gaze_towards(300.0, 0.0), (2.0, 0.0), "far right");
        assert_eq!(gaze_towards(-300.0, 0.0), (-2.0, 0.0), "far left");
        assert_eq!(gaze_towards(75.0, 50.0), (0.5, 0.5), "partway");
        assert_eq!(gaze_towards(0.0, -200.0), (0.0, -1.5), "far up");
        // blinks: a 500 ms window every 5.2 s
        assert!(eye_blink(700));
        assert!(!eye_blink(300));
        assert!(!eye_blink(1200));
    }

    #[test]
    fn the_face_chatters_when_left_alone_and_teases_on_return() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut f = FaceState::new(at(0));
        assert!(f.speech.is_some(), "a greeting on startup");
        // at the desk: nothing to say
        f.chat_tick(Some(Duration::from_secs(10)), false, at(11_000));
        // away: the watcher arms, no line has passed yet
        f.chat_tick(Some(Duration::from_secs(61)), false, at(62_000));
        assert!(f.away_since.is_some());
        assert_eq!(f.chat_stage, 0);
        // past the first milestone: it mutters
        f.chat_tick(Some(Duration::from_secs(125)), false, at(126_000));
        assert_eq!(f.chat_stage, 1);
        assert!(f.speech.is_some());
        // two milestones passed in one gap: only the newest is said
        f.chat_tick(Some(Duration::from_secs(500)), false, at(501_000));
        assert_eq!(f.chat_stage, 3);
        // back at the desk after real absence: a tease, and the watcher resets
        f.chat_tick(Some(Duration::from_secs(2)), false, at(502_000));
        assert!(f.away_since.is_none() && f.chat_stage == 0);
        assert!(f.speech.is_some(), "it said something about the return");
        // a running focus silences the chit-chat
        f.chat_tick(Some(Duration::from_secs(70)), true, at(510_000));
        assert!(f.away_since.is_none());
    }

    #[test]
    fn away_pauses_a_focus_and_greets_the_return() {
        let away = Duration::from_secs(400);
        // idle past AWAY during a focus: pause
        assert_eq!(away_action(false, true, Some(away)), (true, Some(Away::Pause)));
        // still away at the paused focus: keep waiting quietly
        assert_eq!(away_action(true, false, Some(away)), (true, None));
        // back — input within a minute: one welcome, and the episode ends
        assert_eq!(away_action(true, false, Some(Duration::from_secs(2))), (false, Some(Away::Greet)));
        assert_eq!(away_action(false, false, Some(Duration::from_secs(2))), (false, None));
        // present at a running focus, or no idle reading at all: nothing
        assert_eq!(away_action(false, true, Some(Duration::from_secs(2))), (false, None));
        assert_eq!(away_action(false, true, None), (false, None));
        assert_eq!(away_action(true, false, None), (true, None));
    }

    #[test]
    fn do_not_disturb_pauses_dunst_only_if_nobody_else_had() {
        // a focus starts, dunst unpaused: pause it, and own that
        assert_eq!(dnd(Dnd::Off, true, true, || Some(0)), (Dnd::Ours, Some(DND_LEVEL)));
        // the user had paused dunst: leave it, and don't ask again this focus
        assert_eq!(dnd(Dnd::Off, true, true, || Some(100)), (Dnd::Skip, None));
        assert_eq!(dnd(Dnd::Off, true, true, || None), (Dnd::Skip, None), "no dunstctl");
        assert_eq!(dnd(Dnd::Off, true, false, || unreachable!()), (Dnd::Skip, None), "setting off");
        assert_eq!(dnd(Dnd::Ours, true, true, || unreachable!()), (Dnd::Ours, None), "already paused");
        // the focus ends: restore only what we changed
        assert_eq!(dnd(Dnd::Ours, false, true, || unreachable!()), (Dnd::Off, Some(0)));
        assert_eq!(dnd(Dnd::Skip, false, true, || unreachable!()), (Dnd::Off, None));
        assert_eq!(dnd(Dnd::Off, false, true, || unreachable!()), (Dnd::Off, None));
    }

    #[test]
    fn a_snooze_lands_ten_minutes_on_rounded_up_to_the_minute() {
        let at = |s| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").unwrap();
        assert_eq!(snooze_at(at("2026-12-05T15:45:00")), at("2026-12-05T15:55:00"));
        assert_eq!(snooze_at(at("2026-12-05T15:45:20")), at("2026-12-05T15:56:00"));
        assert_eq!(snooze_at(at("2026-12-05T23:55:30")), at("2026-12-06T00:06:00"));
    }

    #[test]
    fn the_recap_comes_once_a_day_at_its_time_while_running() {
        let at = |s| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").unwrap();
        let nine = chrono::NaiveTime::from_hms_opt(21, 0, 0).unwrap();
        let morning = at("2026-12-05T08:00");
        assert!(!recap_due(at("2026-12-05T20:59"), nine, None, morning), "not yet");
        assert!(recap_due(at("2026-12-05T21:00"), nine, None, morning));
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 5);
        assert!(!recap_due(at("2026-12-05T21:30"), nine, today, morning), "already sent today");
        assert!(!recap_due(at("2026-12-05T22:10"), nine, None, at("2026-12-05T22:00")), "started after it: skipped");
        assert!(recap_due(at("2026-12-06T21:00"), nine, today, at("2026-12-05T22:00")), "next day it comes");
    }

    #[test]
    fn a_reminder_due_before_startup_is_announced_as_missed() {
        let t = |s: &str| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").unwrap();
        let started = t("2026-12-05T09:00");
        assert_eq!(reminder_head(Some(t("2026-12-05T08:30")), started), "Missed reminder");
        // due in the minute the app started: on time, not missed
        assert_eq!(reminder_head(Some(t("2026-12-05T09:00")), started), "Reminder");
        assert_eq!(reminder_head(Some(t("2026-12-05T10:00")), started), "Reminder");
    }

    #[test]
    fn the_ring_on_screen_redraws_smoothly_else_on_each_new_second() {
        let ms = Duration::from_millis;
        assert_eq!(frame_delay(true, ms(12_400)), ms(33), "visible ring: ~30 fps");
        // the clock shows whole seconds: 12.4 s left reads 12 until 0.4 s from now
        assert_eq!(frame_delay(false, ms(12_400)), ms(405));
        assert_eq!(frame_delay(false, ms(12_000)), ms(1_000));
    }

    #[test]
    fn only_a_phase_that_runs_out_chimes() {
        let short = Duration::from_secs(10);
        let mut pomo = Pomodoro::new(Settings { focus: short, short, long: short, rounds: 4 });
        assert!(!chime_due(&pomo.start()), "a phase starting is silent");
        assert!(!chime_due(&pomo.tick(Duration::from_secs(5))), "mid-phase is silent");
        assert!(chime_due(&pomo.tick(Duration::from_secs(5))), "focus ran out");
        assert!(chime_due(&pomo.tick(Duration::from_secs(10))), "break ran out");
    }

    #[test]
    fn the_window_has_a_fixed_size_and_is_a_dialog() {
        let v = viewport(false);
        let size = Some(egui::vec2(960.0, 600.0));
        assert_eq!((v.inner_size, v.min_inner_size, v.max_inner_size), (size, size, size));
        assert_eq!(v.resizable, Some(false));
        assert_eq!(v.window_type, Some(egui::X11WindowType::Dialog));
    }
}
