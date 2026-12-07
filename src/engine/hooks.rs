//! Reload hooks — best effort: a missing binary or failing command comes back as a
//! warning, never aborts.

use std::path::Path;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

fn run(cmd: &[&str]) -> Option<String> {
    match Command::new(cmd[0]).args(&cmd[1..]).output() {
        Ok(o) if o.status.success() => None,
        Ok(_) => Some(format!("`{}` failed", cmd.join(" "))),
        Err(_) => Some(format!("`{}` not found, skipped", cmd[0])),
    }
}

/// polybar: restart via the user's launch script. `polybar-msg cmd restart` restarts
/// the bars in place, and on a dual-bar setup the tray selection can then end up owned
/// by the tray-less bar — the docked icon is destroyed and re-docked forever. But
/// polybar also hangs on SIGTERM while an XEmbed client is docked — ours often is — so
/// launch.sh's own killall would leave the old bars alive; they are cleared here first,
/// SIGKILL included, and the script starts fresh. Bars started by launch.sh leave the
/// tray with the bar that has the tray module. The script is fire-and-forget with null
/// stdio: polybar daemonizes behind it and would otherwise hold our pipes open forever
/// (Command::output would never see EOF).
fn polybar() -> Option<String> {
    let l = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
        .join(".config/polybar/launch.sh");
    if !l.exists() {
        return Some("polybar launch.sh not found, bars not restarted".into());
    }
    match Command::new("bash")
        .arg("-c")
        .arg("pkill -x polybar; sleep 0.5; pkill -9 -x polybar; exec bash \"$HOME/.config/polybar/launch.sh\"")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // own process group: else ^C or closing DeskBuddy's terminal kills the bars with it
        .process_group(0)
        .spawn()
    {
        // DeskBuddy outlives the script: reap it, or it lingers as a zombie
        Ok(mut child) => {
            std::thread::spawn(move || {
                if let Err(e) = child.wait() {
                    eprintln!("desk-buddy: wait child failed: {e}");
                }
            });
            None
        }
        Err(_) => Some(format!("polybar restart via {} failed", l.display())),
    }
}

/// Apply order: xrdb first (xmonad reads it on restart), then the daemons.
pub fn reload(state: &Path) -> Vec<String> {
    let xres = state.join("xresources/colors.xresources").to_string_lossy().into_owned();
    let mut warnings = Vec::new();
    warnings.extend(run(&["xrdb", "-merge", &xres]));
    warnings.extend(run(&["xmonad", "--restart"]));
    warnings.extend(polybar());
    warnings.extend(run(&["dunstctl", "reload"]));
    warnings
}

#[cfg(test)]
mod tests {
    #[test]
    fn missing_binary_and_failing_command_come_back_as_warnings() {
        assert_eq!(
            super::run(&["definitely-not-a-real-binary-xyz"]).as_deref(),
            Some("`definitely-not-a-real-binary-xyz` not found, skipped")
        );
        assert_eq!(super::run(&["false"]).as_deref(), Some("`false` failed"));
    }
}
