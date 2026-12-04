//! Theme engine, vendored from `thm` so DeskBuddy applies themes in-process.
//! The config safety contract lives in `edit.rs`. See docs/superpowers/specs/.

pub mod color;
pub mod edit;
pub mod extract;
pub mod hooks;
pub mod state;

use std::path::{Path, PathBuf};
use std::process::Command;

pub use extract::Colors;

/// What a run had to skip: a missing config, a missing binary, a failed hook.
#[derive(Debug)]
pub struct Report {
    pub warnings: Vec<String>,
}

/// The theme in effect: the wallpaper `apply` was last given, and whether it was light.
pub fn current() -> Option<(PathBuf, bool)> {
    read_current(&state::state_dir())
}

/// The palette `apply` last wrote.
pub fn current_colors() -> Option<Colors> {
    read_colors(&state::state_dir())
}

pub fn read_current(state_dir: &Path) -> Option<(PathBuf, bool)> {
    let s = std::fs::read_to_string(state_dir.join("current")).ok()?;
    let mut lines = s.lines();
    let wp = PathBuf::from(lines.next()?);
    let light = lines.next() == Some("light");
    Some((wp, light))
}

pub fn read_colors(state_dir: &Path) -> Option<Colors> {
    let s = std::fs::read_to_string(state_dir.join("colors.json")).ok()?;
    serde_json::from_str(&s).ok()
}

fn cfg(rel: &str) -> PathBuf {
    state::home().join(".config").join(rel)
}

/// First `bin` on PATH that isn't `except` (avoids catching our own dmenu wrapper).
fn which(bin: &str, except: &Path) -> Option<String> {
    std::env::var("PATH").ok()?
        .split(':')
        .map(|d| PathBuf::from(d).join(bin))
        .find(|p| p.is_file() && p != except)
        .map(|p| p.to_string_lossy().into_owned())
}

/// Config key → palette key for the lines we touch in dunstrc.
fn dunst_map() -> Vec<(&'static str, &'static str)> {
    vec![
        ("foreground", "fg"), ("background", "bg"),
        ("frame_color", "border"), ("separator_color", "border"),
        ("urgency_low_foreground", "muted"), ("urgency_low_background", "surface"),
        ("urgency_normal_foreground", "fg"), ("urgency_normal_background", "surface"),
        ("urgency_critical_foreground", "on_accent"), ("urgency_critical_background", "red"),
    ]
}

/// Config key → palette key for alacritty's color sections.
fn alacritty_map() -> Vec<(&'static str, &'static str)> {
    vec![
        ("background", "bg"), ("foreground", "fg"), ("cursor", "accent"),
        ("black", "surface"), ("white", "fg"),
        ("red", "red"), ("green", "green"), ("yellow", "yellow"),
        ("blue", "blue"), ("magenta", "magenta"), ("cyan", "cyan"),
        ("bright_black", "muted"), ("bright_white", "fg"),
        ("bright_red", "bright_red"), ("bright_green", "bright_green"), ("bright_yellow", "bright_yellow"),
        ("bright_blue", "bright_blue"), ("bright_magenta", "bright_magenta"), ("bright_cyan", "bright_cyan"),
    ]
}

fn palette_for(wp: &Path, light: bool) -> Result<Colors, String> {
    let cdir = state::cache_dir();
    if let Some(c) = state::cache_lookup(&cdir, wp, light) {
        return Ok(c);
    }
    let c = extract::extract(wp, light)?;
    state::cache_store(&cdir, wp, light, &c);
    Ok(c)
}

fn set_wallpaper(wp: &Path) -> Option<String> {
    let wps = wp.to_string_lossy().into_owned();
    match Command::new("feh").args(["--bg-fill", &wps, &wps]).output() {
        Ok(o) if o.status.success() => None,
        Ok(_) => Some("feh failed to set the background".into()),
        Err(_) => Some("feh not found, background not changed".into()),
    }
}

/// The effect of `thm set <wallpaper> [--light]`: palette, state files, wallpaper,
/// tagged config edits, reloads — the same steps in the same order. What `thm` printed
/// as warnings comes back in the report for the GUI to show. An `Err` means the run
/// stopped there and no later step ran.
pub fn apply(wp: &Path, light: bool) -> Result<Report, String> {
    let wp = std::fs::canonicalize(wp).map_err(|_| format!("no such wallpaper: {}", wp.display()))?;
    let sdir = state::state_dir();
    let colors = palette_for(&wp, light)?;
    state::write_state(&sdir, &wp, light, &colors).map_err(|e| e.to_string())?;
    let sref = sdir.to_string_lossy().into_owned();

    let mut warnings = Vec::new();
    warnings.extend(set_wallpaper(&wp));

    let p = cfg("alacritty/alacritty.toml");
    let imported = edit::prepend_line(&p, &format!("import = [\"{sref}/alacritty/alacritty.toml\"]"), &sref)?;
    let recolored = edit::apply_colors(&p, &sref, &colors, &alacritty_map(), "\"")?;
    if !(imported && recolored) {
        warnings.push(format!("{} missing, skipped", p.display()));
    }

    let p = cfg("polybar/config.ini");
    if !edit::apply_colors_auto(&p, &sref, &colors, "")? {
        warnings.push(format!("{} missing, skipped", p.display()));
    }
    // configs with their own [colors] section would hit duplicate keys against the
    // included section — in-place editing is the mechanism; retract any include we added
    edit::remove_marked_line(&p, &format!("include-file = {sref}/polybar/colors.ini"), &sref)?;

    let p = cfg("dunst/dunstrc");
    if !edit::apply_colors(&p, &sref, &colors, &dunst_map(), "\"")? {
        warnings.push(format!("{} missing, skipped", p.display()));
    }

    for (css, frag) in [("gtk-3.0/gtk.css", "gtk/gtk-3.css"), ("gtk-4.0/gtk.css", "gtk/gtk-4.css")] {
        let p = cfg(css);
        let block = std::fs::read_to_string(sdir.join(frag)).unwrap_or_default();
        // gtk.css is auto-loaded by GTK; creating it when absent can't overwrite anything
        if !edit::upsert_css_block(&p, &sref, &block, true)? {
            warnings.push(format!("{} missing, skipped", p.display()));
        }
    }

    let wrapper = state::home().join(".local/bin/dmenu");
    match which("dmenu", &wrapper) {
        Some(real) => {
            if !edit::ensure_dmenu_wrapper(&wrapper, &real)? {
                warnings.push(format!(
                    "{} already exists — left alone; source {sref}/shell/shell.sh for colors",
                    wrapper.display()
                ));
            }
        }
        None => warnings.push("dmenu not found, no wrapper created".into()),
    }

    warnings.extend(hooks::reload(&sdir));
    Ok(Report { warnings })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::state::{tmp, write_atomic};

    #[test]
    fn read_current_gives_the_wallpaper_and_the_base() {
        let d = tmp();
        write_atomic(&d.join("current"), "/walls/a.png\nlight\n").unwrap();
        assert_eq!(read_current(&d), Some((PathBuf::from("/walls/a.png"), true)));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn read_current_is_none_without_the_file() {
        let d = tmp();
        assert_eq!(read_current(&d), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn read_colors_returns_what_write_state_wrote() {
        let d = tmp();
        let mut c = Colors::new();
        c.insert("accent".into(), "#5294e2".into());
        write_atomic(&d.join("colors.json"), &serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(read_colors(&d).unwrap()["accent"], "#5294e2");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
