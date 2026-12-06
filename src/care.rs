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
    /// While a focus runs, nudges come every five minutes of work instead of the
    /// sparse everyday cadence.
    focus: bool,
}

/// A gap of 30–60 minutes from a random number.
fn gap(random: u64) -> Duration {
    Duration::from_secs(30 * 60 + random % (30 * 60 + 1))
}

/// While focusing: a nudge every five minutes of work.
const FOCUS_GAP: Duration = Duration::from_secs(5 * 60);

impl Nudger {
    pub fn new(random: u64) -> Self {
        Nudger { active: Duration::ZERO, gap: gap(random), last: MESSAGES.len(), focus: false }
    }

    /// Entering or leaving a focus: the cadence switches to a five-minute work
    /// rhythm — restarting the count, so the first nudge comes five minutes into
    /// the focus — and back to the sparse everyday gap.
    pub fn set_focus(&mut self, focus: bool, random: u64) {
        if self.focus != focus {
            self.focus = focus;
            self.active = Duration::ZERO;
            self.gap = if focus { FOCUS_GAP } else { gap(random) };
        }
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
        self.gap = if self.focus { FOCUS_GAP } else { gap(random) };
        // never the same message twice in a row
        let mut pick = (random % MESSAGES.len() as u64) as usize;
        if pick == self.last {
            pick = (pick + 1) % MESSAGES.len();
        }
        self.last = pick;
        Some(MESSAGES[pick])
    }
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
    fn a_focus_tightens_the_cadence_to_five_minutes_of_work() {
        let mut n = Nudger::new(30 * 60); // 60 min gap
        n.set_focus(true, 30 * 60);
        for _ in 0..4 {
            assert_eq!(n.tick(MIN, Some(Duration::ZERO), 0), None);
        }
        assert!(n.tick(MIN, Some(Duration::ZERO), 0).is_some(), "five minutes of focus nudges");
        // leaving the focus: the next gap is the everyday 30–60 min again
        n.set_focus(false, 0);
        for _ in 0..29 {
            assert_eq!(n.tick(MIN, Some(Duration::ZERO), 0), None);
        }
        assert!(n.tick(MIN, Some(Duration::ZERO), 0).is_some());
    }

    #[test]
    fn entering_focus_restarts_the_count_from_five_minutes() {
        let mut n = Nudger::new(0); // 30 min gap, 25 min already worked
        for _ in 0..25 {
            n.tick(MIN, Some(Duration::ZERO), 0);
        }
        // entering the focus restarts the count: the first nudge comes five
        // minutes into the focus, not instantly
        n.set_focus(true, 0);
        assert_eq!(n.tick(MIN, Some(Duration::ZERO), 0), None);
        assert!(n.tick(4 * MIN, Some(Duration::ZERO), 0).is_some(), "five minutes into the focus");
    }

    #[test]
    fn the_same_message_never_comes_twice_in_a_row() {
        let mut n = Nudger::new(0);
        let first = n.tick(60 * MIN, None, 0).unwrap();
        let second = n.tick(60 * MIN, None, 0).unwrap();
        assert_ne!(first, second);
    }
}
