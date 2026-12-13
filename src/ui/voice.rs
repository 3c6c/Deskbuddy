//! Voice: speak DeskBuddy's lines through a configured TTS engine — ktts by default,
//! or a custom command template with a `{text}` placeholder. Each line category has
//! its own toggle; the spoken text is the notification text with emoji stripped.

use crate::tasks;
use rusqlite::Connection;
use serde_json;
use std::process::Command;

/// What kind of line is being spoken — each category has its own toggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Phase,
    Care,
    Buddy,
    Reminder,
    Recap,
}

pub struct Settings {
    pub on: bool,
    pub engine_custom: bool,
    pub command: String,
    /// Extra arguments appended to every ktts call (voice, speed — ktts-owned knobs).
    pub opts: Vec<String>,
    pub phases: bool,
    pub care: bool,
    pub buddy: bool,
    pub reminders: bool,
    pub recap: bool,
}

fn flag(db: &Connection, key: &str) -> bool {
    tasks::get_setting(db, key).as_deref() != Some("off")
}

pub fn settings(db: &Connection) -> Settings {
    Settings {
        on: flag(db, "voice_on"),
        engine_custom: tasks::get_setting(db, "voice_engine").as_deref() == Some("custom"),
        command: tasks::get_setting(db, "voice_command").unwrap_or_default(),
        opts: tasks::get_setting(db, "voice_opts")
            .unwrap_or_default()
            .split_whitespace()
            .map(String::from)
            .collect(),
        phases: flag(db, "voice_phases"),
        care: flag(db, "voice_care"),
        buddy: flag(db, "voice_buddy"),
        reminders: flag(db, "voice_reminders"),
        recap: flag(db, "voice_recap"),
    }
}

impl Settings {
    fn allows(&self, cat: Category) -> bool {
        match cat {
            Category::Phase => self.phases,
            Category::Care => self.care,
            Category::Buddy => self.buddy,
            Category::Reminder => self.reminders,
            Category::Recap => self.recap,
        }
    }

    /// The program to run and its arguments, with the line in place of `{text}`.
    fn command(&self, line: &str) -> Option<(String, Vec<String>)> {
        if self.engine_custom {
            let mut words: Vec<String> = self.command.split_whitespace().map(String::from).collect();
            let program = words.first().cloned()?;
            let args = words.drain(1..).map(|w| w.replace("{text}", line)).collect();
            Some((program, args))
        } else {
            let mut args = vec!["speak".to_string()];
            args.extend(self.opts.iter().cloned());
            args.push(line.to_string());
            Some(("ktts".to_string(), args))
        }
    }
}

/// Whether the ktts engine is currently speaking anything. When it is, Buddy stays
/// silent: the daemon queues overlapping lines, and the buddy never talks over the
/// model. Unknown state (ktts missing, unparsable reply) counts as idle — the speak
/// spawn fails quietly on its own in that case.
fn engine_busy() -> bool {
    let Ok(out) = Command::new("ktts").arg("status").output() else {
        return false;
    };
    status_busy(&String::from_utf8_lossy(&out.stdout))
}

/// `true` when a `ktts status` reply says the engine is mid-speech.
fn status_busy(json: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(json)
        .ok()
        .and_then(|v| v.get("speaking").and_then(|s| s.as_bool()))
        .unwrap_or(false)
}

/// Strip emoji and separators so the line reads cleanly, collapsing whitespace.
pub fn spoken(text: &str) -> String {
    let clean: String = text
        .chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ' || *c == '\n')
        .collect();
    clean.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Speak one line through the configured engine. False when voice is off, the
/// category is muted, or the engine is unavailable.
pub fn speak(db: &Connection, cat: Category, line: &str) -> bool {
    let s = settings(db);
    if !s.on || !s.allows(cat) {
        return false;
    }
    let line = spoken(line);
    if line.is_empty() {
        return false;
    }
    // the Kokoro model is speaking something: Buddy never talks over it
    if !s.engine_custom && engine_busy() {
        return false;
    }
    let Some((program, args)) = s.command(&line) else {
        return false;
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    crate::spawn_reaped(&program, &args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_strips_emoji_and_collapses_whitespace() {
        assert_eq!(spoken("Drink some water 💧"), "Drink some water");
        assert_eq!(spoken("Focus complete\nDrink some water"), "Focus complete Drink some water");
        assert_eq!(spoken("  spaced   out  "), "spaced out");
        assert_eq!(spoken("·"), "");
    }

    #[test]
    fn ktts_commands_carry_options_and_the_line() {
        let s = Settings {
            on: true,
            engine_custom: false,
            command: String::new(),
            opts: vec!["--voice".into(), "af_heart".into(), "--speed".into(), "0.9".into()],
            phases: true,
            care: true,
            buddy: true,
            reminders: true,
            recap: true,
        };
        let (program, args) = s.command("hello there").expect("ktts builds a command");
        assert_eq!(program, "ktts");
        assert_eq!(args.last().map(String::as_str), Some("hello there"));
        assert!(args.contains(&"--voice".to_string()) && args.contains(&"af_heart".to_string()));
    }

    #[test]
    fn custom_templates_substitute_the_text() {
        let s = Settings {
            on: true,
            engine_custom: true,
            command: "my-tts --lang en say {text}".into(),
            opts: vec![],
            phases: true,
            care: true,
            buddy: true,
            reminders: true,
            recap: true,
        };
        let (program, args) = s.command("good morning").expect("custom builds a command");
        assert_eq!(program, "my-tts");
        assert_eq!(args, vec!["--lang", "en", "say", "good morning"]);
    }

    #[test]
    fn status_json_reports_a_busy_engine() {
        assert!(status_busy(r#"{"error":null,"level":0.0,"speaking":true,"state":"warm"}"#));
        assert!(!status_busy(r#"{"error":null,"speaking":false,"state":"warm"}"#));
        assert!(!status_busy("not json at all"));
    }

    #[test]
    fn settings_gate_categories() {
        let db = tasks::open_in_memory().unwrap();
        let s = settings(&db);
        assert!(s.on && s.allows(Category::Phase) && s.allows(Category::Recap), "all on by default");
        tasks::set_setting(&db, "voice_reminders", "off").unwrap();
        let s = settings(&db);
        assert!(!s.allows(Category::Reminder), "muted category");
        tasks::set_setting(&db, "voice_on", "off").unwrap();
        let s = settings(&db);
        assert!(!s.on, "master off");
    }
}
