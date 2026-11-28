//! What a read is told of live run state: the pulse's second half and every overlay. Contract:
//! `docs/rust/contracts/live-snapshot.md`; the pulse token and its states are in [`crate::live`].
//!
//! **The front holds MARS (M1), so run state is its own** ([`crate::mars::runs::Runs`]), fed by
//! the ACP it relays and by the dispatcher's `_mentis/live`. Nothing here polls or asks Python:
//! the poll of `/private/live` this replaced is gone. Nothing here is used for authority or a
//! write decision.

use std::sync::Arc;
use std::time::Duration;

use mentis_ops::overlay::Overlay;
use mentis_record::{Position, ReadClass, RecordReader};

use crate::live::{LiveMark, Liveness};
use crate::mars::runs::Runs;

/// Where the record stands now, or `None` if that can't be said. Blocking.
pub type Sampler = Arc<dyn Fn() -> Option<Position> + Send + Sync>;

/// What a pulse is told, at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub state: Liveness,
    /// The hash held, whatever the state.
    pub hash: Option<String>,
    pub age: Option<Duration>,
}

impl Seen {
    pub fn mark(&self) -> Option<LiveMark> {
        LiveMark::of(self.state, self.age)
    }
}

/// Live state for the front's whole life.
pub struct Snapshots {
    runs: Arc<Runs>,
    sampler: Option<Sampler>,
}

impl std::fmt::Debug for Snapshots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshots")
            .field("version", &self.runs.version())
            .field("sampled", &self.sampler.is_some())
            .finish_non_exhaustive()
    }
}

impl Snapshots {
    /// Live state held here: `runs` is the front's, and each overlay is marked with where `record`
    /// stood just before its rows were copied.
    pub fn held(runs: Arc<Runs>, record: Arc<dyn RecordReader>) -> Self {
        let sampler: Sampler = Arc::new(move || {
            let scope = record.read_scope(ReadClass::Foreground).ok()?;
            Some(scope.position())
        });
        Self {
            runs,
            sampler: Some(sampler),
        }
    }

    /// [`Snapshots::held`] with no record to sample: every overlay has no marker, so any overlay
    /// that would change an answer forwards. For the cross-crate seam test, which is a separate
    /// crate; a front always samples.
    #[doc(hidden)]
    pub fn held_without_record_for_server_test(runs: Arc<Runs>) -> Self {
        Self {
            runs,
            sampler: None,
        }
    }

    /// The front's own run state.
    pub fn runs(&self) -> &Arc<Runs> {
        &self.runs
    }

    /// What a read that shows live state joins to the record. The position is sampled first and
    /// the rows copied after, so a durable change between the two is after the marker and the read
    /// it changes forwards. A record that can't be read gives no marker, and the same.
    pub fn overlay(&self) -> Overlay {
        let marker = self.sampler.as_ref().and_then(|sample| sample());
        let (active, observed) = self.runs.observed();
        Overlay::from_decoded_poll_for_server(Some(active), Some(observed), marker)
    }

    /// A pulse asks: always fresh, with the hash of what is held now.
    pub fn asked(&self) -> Seen {
        Seen {
            state: Liveness::Fresh,
            hash: Some(self.runs.hash()),
            age: Some(Duration::ZERO),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: Position = Position {
        entry: 1,
        operational: 2,
        delivery: 3,
    };

    fn dispatch(run: &str, reference: &str) -> String {
        serde_json::json!({
            "instances": [["inst-1", "busy"]],
            "runs": [{"run": run, "instance": "inst-1", "opened_at": 10.5,
                      "performing_since": 11.0, "ended_at": null, "stop": null,
                      "outcome": null, "permissions": []}],
            "active": [{"reference": reference, "participant": "ent-p", "conversation": "ent-c",
                        "runtime": "claude", "persona": null, "for_expectation": "ent-e"}],
        })
        .to_string()
    }

    fn sampled(runs: Arc<Runs>, sampler: Sampler) -> Snapshots {
        Snapshots {
            runs,
            sampler: Some(sampler),
        }
    }

    #[test]
    fn a_held_pulse_is_always_fresh_and_its_hash_moves_with_the_runs() {
        let runs = Arc::new(Runs::new());
        let snapshots = sampled(runs.clone(), Arc::new(|| Some(AT)));
        let nothing = snapshots.asked();
        assert_eq!(nothing.state, Liveness::Fresh);
        assert_eq!(nothing.age, Some(Duration::ZERO));
        assert!(nothing.mark().is_none(), "a fresh answer has Python's shape");
        assert_eq!(snapshots.asked(), nothing, "asking moves nothing");

        runs.dispatch(1, &dispatch("opr-1", "exe-1")).unwrap();
        let moved = snapshots.asked();
        assert_eq!(moved.state, Liveness::Fresh);
        assert_ne!(moved.hash, nothing.hash);

        runs.client_gone(1);
        assert_eq!(snapshots.asked().hash, nothing.hash, "what went with its client");
    }

    #[test]
    fn each_overlay_samples_the_record_a_pulse_does_not_and_no_record_samples_nothing() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let runs = Arc::new(Runs::new());
        runs.dispatch(1, &dispatch("opr-1", "exe-1")).unwrap();
        let samples = Arc::new(AtomicUsize::new(0));
        let counted = samples.clone();
        let held = sampled(
            runs.clone(),
            Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                Some(AT)
            }),
        );
        held.overlay();
        held.overlay();
        assert_eq!(samples.load(Ordering::SeqCst), 2, "one per overlay");
        held.asked();
        assert_eq!(samples.load(Ordering::SeqCst), 2, "none per pulse");
        let markerless = Snapshots::held_without_record_for_server_test(runs);
        assert!(markerless.sampler.is_none());
        markerless.overlay();
    }

    #[test]
    fn held_state_debug_says_nothing_live() {
        let secret = "held-live-secret-98ca";
        let runs = Arc::new(Runs::new());
        runs.dispatch(1, &dispatch("opr-1", secret)).unwrap();
        let snapshots = sampled(runs, Arc::new(|| Some(AT)));
        assert!(!format!("{snapshots:?}").contains(secret));
    }
}
