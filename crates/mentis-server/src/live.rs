//! What a pulse says of live run state, and the pacing the grant mirror's poll keeps. Contract:
//! `docs/rust/contracts/live-snapshot.md`.
//!
//! The front holds MARS (M1), so live state is its own (`mars::runs::Runs`, read through
//! `front::snapshot`) and always fresh. The poll of Python's `/private/live` that `Liveness` and
//! [`LiveMark`] were made for is gone; both stay as the pulse's words, which a fresh answer never
//! adds to.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// An answer later than this is slow: the next poll waits longer, doubling up to its longest wait.
/// An answer within it puts polling back to its prompt wait.
pub const POLL_PROMPT: Duration = Duration::from_secs(1);
/// A poll unanswered this long is given up, and the next one asks on a new connection: the only
/// time a sent poll is abandoned.
pub const POLL_GIVE_UP: Duration = Duration::from_secs(30);

/// How long to wait before the next poll, by how the last ones went. Pure, so it is tested at
/// exact values. The grant mirror's position poll (`front::grants`) is its one user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace {
    /// Slow or failed answers in a row.
    slow: u32,
    /// The wait while answers are prompt.
    every: Duration,
    /// The longest wait, however slow.
    most: Duration,
}

impl Pace {
    /// Every `every` while answers are prompt, doubling per slow one up to `most`.
    pub const fn new(every: Duration, most: Duration) -> Self {
        Self {
            slow: 0,
            every,
            most,
        }
    }

    /// A poll came to something, `took` after it was sent. `answered` is a usable answer.
    pub fn heard(&mut self, answered: bool, took: Duration) {
        if answered && took <= POLL_PROMPT {
            self.slow = 0;
        } else {
            self.slow = self.slow.saturating_add(1).min(16);
        }
    }

    /// Whether the last answers were slow, so the next poll waits [`Pace::every`] from the answer.
    pub fn is_slow(&self) -> bool {
        self.slow > 0
    }

    /// The wait between polls: the prompt one, doubling per slow answer, at most the longest.
    pub fn every(&self) -> Duration {
        self.every
            .saturating_mul(1 << self.slow.min(8))
            .min(self.most)
    }
}
/// The live half of a pulse token while the state is [`Liveness::Unavailable`]. Constant, so a
/// reader rereads once on the way in and once on the way out, not on every beat. Readers only
/// compare it (`fluid/identity/activity.ts:146`).
pub const UNAVAILABLE_HASH: &str = "unavailable";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Liveness {
    Fresh,
    Stale,
    Unavailable,
}

/// `live` on a pulse's answer, added only when the state isn't fresh, so a fresh answer has
/// Python's shape. A listed additive difference: Fluid ignores it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveMark {
    pub state: Liveness,
    /// True age, idle time included. `None` with nothing held.
    pub age_ms: Option<u64>,
}

impl LiveMark {
    pub fn of(state: Liveness, age: Option<Duration>) -> Option<Self> {
        (state != Liveness::Fresh).then(|| Self {
            state,
            age_ms: age.map(|age| u64::try_from(age.as_millis()).unwrap_or(u64::MAX)),
        })
    }
}

/// The pulse token: the durable half this front read, and the live half as [`Liveness`] allows.
/// `held` is `None` with no snapshot held, which is always `Unavailable`.
pub fn pulse_token(durable: &str, state: Liveness, held: Option<&str>) -> String {
    let live = match (state, held) {
        (Liveness::Unavailable, _) | (_, None) => UNAVAILABLE_HASH,
        (_, Some(hash)) => hash,
    };
    format!("{durable}/{live}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    const EVERY: Duration = Duration::from_millis(500);
    const MOST: Duration = Duration::from_secs(4);

    #[test]
    fn polling_backs_off_while_slow_and_returns_on_a_prompt_answer() {
        let mut pace = Pace::new(EVERY, MOST);
        assert_eq!(pace.every(), EVERY);
        assert!(!pace.is_slow());
        pace.heard(true, Duration::from_millis(800));
        assert_eq!(
            pace.every(),
            EVERY,
            "late but prompt enough to stay fresh"
        );
        pace.heard(true, POLL_PROMPT + Duration::from_millis(1));
        assert_eq!(pace.every(), secs(1));
        pace.heard(false, Duration::ZERO);
        assert_eq!(pace.every(), secs(2));
        for _ in 0..40 {
            pace.heard(false, Duration::ZERO);
        }
        assert_eq!(pace.every(), MOST, "bounded");
        assert!(pace.is_slow());
        pace.heard(true, Duration::from_millis(10));
        assert_eq!(pace.every(), EVERY);
        assert!(!pace.is_slow());
    }
    #[test]
    fn a_fresh_answer_has_python_s_shape() {
        assert_eq!(LiveMark::of(Liveness::Fresh, Some(secs(1))), None);
        let stale = LiveMark::of(Liveness::Stale, Some(Duration::from_millis(2500)));
        assert_eq!(
            serde_json::to_string(&stale).unwrap(),
            r#"{"state":"stale","age_ms":2500}"#
        );
        let nothing_held = LiveMark::of(Liveness::Unavailable, None);
        assert_eq!(
            serde_json::to_string(&nothing_held).unwrap(),
            r#"{"state":"unavailable","age_ms":null}"#
        );
    }
    #[test]
    fn the_token_has_python_s_shape_and_says_unavailable_once() {
        let hash = Some("a1b2c3d4e5f6");
        assert_eq!(
            pulse_token("1.2.3", Liveness::Fresh, hash),
            "1.2.3/a1b2c3d4e5f6"
        );
        assert_eq!(
            pulse_token("1.2.3", Liveness::Stale, hash),
            "1.2.3/a1b2c3d4e5f6"
        );
        assert_eq!(
            pulse_token("1.2.3", Liveness::Unavailable, hash),
            "1.2.3/unavailable"
        );
        assert_eq!(
            pulse_token("1.2.3", Liveness::Unavailable, None),
            "1.2.3/unavailable"
        );
    }
}
