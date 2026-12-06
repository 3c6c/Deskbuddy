//! Care nudges: after a stretch of continuous activity, a small reminder to look after
//! yourself — water, blinking, posture. Five minutes without input counts as a break.

use std::time::Duration;

/// No input for this long is a break: the active stretch starts over.
pub const BREAK: Duration = Duration::from_secs(300);

pub const MESSAGES: [&str; 12] = [
    "Drink some water 💧",
    "Remember to blink",
    "Look at something 20 feet away for 20 seconds",
    "Roll your shoulders back",
    "Unclench your jaw",
    "Sit up straight",
    "Take three slow breaths",
    "Stretch your neck, side to side",
    "Stand up for a minute",
    "Relax your hands and wrists",
    "Check your posture",
    "Have a sip of water",
];

pub struct Nudger {
    /// Continuous activity since the last nudge or break.
    active: Duration,
    /// How much activity the next nudge waits for.
    gap: Duration,
    /// The last message shown, so the next one differs.
    last: usize,
}

/// A gap of 30–60 minutes from a random number.
fn gap(random: u64) -> Duration {
    Duration::from_secs(30 * 60 + random % (30 * 60 + 1))
}

impl Nudger {
    pub fn new(random: u64) -> Self {
        Nudger { active: Duration::ZERO, gap: gap(random), last: MESSAGES.len() }
    }

    /// Focus time: care nudges hold off entirely — the pomodoro's break is the care
    /// moment. Calling this every frame while a focus runs keeps the desk-time
    /// count from accumulating.
    pub fn suppress(&mut self) {
        self.active = Duration::ZERO;
    }

    /// `elapsed` since the last call, `idle` since the last input (None: unknown, counted
    /// as active). Returns the message when a nudge is due.
    pub fn tick(&mut self, elapsed: Duration, idle: Option<Duration>, random: u64) -> Option<&'static str> {
        if idle.is_some_and(|i| i >= BREAK) {
            self.active = Duration::ZERO;
            return None;
        }
        // only the part of the interval with input in it counts
        self.active += elapsed.saturating_sub(idle.unwrap_or(Duration::ZERO));
        if self.active < self.gap {
            return None;
        }
        self.active = Duration::ZERO;
        self.gap = gap(random);
        // never the same message twice in a row
        let mut pick = (random % MESSAGES.len() as u64) as usize;
        if pick == self.last {
            pick = (pick + 1) % MESSAGES.len();
        }
        self.last = pick;
        Some(MESSAGES[pick])
    }
}

/// A care action for a break, at random.
pub fn break_line() -> &'static str {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_millis();
    MESSAGES[(ms as usize) % MESSAGES.len()]
}

/// A random number without a dependency: std's hasher keys are random per instance.
pub fn random() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn gaps_are_between_half_an_hour_and_an_hour() {
        assert_eq!(gap(0), 30 * MIN);
        assert_eq!(gap(30 * 60), 60 * MIN);
        assert!((0..1000).map(|_| gap(random())).all(|g| (30 * MIN..=60 * MIN).contains(&g)));
    }

    #[test]
    fn a_nudge_comes_after_the_gap_of_activity() {
        let mut n = Nudger::new(0); // 30 min gap
        for _ in 0..29 {
            assert_eq!(n.tick(MIN, Some(Duration::ZERO), 0), None);
        }
        assert!(n.tick(MIN, Some(Duration::ZERO), 0).is_some());
        assert_eq!(n.tick(MIN, Some(Duration::ZERO), 0), None, "the count starts over");
    }

    #[test]
    fn five_minutes_away_is_a_break_and_starts_over() {
        let mut n = Nudger::new(0);
        for _ in 0..25 {
            n.tick(MIN, Some(Duration::ZERO), 0);
        }
        assert_eq!(n.tick(MIN, Some(BREAK), 0), None);
        for _ in 0..29 {
            assert_eq!(n.tick(MIN, Some(Duration::ZERO), 0), None, "25 minutes before the break don't count");
        }
        assert!(n.tick(MIN, None, 0).is_some(), "unknown idle counts as active");
    }

    #[test]
    fn focus_time_does_not_count_toward_desk_care() {
        let mut n = Nudger::new(0); // 30 min gap
        // ten minutes of focus: suppressed, no time accrues, the count stays at zero
        for _ in 0..10 {
            n.suppress();
            assert_eq!(n.tick(Duration::ZERO, Some(Duration::ZERO), 0), None);
        }
        // after the focus, the desk-time count starts over
        for _ in 0..29 {
            assert_eq!(n.tick(MIN, Some(Duration::ZERO), 0), None);
        }
        assert!(n.tick(MIN, Some(Duration::ZERO), 0).is_some());
    }

    #[test]
    fn break_lines_are_care_messages() {
        assert!(MESSAGES.contains(&break_line()));
    }

    #[test]
    fn the_same_message_never_comes_twice_in_a_row() {
        let mut n = Nudger::new(0);
        let first = n.tick(60 * MIN, None, 0).unwrap();
        let second = n.tick(60 * MIN, None, 0).unwrap();
        assert_ne!(first, second);
    }
}
