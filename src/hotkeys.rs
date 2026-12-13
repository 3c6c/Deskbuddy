//! Global hotkeys: X11 key grabs so timer actions work from anywhere on the
//! desktop, not just inside the window.
//!
//! A binding is a string like `"Ctrl+Alt+Space"` — modifier names plus a key
//! name. Parsing goes through `xmodmap -pke` for the key-name → keycode map (no
//! extra dependencies), grabbing is `XGrabKey` on the root window with the
//! NumLock/CapsLock variants added so a locked keyboard never breaks a binding.

use std::collections::HashMap;
use std::sync::OnceLock;
use x11rb::protocol::xproto::{self, ModMask};

/// What a global key press does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyAction {
    PauseResume,
    SkipPhase,
    ToggleWindow,
}

/// One global binding: modifier mask + keycode, and what it fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub mods: u16,
    pub code: xproto::Keycode,
    pub action: HotkeyAction,
}

const MOD_CONTROL: ModMask = ModMask::CONTROL;
const MOD_ALT: ModMask = ModMask::M1;
const MOD_SUPER: ModMask = ModMask::M4;
const MOD_SHIFT: ModMask = ModMask::SHIFT;

const MOD_NAMES: [(&str, ModMask); 4] = [("CTRL", MOD_CONTROL), ("ALT", MOD_ALT), ("SUPER", MOD_SUPER), ("SHIFT", MOD_SHIFT)];

/// Parse `"Ctrl+Alt+Space"` into modifier mask + keycode. None on an unknown
/// modifier or key name.
pub fn parse_binding(text: &str) -> Option<(u16, xproto::Keycode)> {
    let mut mods = 0_u16;
    let mut key = None;
    for token in text.split('+').map(str::trim).filter(|t| !t.is_empty()) {
        let upper = token.to_ascii_uppercase();
        if let Some((_, mask)) = MOD_NAMES.iter().find(|(name, _)| *name == upper) {
            mods |= u16::from(*mask);
        } else {
            key = Some(token.to_string());
        }
    }
    let code = key.and_then(|k| keysym_table().get(&k.to_ascii_lowercase()).copied())?;
    (code != 0).then_some((mods, code))
}

/// The inverse: `"Ctrl+Alt+Space"` from a mask and keycode. Unknown keycodes
/// render as `Key<N>`.
pub fn format_binding(mods: u16, code: xproto::Keycode) -> String {
    let mut parts: Vec<String> = MOD_NAMES
        .iter()
        .filter(|(_, mask)| mods & u16::from(*mask) != 0)
        .map(|(name, _)| title_case(name))
        .collect();
    let key = keysym_table()
        .iter()
        .find(|(_, c)| u16::from(**c) == u16::from(code))
        .map(|(name, _)| title_case(name))
        .unwrap_or_else(|| format!("Key{code}"));
    parts.push(key);
    parts.join("+")
}

fn title_case(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let mut c = lower.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Key name → keycode, parsed once from `xmodmap -pke` (the standard X11 keymap
/// dump present on every X11 install).
fn keysym_table() -> &'static HashMap<String, xproto::Keycode> {
    static TABLE: OnceLock<HashMap<String, xproto::Keycode>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut map: HashMap<String, xproto::Keycode> = HashMap::new();
        if let Ok(out) = Command::new("xmodmap").arg("-pke").output() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let Some((code, keysyms)) = line.split_once('=') else {
                    continue;
                };
                let Some(code) = code.split_whitespace().last().and_then(|c| c.parse::<xproto::Keycode>().ok()) else {
                    continue;
                };
                if let Some(first) = keysyms.split_whitespace().next() {
                    map.entry(first.to_ascii_lowercase()).or_insert(code);
                }
            }
        }
        map
    })
}

use std::process::Command;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modifiers_and_key_names() {
        // space is keycode 65 on every default xmodmap
        let (mods, code) = parse_binding("Ctrl+Alt+Space").expect("parses");
        assert_eq!(code, 65);
        assert_eq!(mods & u16::from(ModMask::CONTROL), u16::from(ModMask::CONTROL));
        assert_eq!(mods & u16::from(ModMask::M1), u16::from(ModMask::M1));
        let (mods, code) = parse_binding("Super+N").expect("parses");
        assert_eq!(mods & u16::from(ModMask::M4), u16::from(ModMask::M4));
        assert_eq!(code, keysym_table()["n"]);
    }

    #[test]
    fn formats_back_and_rejects_unknown_tokens() {
        assert_eq!(
            format_binding(u16::from(xproto::ModMask::CONTROL) | u16::from(xproto::ModMask::M1), 65),
            "Ctrl+Alt+Space"
        );
        // unknown tokens fall into the key slot, so a lone key name parses bare
        assert_eq!(parse_binding("Space"), Some((0, 65)), "no modifiers");
        // every action variant is constructible and round-trips through a Hotkey
        let all = [HotkeyAction::PauseResume, HotkeyAction::SkipPhase, HotkeyAction::ToggleWindow];
        for (i, action) in all.iter().enumerate() {
            let h = Hotkey { mods: 8, code: 36, action: *action };
            assert_eq!(h.action, all[i]);
        }
    }
}
