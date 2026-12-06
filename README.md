# DeskBuddy

**One little window for your desktop: themes, a pomodoro timer and tasks — with reminders, stats and a tray icon.**

DeskBuddy lives in your system tray. Pick a wallpaper and your whole desktop takes its
colours. Run focus rounds with breaks, chimes and Do-Not-Disturb. Keep a task list with
due dates, reminders and recurring to-dos — and watch your streaks grow.

![Stats home](docs/screenshots/stats.png)

| Timer | Tasks | Theme |
|---|---|---|
| ![Timer](docs/screenshots/timer.png) | ![Tasks](docs/screenshots/tasks.png) | ![Theme](docs/screenshots/theme.png) |

## Highlights

- **Themes at a click** — a palette is extracted from any wallpaper and applied
  everywhere: terminal, bar, notifications, GTK apps, `dmenu`, window-manager borders
  and the wallpaper itself. Dark and Light bases. The window tints itself to match.
- **Pomodoro timer** — focus / short break / long break rounds (25 / 5 / 15 min, 4
  rounds, adjustable from 10 seconds up), a colour-coded ring, a chime at phase end,
  automatic Do-Not-Disturb while you focus, and a gentle pause with time refunded if
  you walk away — announced with a critical notification, with a welcome-back tease
  when you return.
- **Tasks & reminders** — add a *Timer* task to focus on, or a *Reminder* that pings you
  at a date and time with Snooze / Done buttons. Repeating tasks (daily, weekdays,
  weekly) respawn themselves when finished.
- **Stats** — a year-at-a-glance grid of finished tasks (or focus minutes), streaks,
  weekday bars, per-day details and an end-of-day recap notification.
- **Tray icon** — green / red / blue with the timer phase. Left-click shows or hides the
  window; right-click opens a menu with the timer and quit.
- **Care nudges** — while a focus runs, a reminder every five minutes (drink water,
  blink, stretch); outside focus they come every 30–60 minutes. Five minutes away
  resets the count.
- **DeskBuddy, the mascot** — a pixel buddy living next to its name. It greets you on
  startup, mutters when you leave the desk and teases you when you come back, dozes off
  with a floating *z* if ignored, and every so often it pounces on its own name and
  refuses to let go until you click it free. During a focus it wears nerd glasses and
  its eyes follow your mouse; on a break it reminds you to walk and drink water.

## Quick start

DeskBuddy targets **Linux + X11** (it uses an XEmbed tray and X idle detection; there is
no Wayland support yet).

1. **Install the build tools** (Arch names; other distros have equivalents):

   ```bash
   sudo pacman -S --needed rust base-devel feh
   ```

   Rust must be reasonably current (`rustup stable` also works). A C compiler is needed
   because SQLite is compiled in.

2. **Build and install:**

   ```bash
   cargo build --release
   install -Dm755 target/release/desk-buddy ~/.local/bin/desk-buddy
   ```

   (`~/.local/bin` should be on your `PATH`; `cargo test` runs the 145-test suite.)

3. **Run it:**

   ```bash
   desk-buddy --show     # opens the window (use plain `desk-buddy &` to start hidden)
   ```

   Click a wallpaper on the **Theme** tab — that's it, your desktop just changed.
   The tray icon (green = idle, red = focusing, blue = break) shows and hides the window.

4. **Start it at login** — add to your `~/.xinitrc` (or your session's autostart):

   ```bash
   ~/.local/bin/desk-buddy &   # starts hidden; the tray icon opens it
   ```

## The four tabs

- **Stats** *(home)* — finished tasks and focus minutes for the week, current and longest
  streaks, a GitHub-style year grid you can flip between *Tasks* and *Focus* (3/6/12-month
  windows and earlier years, when there is data), weekday bars, and the details of any
  selected day. A daily recap notification (default 9 PM, adjustable) sums the day up.
- **Timer** — the countdown ring with rounds and dots, Start / Pause / Resume, Skip and
  Reset, the task you're focusing on (long names elide instead of covering the stats),
  and settings: durations, rounds, chime, Do-Not-Disturb and care nudges. `Space` starts
  or pauses from anywhere in the app.
- **Tasks** — a composer with kind (*Timer* or *Reminder*), date, reminder time (AM/PM),
  repeat and notes; Today / Upcoming / Done / History views with counts; an edit dialog;
  and reminder notifications with **Snooze 10 min** and **Done** buttons. Missed
  reminders are announced as missed when DeskBuddy starts.
- **Theme** — your wallpapers as tiles. Click one to apply it; Dark / Light flips the
  base; a badge marks the current one; a status line reports anything the apply skipped.

## What a theme apply touches

Transparency first: **your own lines are never deleted.** Hardcoded colours in your
configs are commented out where they stand (tagged `# thm:`), the generated value goes on
a new line beneath a marker, and only DeskBuddy's own lines are ever rewritten later.
First-time edits save a one-time `.bak`. All writes go through a temporary file and an
atomic rename.

| File | What happens to it |
|---|---|
| `~/.config/alacritty/alacritty.toml` | colour `import` added at the top; hardcoded colours commented + regenerated; `alacritty.toml.bak` once |
| `~/.config/polybar/config.ini` | untagged `key = #hex` lines commented + regenerated; `config.ini.bak` once |
| `~/.config/dunst/dunstrc` | colour lines commented + regenerated; `dunstrc.bak` once |
| `~/.config/gtk-3.0/gtk.css`, `gtk-4.0/gtk.css` | one `/* BEGIN thm … */` block appended (file created if absent); nothing outside the block is touched |
| `~/.local/bin/dmenu` | wrapper created **only if missing** (colours the real dmenu) |
| wallpaper | set with `feh --bg-fill` (feh rewrites `~/.fehbg` itself) |
| reloads | `xrdb -merge`, `xmonad --restart`, polybar restarted via its launch script, `dunstctl reload` — all best-effort |

A missing config or program is skipped and reported in the Theme tab — nothing else breaks.

## Files DeskBuddy owns

| Path | Contents |
|---|---|
| `~/.local/state/thm/` | the theme in effect: `colors.json`, `current`, per-program colour fragments (kept compatible with the `thm` this replaces) |
| `~/.cache/thm/palettes/` | one extracted palette per wallpaper — instant re-applies |
| `~/.local/share/desk-buddy/desk-buddy.db` | tasks, focus sessions and settings (single SQLite file; delete it to reset) |

`XDG_STATE_HOME`, `XDG_CACHE_HOME` and `XDG_DATA_HOME` are honoured. Settings live in the
database and are editable in the app; power users can edit rows directly — unparsable
values fall back to defaults.

## Requirements

| | Why |
|---|---|
| **X11** | required — XEmbed tray, X idle detection, X11 window types; no Wayland yet |
| **Rust + a C compiler** | to build (SQLite is compiled in) |
| **A system tray** (polybar, stalonetray, trayer, …) | for the icon; without one the app runs fine and logs a notice |
| `notify-send` (dunst or similar) | phase, reminder, recap and care notifications; dunst additionally enables Do-Not-Disturb and notification actions |
| `feh` | sets the wallpaper |
| alacritty / polybar / dunst / GTK / dmenu / xmonad | themed when present, skipped when not |
| `xdg-desktop-portal` + a backend (e.g. `-gtk`) | the Theme tab's folder picker |
| a freedesktop sound + `canberra-gtk-play`, `pw-play` or `paplay` | the chime (skipped quietly if absent) |

Adwaita Sans is used for the interface when installed; otherwise egui's bundled font is
used.

## Not in this version

Wayland, due-date reminder *emails*, cloud sync, per-monitor themes, editing history
entries, a licence (undecided — all rights reserved until one is chosen).

## Acknowledgements

The theme engine and the XEmbed tray began life in
[theme-switcher-linux](https://github.com/3c6c/theme-switcher-linux) (`thm` /
`thm-picker`); DeskBuddy is their successor.
