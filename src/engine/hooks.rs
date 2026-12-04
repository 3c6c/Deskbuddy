//! Reload hooks — best effort: a missing binary or failing command comes back as a
//! warning, never aborts.

use std::path::Path;
use std::process::{Command, Stdio};

fn run(cmd: &[&str]) -> Option<String> {
    match Command::new(cmd[0]).args(&cmd[1..]).output() {
        Ok(o) if o.status.success() => None,
        Ok(_) => Some(format!("`{}` failed", cmd.join(" "))),
        Err(_) => Some(format!("`{}` not found, skipped", cmd[0])),
    }
}

/// polybar: IPC restart when a bar is listening, else the conventional launch script.
/// The script is fire-and-forget with null stdio: polybar daemonizes behind it and
/// would otherwise hold our pipes open forever (Command::output would never see EOF).
fn polybar() -> Option<String> {
    match Command::new("polybar-msg").args(["cmd", "restart"]).output() {
        Ok(o) if o.status.success() => None,
        _ => {
            let l = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
                .join(".config/polybar/launch.sh");
            if !l.exists() {
                return Some("polybar-msg failed and no launch.sh found".into());
            }
            match Command::new("bash")
                .arg(&l)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                // DeskBuddy outlives the script: reap it, or it lingers as a zombie
                Ok(mut child) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    None
                }
                Err(_) => Some(format!("polybar restart via {} failed", l.display())),
            }
        }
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
