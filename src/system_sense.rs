//! Desktop and system sensor feed for the Buddy engine: a small edge-triggered poller
//! over local Linux signals — AC power, battery level, suspend wakeups, the wallpaper
//! state file, the desktop colour scheme, Do Not Disturb, aggregate CPU load and the
//! network state. Each signal is reported once per transition as a
//! [`BuddySystemEvent`], never repeated while it stays stable.
//!
//! # Privacy
//!
//! This module reads no keystrokes, no window lists and no browsing data. Its entire
//! sensory input is file contents under `/sys` and `/proc`, the modification time of
//! one wallpaper state file, and the stdout of two desktop commands (`dunstctl`,
//! `gsettings`). Nothing is logged or persisted.
//!
//! # Shape
//!
//! Parsing and edge-transition decisions are pure functions over plain values (file
//! contents, tick counters, timestamps), so unit tests drive every rule with fixture
//! strings and hand-built [`SensorSample`]s. The real readers at the bottom of the
//! file are thin: a missing file or binary simply yields `None` and produces no
//! events.
//!
//! Run it on a background thread — never the UI thread — ticking every few seconds
//! (see [`MIN_POLL_INTERVAL`]):
//!
//! ```text
//! let mut sense = SystemSense::new(Some(state_dir.join("current")));
//! loop {
//!     for event in sense.poll(sense.read_sample()) {
//!         // forward into BuddyEngine::apply_system_event(event)
//!     }
//!     std::thread::sleep(MIN_POLL_INTERVAL);
//! }
//! ```

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

/// Two processed polls closer together than this are throttled to no events. The feed
/// is meant for a background thread ticking every few seconds (the spec asks for
/// >= 2–5 s); a busy loop must not spin the sysfs reads and command spawns.
pub const MIN_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// A CPU verdict spans at least this long: usage must hold across samples >= 5 s
/// apart (spec §1) before `HighCpuLoad` may fire.
pub const CPU_WINDOW: Duration = Duration::from_secs(5);

/// `gsettings` is a subprocess spawn per query — poll the colour scheme at most this
/// often, much slower than the cheap file reads.
pub const COLOR_SCHEME_INTERVAL: Duration = Duration::from_secs(30);

/// `BatteryLow` fires at or below this percentage while the battery is discharging.
const BATTERY_LOW_PERCENT: u8 = 15;

/// `HighCpuLoad` fires at or above this usage over a full [`CPU_WINDOW`].
const CPU_HIGH_PERCENT: u8 = 85;

/// Wall-clock jump (seconds) over which a suspend wake is suspected.
const WAKE_WALL_JUMP_SECS: i64 = 60;

/// Wall-vs-monotonic disagreement (seconds) still tolerated as clock drift (NTP) when
/// deciding a wake happened; beyond that the wall clock ran far ahead of the
/// monotonic one, which only suspend (CLOCK_MONOTONIC stops) explains.
const WAKE_MONO_SLACK_SECS: i64 = 5;

const POWER_SUPPLY_DIR: &str = "/sys/class/power_supply";
const NET_CLASS_DIR: &str = "/sys/class/net";
const PROC_STAT_PATH: &str = "/proc/stat";
const AC_PREFIX: &str = "AC";
const BAT_PREFIX: &str = "BAT";
const LOOPBACK_IFACE: &str = "lo";

/// One edge-triggered desktop/system signal for the Buddy engine
/// (backend-requirements.md §1). Each variant fires only on a transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuddySystemEvent {
    /// The machine switched to external power.
    PowerPlugged,
    /// The discharging battery reached a low percentage (see [`BATTERY_LOW_PERCENT`]).
    BatteryLow(u8),
    /// The wall clock jumped far past the monotonic clock: the machine slept.
    WokeFromSuspend,
    /// The wallpaper state file's mtime moved. Emitted unconditionally — whether the
    /// change was DeskBuddy's own is decided at wiring time.
    ExternalWallpaperChanged,
    /// The desktop colour scheme flipped between dark and light.
    DesktopColorSchemeChanged { dark: bool },
    /// dunst's Do Not Disturb was toggled externally.
    SystemDndChanged(bool),
    /// Aggregate CPU usage held high across a full [`CPU_WINDOW`].
    HighCpuLoad(u8),
    /// A non-loopback interface went down, or came back up.
    NetworkStateChanged { online: bool },
}

/// One battery glance: percentage left and whether it is draining right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryReading {
    /// Remaining capacity, 0–100.
    pub capacity_pct: u8,
    /// The kernel reports status `Discharging`.
    pub discharging: bool,
}

/// Everything one poll cycle observed. The real feed comes from
/// [`SystemSense::read_sample`]; tests build these by hand to drive edge transitions
/// deterministically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SensorSample {
    /// Monotonic clock reading for this cycle (`Instant::now()`).
    pub now_mono: Instant,
    /// Wall-clock reading for this cycle (`chrono::Local::now().naive_local()`).
    pub now_wall: chrono::NaiveDateTime,
    /// AC adapter present and powered (`online` file, battery status as fallback);
    /// `None` when the machine has no readable power-supply info.
    pub power_online: Option<bool>,
    /// Battery glance; `None` on machines without a readable battery.
    pub battery: Option<BatteryReading>,
    /// Aggregate CPU tick counters from `/proc/stat`'s `cpu` line: (idle, total).
    pub cpu: Option<(u64, u64)>,
    /// Whether a non-loopback interface reports `up`; `None` when unknown.
    pub net_online: Option<bool>,
    /// Whether dunst is paused (`dunstctl is-paused`); `None` when dunstctl is absent
    /// or its output unusable — a missing desktop feature must not invent events.
    pub dunst_paused: Option<bool>,
    /// Modification time of the wallpaper state file; `None` when absent this cycle.
    pub wallpaper_mtime: Option<SystemTime>,
    /// Desktop colour scheme is dark; `None` when it was not this cycle's turn to
    /// query `gsettings` (see [`COLOR_SCHEME_INTERVAL`]) or the query failed.
    pub color_scheme_dark: Option<bool>,
}

/// Edge-triggered poller state. Holds the last-seen values of every sensor; feed it
/// one [`SensorSample`] per cycle with [`poll`](SystemSense::poll) and forward the
/// returned events. Nothing here touches the machine — I/O lives in the readers and
/// in [`SystemSense::read_sample`].
#[derive(Debug)]
pub struct SystemSense {
    wallpaper_state_file: Option<PathBuf>,
    last_poll: Option<Instant>,
    last_mono: Option<Instant>,
    last_wall: Option<chrono::NaiveDateTime>,
    power_plugged: Option<bool>,
    battery_low_fired: bool,
    cpu_window: Option<((u64, u64), Instant)>,
    cpu_high: bool,
    net_online: Option<bool>,
    wallpaper_mtime: Option<SystemTime>,
    dunst_paused: Option<bool>,
    scheme_dark: Option<bool>,
    scheme_checked: Option<Instant>,
}

impl SystemSense {
    /// A poller with empty state. `wallpaper_state_file` is the file whose mtime
    /// tracks the current wallpaper (`engine::state::state_dir().join("current")` in
    /// the app); `None` disables the wallpaper sensor.
    pub fn new(wallpaper_state_file: Option<PathBuf>) -> Self {
        Self {
            wallpaper_state_file,
            last_poll: None,
            last_mono: None,
            last_wall: None,
            power_plugged: None,
            battery_low_fired: false,
            cpu_window: None,
            cpu_high: false,
            net_online: None,
            wallpaper_mtime: None,
            dunst_paused: None,
            scheme_dark: None,
            scheme_checked: None,
        }
    }

    /// Reads every sensor once and builds the [`SensorSample`] to feed
    /// [`poll`](SystemSense::poll): file reads under `/sys` and `/proc`, the wallpaper
    /// state file's mtime, and `dunstctl`/`gsettings` spawns (the colour-scheme spawn
    /// only when [`COLOR_SCHEME_INTERVAL`] has passed since the last check). Anything
    /// missing or unreadable comes back as `None`. This does real I/O — keep it off
    /// the UI thread.
    pub fn read_sample(&self) -> SensorSample {
        let scheme_due = self
            .scheme_checked
            .is_none_or(|at| at.elapsed() >= COLOR_SCHEME_INTERVAL);
        SensorSample {
            now_mono: Instant::now(),
            now_wall: chrono::Local::now().naive_local(),
            power_online: read_power_online(),
            battery: read_battery(),
            cpu: read_cpu_ticks(),
            net_online: read_network_online(),
            dunst_paused: read_dunst_paused(),
            wallpaper_mtime: self
                .wallpaper_state_file
                .as_deref()
                .and_then(read_wallpaper_mtime),
            color_scheme_dark: if scheme_due {
                read_color_scheme_dark()
            } else {
                None
            },
        }
    }

    /// Processes one cycle's observations and returns the transitions that happened.
    /// Calls closer together than [`MIN_POLL_INTERVAL`] (by `sample.now_mono`) are
    /// dropped whole — no events, no state change.
    ///
    /// First observations set the baseline silently, except [`BuddySystemEvent::BatteryLow`]:
    /// starting already-low while discharging is a condition worth one alarm, not a
    /// silence. [`BuddySystemEvent::ExternalWallpaperChanged`] is emitted on any mtime
    /// move, including DeskBuddy's own — filtering happens at wiring time.
    #[must_use]
    pub fn poll(&mut self, sample: SensorSample) -> Vec<BuddySystemEvent> {
        if let Some(last) = self.last_poll {
            if sample.now_mono.saturating_duration_since(last) < MIN_POLL_INTERVAL {
                return Vec::new();
            }
        }
        self.last_poll = Some(sample.now_mono);

        let mut events = Vec::new();
        self.track_suspend(&sample, &mut events);
        self.track_power(&sample, &mut events);
        self.track_battery(&sample, &mut events);
        self.track_cpu(&sample, &mut events);
        self.track_network(&sample, &mut events);
        self.track_wallpaper(&sample, &mut events);
        self.track_dnd(&sample, &mut events);
        self.track_color_scheme(&sample, &mut events);
        events
    }

    /// The wall clock jumping far past the monotonic one while the process only ticked
    /// briefly means the machine slept in between.
    fn track_suspend(&mut self, sample: &SensorSample, events: &mut Vec<BuddySystemEvent>) {
        if let Some((mono, wall)) = self.last_mono.zip(self.last_wall) {
            let wall_jump = sample.now_wall.signed_duration_since(wall).num_seconds();
            let mono_elapsed = sample.now_mono.saturating_duration_since(mono);
            if is_wake(wall_jump, mono_elapsed.as_secs() as i64) {
                events.push(BuddySystemEvent::WokeFromSuspend);
            }
        }
        self.last_mono = Some(sample.now_mono);
        self.last_wall = Some(sample.now_wall);
    }

    fn track_power(&mut self, sample: &SensorSample, events: &mut Vec<BuddySystemEvent>) {
        if let (Some(prev), Some(on)) = (self.power_plugged, sample.power_online) {
            if on && !prev {
                events.push(BuddySystemEvent::PowerPlugged);
            }
        }
        if sample.power_online.is_some() {
            self.power_plugged = sample.power_online;
        }
    }

    fn track_battery(&mut self, sample: &SensorSample, events: &mut Vec<BuddySystemEvent>) {
        let Some(battery) = sample.battery else {
            return;
        };
        let low = battery.discharging && battery.capacity_pct <= BATTERY_LOW_PERCENT;
        if low && !self.battery_low_fired {
            events.push(BuddySystemEvent::BatteryLow(battery.capacity_pct));
            self.battery_low_fired = true;
        } else if !low {
            // Charging again, or the percentage crept back above the threshold: re-arm.
            self.battery_low_fired = false;
        }
    }

    fn track_cpu(&mut self, sample: &SensorSample, events: &mut Vec<BuddySystemEvent>) {
        let Some(ticks) = sample.cpu else { return };
        // The window opens at the first sample; later samples only close it once they
        // span at least CPU_WINDOW, so a few quick reads never rush a verdict.
        let Some((base, base_at)) = self.cpu_window else {
            self.cpu_window = Some((ticks, sample.now_mono));
            return;
        };
        if sample.now_mono.saturating_duration_since(base_at) < CPU_WINDOW {
            return;
        }
        if let Some(pct) = cpu_usage(base, ticks) {
            if pct >= CPU_HIGH_PERCENT && !self.cpu_high {
                events.push(BuddySystemEvent::HighCpuLoad(pct));
                self.cpu_high = true;
            } else if pct < CPU_HIGH_PERCENT {
                // A completed quiet window re-arms the alarm.
                self.cpu_high = false;
            }
        }
        self.cpu_window = Some((ticks, sample.now_mono));
    }

    fn track_network(&mut self, sample: &SensorSample, events: &mut Vec<BuddySystemEvent>) {
        if let Some(cur) = sample.net_online {
            if self.net_online.is_some_and(|prev| prev != cur) {
                events.push(BuddySystemEvent::NetworkStateChanged { online: cur });
            }
            self.net_online = Some(cur);
        }
    }

    fn track_wallpaper(&mut self, sample: &SensorSample, events: &mut Vec<BuddySystemEvent>) {
        if let Some(mtime) = sample.wallpaper_mtime {
            if self.wallpaper_mtime.is_some_and(|prev| prev != mtime) {
                events.push(BuddySystemEvent::ExternalWallpaperChanged);
            }
        }
        // A vanished file (None) just updates the baseline; its reappearance is only
        // reported if the mtime moved relative to the last thing we saw.
        self.wallpaper_mtime = sample.wallpaper_mtime;
    }

    fn track_dnd(&mut self, sample: &SensorSample, events: &mut Vec<BuddySystemEvent>) {
        if let Some(paused) = sample.dunst_paused {
            if self.dunst_paused.is_some_and(|prev| prev != paused) {
                events.push(BuddySystemEvent::SystemDndChanged(paused));
            }
            self.dunst_paused = Some(paused);
        }
    }

    fn track_color_scheme(&mut self, sample: &SensorSample, events: &mut Vec<BuddySystemEvent>) {
        let due = self.scheme_checked.is_none_or(|at| {
            sample.now_mono.saturating_duration_since(at) >= COLOR_SCHEME_INTERVAL
        });
        if !due {
            return;
        }
        self.scheme_checked = Some(sample.now_mono);
        if let Some(dark) = sample.color_scheme_dark {
            if self.scheme_dark.is_some_and(|prev| prev != dark) {
                events.push(BuddySystemEvent::DesktopColorSchemeChanged { dark });
            }
            self.scheme_dark = Some(dark);
        }
    }
}

// ---- pure parsers and decisions (fixture-tested, no I/O) ----

/// `1`/`0` from an AC supply's `online` file; anything else is no information.
fn parse_power_flag(content: &str) -> Option<bool> {
    match content.trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// Battery `capacity` as a sane percentage (0–100).
fn parse_capacity(content: &str) -> Option<u8> {
    content.trim().parse().ok().filter(|pct| *pct <= 100)
}

fn status_is_charging(status: &str) -> bool {
    status.trim() == "Charging"
}

fn status_is_discharging(status: &str) -> bool {
    status.trim() == "Discharging"
}

/// (idle, total) tick counters from the aggregate `cpu` line of `/proc/stat` — not the
/// per-core `cpuN` lines. idle includes iowait; total sums user..softirq (steal and
/// the guest columns are excluded consistently, so the delta math still holds).
fn parse_proc_stat(content: &str) -> Option<(u64, u64)> {
    let line = content.lines().find(|line| line.starts_with("cpu "))?;
    let ticks: Option<Vec<u64>> = line
        .split_whitespace()
        .skip(1)
        .map(|field| field.parse().ok())
        .collect();
    let ticks = ticks?;
    if ticks.len() < 4 {
        return None;
    }
    let idle = ticks[3] + ticks.get(4).copied().unwrap_or(0);
    let total = ticks.iter().take(7).sum();
    Some((idle, total))
}

/// Busy share (percent, floored) of the ticks that elapsed between two samples.
/// `None` when nothing elapsed or the counters went backwards (reboot, wrong order).
fn cpu_usage(prev: (u64, u64), cur: (u64, u64)) -> Option<u8> {
    let (idle_total, total_prev) = prev;
    let (idle_now, total_now) = cur;
    let total = total_now.checked_sub(total_prev)?;
    let idle = idle_now.checked_sub(idle_total)?;
    if total == 0 {
        return None;
    }
    let busy = total.saturating_sub(idle);
    u8::try_from(((busy * 100) / total).min(100)).ok()
}

fn operstate_is_up(content: &str) -> bool {
    content.trim() == "up"
}

/// `dunstctl is-paused` output; anything but a bare `true`/`false` is no information.
fn parse_dunst_paused(stdout: &str) -> Option<bool> {
    match stdout.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// `gsettings get org.gnome.desktop.interface color-scheme` output: `'prefer-dark'` is
/// dark, `'prefer-light'` and `'default'` are light, anything else is no information.
fn parse_color_scheme(stdout: &str) -> Option<bool> {
    match stdout.trim().trim_matches('\'') {
        "prefer-dark" => Some(true),
        "prefer-light" | "default" => Some(false),
        _ => None,
    }
}

/// A wall-clock jump past [`WAKE_WALL_JUMP_SECS`] that outstripped the monotonic
/// elapsed time (by more than [`WAKE_MONO_SLACK_SECS`] of tolerated drift) means the
/// machine slept: CLOCK_MONOTONIC pauses during suspend, the wall clock does not.
fn is_wake(wall_jump_secs: i64, mono_elapsed_secs: i64) -> bool {
    wall_jump_secs > WAKE_WALL_JUMP_SECS
        && wall_jump_secs - mono_elapsed_secs > WAKE_MONO_SLACK_SECS
}

// ---- thin real readers (all fallible I/O collapses to None = no events) ----

fn read_supply_value(dir: &Path, file: &str) -> Option<String> {
    fs::read_to_string(dir.join(file)).ok()
}

/// AC adapter state from the first `AC*` supply's `online` file, falling back to the
/// first `BAT*` supply's `Charging` status (some laptops expose no AC supply).
/// `None` without readable power-supply info.
fn read_power_online() -> Option<bool> {
    let mut bat_charging = None;
    for entry in fs::read_dir(POWER_SUPPLY_DIR).ok()?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(AC_PREFIX) {
            if let Some(on) = read_supply_value(&entry.path(), "online")
                .as_deref()
                .and_then(parse_power_flag)
            {
                return Some(on);
            }
        } else if name.starts_with(BAT_PREFIX) && bat_charging.is_none() {
            bat_charging = read_supply_value(&entry.path(), "status")
                .as_deref()
                .map(status_is_charging);
        }
    }
    bat_charging
}

/// Capacity and charging state of the first `BAT*` supply. `None` without a battery.
fn read_battery() -> Option<BatteryReading> {
    for entry in fs::read_dir(POWER_SUPPLY_DIR).ok()?.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(BAT_PREFIX) {
            continue;
        }
        let dir = entry.path();
        let Some(capacity_pct) = read_supply_value(&dir, "capacity")
            .as_deref()
            .and_then(parse_capacity)
        else {
            continue;
        };
        let status = read_supply_value(&dir, "status").unwrap_or_default();
        return Some(BatteryReading {
            capacity_pct,
            discharging: status_is_discharging(&status),
        });
    }
    None
}

/// Aggregate tick counters from `/proc/stat`. `None` when unreadable or malformed.
fn read_cpu_ticks() -> Option<(u64, u64)> {
    fs::read_to_string(PROC_STAT_PATH)
        .ok()
        .and_then(|content| parse_proc_stat(&content))
}

/// Whether any non-loopback interface reports `up`: per spec, a single non-`up`
/// interface means offline; if none is readable there is no information.
fn read_network_online() -> Option<bool> {
    let mut seen = 0usize;
    for entry in fs::read_dir(NET_CLASS_DIR).ok()?.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy() == LOOPBACK_IFACE {
            continue;
        }
        seen += 1;
        let state = read_supply_value(&entry.path(), "operstate").unwrap_or_default();
        if !operstate_is_up(&state) {
            return Some(false);
        }
    }
    (seen > 0).then_some(true)
}

/// Whether dunst is currently paused. `None` when dunstctl is absent (feature
/// detection by `Err` from the spawn) or answers something unusable — no events are
/// invented for a missing desktop feature.
fn read_dunst_paused() -> Option<bool> {
    let out = Command::new("dunstctl")
        .arg("is-paused")
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse_dunst_paused(&String::from_utf8_lossy(&out.stdout))
}

/// Dark/light preference via `gsettings` (the `xdg-desktop-portal` `SettingChanged`
/// path is the wiring's upgrade; this is the spec's command fallback). `None` when
/// gsettings is absent or answers something unusable.
fn read_color_scheme_dark() -> Option<bool> {
    let out = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse_color_scheme(&String::from_utf8_lossy(&out.stdout))
}

/// Modification time of the wallpaper state file; `None` while it is absent.
fn read_wallpaper_mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(secs: u64) -> Instant {
        Instant::now() + Duration::from_secs(secs)
    }

    fn wall_at(secs: i64) -> chrono::NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(2026, 12, 7)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            + chrono::Duration::seconds(secs)
    }

    /// A silent sample at `secs` on the injected clocks (all sensors unknown).
    fn base_sample(secs: u64) -> SensorSample {
        SensorSample {
            now_mono: t(secs),
            now_wall: wall_at(secs as i64),
            power_online: None,
            battery: None,
            cpu: None,
            net_online: None,
            dunst_paused: None,
            wallpaper_mtime: None,
            color_scheme_dark: None,
        }
    }

    fn with_battery(s: SensorSample, capacity_pct: u8, discharging: bool) -> SensorSample {
        SensorSample {
            battery: Some(BatteryReading {
                capacity_pct,
                discharging,
            }),
            ..s
        }
    }

    fn with_power(s: SensorSample, on: bool) -> SensorSample {
        SensorSample {
            power_online: Some(on),
            ..s
        }
    }

    fn with_net(s: SensorSample, online: bool) -> SensorSample {
        SensorSample {
            net_online: Some(online),
            ..s
        }
    }

    fn with_dnd(s: SensorSample, paused: bool) -> SensorSample {
        SensorSample {
            dunst_paused: Some(paused),
            ..s
        }
    }

    fn with_scheme(s: SensorSample, dark: bool) -> SensorSample {
        SensorSample {
            color_scheme_dark: Some(dark),
            ..s
        }
    }

    fn with_cpu(s: SensorSample, ticks: (u64, u64)) -> SensorSample {
        SensorSample {
            cpu: Some(ticks),
            ..s
        }
    }

    fn with_wallpaper(s: SensorSample, mtime: Option<SystemTime>) -> SensorSample {
        SensorSample {
            wallpaper_mtime: mtime,
            ..s
        }
    }

    fn mtime(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    // ---- parsers ----

    #[test]
    fn power_online_flag_parses_0_and_1_and_rejects_the_rest() {
        assert_eq!(parse_power_flag("1\n"), Some(true));
        assert_eq!(parse_power_flag("0\n"), Some(false));
        assert_eq!(parse_power_flag("1"), Some(true));
        assert_eq!(parse_power_flag("2\n"), None);
        assert_eq!(parse_power_flag("on\n"), None);
        assert_eq!(parse_power_flag(""), None);
    }

    #[test]
    fn battery_capacity_parses_percentages_and_rejects_out_of_range() {
        assert_eq!(parse_capacity("67\n"), Some(67));
        assert_eq!(parse_capacity(" 42"), Some(42));
        assert_eq!(parse_capacity("100"), Some(100));
        assert_eq!(parse_capacity("101"), None);
        assert_eq!(parse_capacity("-1"), None);
        assert_eq!(parse_capacity("x"), None);
        assert_eq!(parse_capacity(""), None);
    }

    #[test]
    fn battery_status_matches_exact_kernel_words() {
        assert!(status_is_charging("Charging\n"));
        assert!(!status_is_charging("Discharging"));
        assert!(!status_is_charging("Full"));
        assert!(!status_is_charging(""));
        assert!(status_is_discharging("Discharging\n"));
        assert!(!status_is_discharging("Charging"));
        assert!(!status_is_discharging("Unknown"));
        assert!(!status_is_discharging("discharging"));
    }

    #[test]
    fn proc_stat_parses_the_aggregate_cpu_line() {
        let stat = "cpu  74608 2520 24431 786238 12345 110 1234 0 0 0\n\
                    cpu0 100 0 100 200 0 0 0 0 0 0\n\
                    intr 123456\n";
        // idle = idle(786238) + iowait(12345); total = user..softirq (first 7 fields).
        assert_eq!(parse_proc_stat(stat), Some((798583, 901486)));
    }

    #[test]
    fn proc_stat_rejects_malformed_content() {
        assert_eq!(parse_proc_stat(""), None);
        // No aggregate line (only per-core lines).
        assert_eq!(parse_proc_stat("cpu0 100 0 100 200 0 0 0 0 0 0\n"), None);
        // Header without the trailing space never matches the aggregate.
        assert_eq!(parse_proc_stat("cpu"), None);
        // Non-numeric tick.
        assert_eq!(parse_proc_stat("cpu abc 2 3 4 5\n"), None);
        // Too few fields to locate idle.
        assert_eq!(parse_proc_stat("cpu 1 2 3\n"), None);
    }

    #[test]
    fn cpu_usage_is_the_idle_share_complement_between_samples() {
        // 100 of the 1000 elapsed ticks were idle: 90% busy.
        assert_eq!(cpu_usage((100, 1000), (200, 2000)), Some(90));
        // All elapsed ticks idle: 0% busy.
        assert_eq!(cpu_usage((100, 200), (150, 250)), Some(0));
    }

    #[test]
    fn cpu_usage_needs_progress_and_monotonic_counters() {
        // No ticks elapsed at all: no verdict.
        assert_eq!(cpu_usage((100, 200), (100, 200)), None);
        // Counters went backwards (reboot, wrong sample order).
        assert_eq!(cpu_usage((500, 1000), (400, 900)), None);
    }

    #[test]
    fn operstate_only_up_means_up() {
        assert!(operstate_is_up("up\n"));
        assert!(!operstate_is_up("down\n"));
        assert!(!operstate_is_up("unknown\n"));
        assert!(!operstate_is_up(""));
    }

    #[test]
    fn dunstctl_output_parses_true_false_only() {
        assert_eq!(parse_dunst_paused("true\n"), Some(true));
        assert_eq!(parse_dunst_paused("false\n"), Some(false));
        assert_eq!(parse_dunst_paused("TRUE"), None);
        assert_eq!(parse_dunst_paused("1"), None);
        assert_eq!(parse_dunst_paused(""), None);
    }

    #[test]
    fn gsettings_output_parses_quoted_scheme_names() {
        assert_eq!(parse_color_scheme("'prefer-dark'\n"), Some(true));
        assert_eq!(parse_color_scheme("'prefer-light'"), Some(false));
        assert_eq!(parse_color_scheme("'default'"), Some(false));
        assert_eq!(parse_color_scheme("prefer-dark"), Some(true));
        assert_eq!(parse_color_scheme("''"), None);
        assert_eq!(parse_color_scheme("bogus"), None);
        assert_eq!(parse_color_scheme(""), None);
    }

    #[test]
    fn wall_clock_jump_far_past_monotonic_means_suspend_wake() {
        assert!(is_wake(3600, 10));
        // Wall and mono agree: just away from the machine, not suspended (mono runs).
        assert!(!is_wake(3600, 3600));
        assert!(!is_wake(30, 0));
        // Within the drift slack of the jump: not conclusive.
        assert!(!is_wake(65, 64));
        // Clock set backwards is never a wake.
        assert!(!is_wake(-120, 5));
    }

    // ---- poller transitions ----

    #[test]
    fn stable_battery_draining_above_threshold_never_re_emits() {
        let mut sense = SystemSense::new(None);
        assert!(sense
            .poll(with_battery(base_sample(0), 80, true))
            .is_empty());
        assert!(sense
            .poll(with_battery(base_sample(10), 79, true))
            .is_empty());
        assert!(sense
            .poll(with_battery(base_sample(20), 78, true))
            .is_empty());
    }

    #[test]
    fn battery_crossing_low_threshold_emits_once_and_stays_quiet() {
        let mut sense = SystemSense::new(None);
        assert!(sense
            .poll(with_battery(base_sample(0), 20, true))
            .is_empty());
        assert_eq!(
            sense.poll(with_battery(base_sample(10), 15, true)),
            vec![BuddySystemEvent::BatteryLow(15)]
        );
        assert!(sense
            .poll(with_battery(base_sample(20), 10, true))
            .is_empty());
    }

    #[test]
    fn unplug_then_replug_re_arms_battery_low() {
        let mut sense = SystemSense::new(None);
        // Starting already-low while discharging alarms once, then stays quiet.
        assert_eq!(
            sense.poll(with_battery(base_sample(0), 10, true)),
            vec![BuddySystemEvent::BatteryLow(10)]
        );
        assert!(sense
            .poll(with_battery(base_sample(10), 9, true))
            .is_empty());
        // Charging again re-arms silently.
        assert!(sense
            .poll(with_battery(base_sample(20), 10, false))
            .is_empty());
        // Draining again: the alarm fires once more.
        assert_eq!(
            sense.poll(with_battery(base_sample(30), 10, true)),
            vec![BuddySystemEvent::BatteryLow(10)]
        );
    }

    #[test]
    fn capacity_recovery_re_arms_battery_low() {
        let mut sense = SystemSense::new(None);
        assert_eq!(
            sense.poll(with_battery(base_sample(0), 10, true)),
            vec![BuddySystemEvent::BatteryLow(10)]
        );
        // Creeping back above the threshold re-arms while still discharging.
        assert!(sense
            .poll(with_battery(base_sample(10), 16, true))
            .is_empty());
        assert_eq!(
            sense.poll(with_battery(base_sample(20), 15, true)),
            vec![BuddySystemEvent::BatteryLow(15)]
        );
    }

    #[test]
    fn power_plugged_emits_on_the_rising_edge_only() {
        let mut sense = SystemSense::new(None);
        assert!(sense.poll(with_power(base_sample(0), false)).is_empty());
        assert_eq!(
            sense.poll(with_power(base_sample(10), true)),
            vec![BuddySystemEvent::PowerPlugged]
        );
        assert!(sense.poll(with_power(base_sample(20), true)).is_empty());
        assert!(sense.poll(with_power(base_sample(30), false)).is_empty());
    }

    #[test]
    fn network_state_emits_each_direction_once() {
        let mut sense = SystemSense::new(None);
        assert!(sense.poll(with_net(base_sample(0), true)).is_empty());
        assert_eq!(
            sense.poll(with_net(base_sample(10), false)),
            vec![BuddySystemEvent::NetworkStateChanged { online: false }]
        );
        assert!(sense.poll(with_net(base_sample(20), false)).is_empty());
        assert_eq!(
            sense.poll(with_net(base_sample(30), true)),
            vec![BuddySystemEvent::NetworkStateChanged { online: true }]
        );
    }

    #[test]
    fn dnd_state_emits_each_flip_once() {
        let mut sense = SystemSense::new(None);
        assert!(sense.poll(with_dnd(base_sample(0), false)).is_empty());
        assert_eq!(
            sense.poll(with_dnd(base_sample(10), true)),
            vec![BuddySystemEvent::SystemDndChanged(true)]
        );
        assert!(sense.poll(with_dnd(base_sample(20), true)).is_empty());
        assert_eq!(
            sense.poll(with_dnd(base_sample(30), false)),
            vec![BuddySystemEvent::SystemDndChanged(false)]
        );
    }

    #[test]
    fn colour_scheme_checks_at_the_slow_cadence_only() {
        let mut sense = SystemSense::new(None);
        assert!(sense.poll(with_scheme(base_sample(0), false)).is_empty());
        // A flip inside COLOR_SCHEME_INTERVAL of the last check is not even looked at.
        let soon = COLOR_SCHEME_INTERVAL.as_secs() / 2;
        assert!(sense.poll(with_scheme(base_sample(soon), true)).is_empty());
        // Past the interval, the flip is reported once.
        let late = COLOR_SCHEME_INTERVAL.as_secs() + 10;
        assert_eq!(
            sense.poll(with_scheme(base_sample(late), true)),
            vec![BuddySystemEvent::DesktopColorSchemeChanged { dark: true }]
        );
        // A flip shortly after a check waits for the next slow slot.
        assert!(sense
            .poll(with_scheme(base_sample(late + 5), false))
            .is_empty());
        assert_eq!(
            sense.poll(with_scheme(
                base_sample(late + COLOR_SCHEME_INTERVAL.as_secs() + 5),
                false
            )),
            vec![BuddySystemEvent::DesktopColorSchemeChanged { dark: false }]
        );
    }

    #[test]
    fn cpu_load_needs_a_five_second_window_before_firing() {
        let mut sense = SystemSense::new(None);
        assert!(sense
            .poll(with_cpu(base_sample(0), (1000, 2000)))
            .is_empty());
        // A 100% reading after only a few seconds proves nothing yet.
        assert!(sense
            .poll(with_cpu(base_sample(2), (1000, 2100)))
            .is_empty());
        // The verdict comes from the window base, not the previous sample.
        assert_eq!(
            sense.poll(with_cpu(base_sample(10), (1000, 3000))),
            vec![BuddySystemEvent::HighCpuLoad(100)]
        );
    }

    #[test]
    fn cpu_load_does_not_repeat_while_high_until_recovery() {
        let mut sense = SystemSense::new(None);
        assert!(sense
            .poll(with_cpu(base_sample(0), (1000, 2000)))
            .is_empty());
        assert_eq!(
            sense.poll(with_cpu(base_sample(10), (1000, 3000))),
            vec![BuddySystemEvent::HighCpuLoad(100)]
        );
        // Still high one window later: no repeat.
        assert!(sense
            .poll(with_cpu(base_sample(20), (1000, 4000)))
            .is_empty());
        // A quiet window re-arms.
        assert!(sense
            .poll(with_cpu(base_sample(30), (3950, 5000)))
            .is_empty());
        // High again after recovery: fires once more.
        assert_eq!(
            sense.poll(with_cpu(base_sample(40), (3950, 6000))),
            vec![BuddySystemEvent::HighCpuLoad(100)]
        );
    }

    #[test]
    fn suspend_wake_emits_once_per_jump() {
        let mut sense = SystemSense::new(None);
        assert!(sense.poll(base_sample(0)).is_empty());
        // The machine slept ~1 h: the wall clock ran far past the monotonic one.
        let mut woke = base_sample(10);
        woke.now_wall = wall_at(3610);
        assert_eq!(sense.poll(woke), vec![BuddySystemEvent::WokeFromSuspend]);
        // Back to normal ticking: silent.
        assert!(sense.poll(base_sample(20)).is_empty());
    }

    #[test]
    fn throttled_polls_return_nothing_and_leave_state_alone() {
        let mut sense = SystemSense::new(None);
        assert!(sense
            .poll(with_battery(base_sample(0), 80, true))
            .is_empty());
        // One second later: inside MIN_POLL_INTERVAL, dropped whole.
        assert!(sense
            .poll(with_battery(base_sample(1), 10, true))
            .is_empty());
        // The dropped sample must not have armed the alarm early.
        assert_eq!(
            sense.poll(with_battery(base_sample(3), 10, true)),
            vec![BuddySystemEvent::BatteryLow(10)]
        );
    }

    #[test]
    fn wallpaper_mtime_change_emits_once_per_change() {
        let mut sense = SystemSense::new(None);
        assert!(sense
            .poll(with_wallpaper(base_sample(0), Some(mtime(1000))))
            .is_empty());
        assert!(sense
            .poll(with_wallpaper(base_sample(10), Some(mtime(1000))))
            .is_empty());
        assert_eq!(
            sense.poll(with_wallpaper(base_sample(20), Some(mtime(2000)))),
            vec![BuddySystemEvent::ExternalWallpaperChanged]
        );
        assert!(sense
            .poll(with_wallpaper(base_sample(30), Some(mtime(2000))))
            .is_empty());
    }

    #[test]
    fn one_poll_can_report_several_edges_at_once() {
        let mut sense = SystemSense::new(None);
        assert!(sense
            .poll(with_net(with_power(base_sample(0), false), true))
            .is_empty());
        assert_eq!(
            sense.poll(with_net(with_power(base_sample(10), true), false)),
            vec![
                BuddySystemEvent::PowerPlugged,
                BuddySystemEvent::NetworkStateChanged { online: false },
            ]
        );
    }
}
