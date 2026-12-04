//! Every forward of a request Rust owns, by class, and every busy answer Rust gave instead
//! (owner, 2026-11-29; `contracts/route-table.md`, "Forwards, by class").
//!
//! There are two classes and **no third**: a request Rust owns goes to Python only because Rust
//! can't give Python's exact answer to that case yet (*compatibility*), or because Rust can't read
//! the Brain or reach the writer or its fence for it (*availability*). Being slow, busy or out of
//! time is never a reason: such a read is waited out within its lane's patience and then answered
//! busy (`crate::pressure`). The type has no variant for it, so no path here can forward for it.
//!
//! The latency log files each forward as `<route>:forward:<class>:<reason>` and each busy answer as
//! `<route>:busy:rust:<lane or reason>`, every ten seconds, and these counts are the same, for tests.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::lanes::Lane;

/// Why a request Rust owns went to Python.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Rust can't give Python's exact answer to this case yet.
    Compat,
    /// Rust can't read the Brain, or reach the writer or the fence, for it.
    Availability,
}

impl Class {
    pub const fn label(self) -> &'static str {
        match self {
            Class::Compat => "forward:compat",
            Class::Availability => "forward:availability",
        }
    }
}

/// The agent door's and the session door's reasons that are availability: the writer isn't
/// there, the record couldn't be read, or the fence (the Brain's claim and locks, Python's process
/// watch) can't be confirmed. Every other reason a door gives is a case Python answers.
const AVAILABILITY: &[&str] = &[
    "no writer",
    "record unreadable",
    "the write job panicked",
    "the writer did not take it",
    "claim unreadable",
    "claim busy",
    "serve lock unreadable",
    "serve lock held exclusive",
    "owner lock unreadable",
    "owner lock released",
    "another claim",
    "watch ended",
];

/// The agent door's (`POST /api/worker`) compatibility reasons that are RETIRED: answered here,
/// terminally (`answers::unsupported_shape`, nothing done), even where a Python upstream is
/// attached -- the answer the no-Python table already gives them. Each had no forward on TEST in
/// the counted span (27 releases, 12-02 to 12-04, 67,782 agent-door calls, every writer family
/// native) and the no-Python acceptance holds at the head; `docs/rust/PY-RETIREMENT.md` has the
/// counts. A reason is added here only with its counter evidence there.
///
/// Not here, deliberately: `not owned` and `op` (still forwarded on TEST); grant-shape reasons,
/// which go with the `X-Mentis-Native-Grant` bridge; reasons where Python may *answer* where Rust
/// would refuse (`corpus`, `a Magnet scope Python confines`, `an organising op the minted grant
/// lacks`); and failures to read, which are availability in all but name.
pub const RETIRED_AT_WORKER: &[&str] = &[
    // every writer `fwd(` (`front/door.rs::job_answered`)
    "the write job forwarded",
    // the request's own shape (`front/door.rs::answer`, `asked`, the write doors)
    "framing",
    "body not whole",
    "no grant",
    "content type",
    "json",
    "args",
    "repr",
    "arguments pyjson can't hold",
    "a write with no op_key",
    // obsolete: Quick Ask's scope, which nothing mints since `9ec81cff`
    "transient scope",
];

/// Whether the agent door answers `why` itself rather than handing it to Python.
pub fn retired_at_worker(why: &str) -> bool {
    RETIRED_AT_WORKER.contains(&why)
}

/// A door's reason, classed.
pub fn of_door(why: &str) -> Class {
    if AVAILABILITY.contains(&why) {
        Class::Availability
    } else {
        Class::Compat
    }
}

/// Since this front started.
#[derive(Debug, Default)]
pub struct Forwards {
    compat: AtomicUsize,
    availability: AtomicUsize,
    busy: [AtomicUsize; 4],
}

impl Forwards {
    pub fn forwarded(&self, class: Class) {
        match class {
            Class::Compat => &self.compat,
            Class::Availability => &self.availability,
        }
        .fetch_add(1, Ordering::Relaxed);
    }

    /// A Rust-owned request answered busy in `lane` rather than forwarded.
    pub fn busy(&self, lane: Lane) {
        self.busy[Lane::ALL.iter().position(|l| *l == lane).unwrap_or(0)]
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn count(&self, class: Class) -> usize {
        match class {
            Class::Compat => &self.compat,
            Class::Availability => &self.availability,
        }
        .load(Ordering::Relaxed)
    }

    pub fn busy_in(&self, lane: Lane) -> usize {
        self.busy[Lane::ALL.iter().position(|l| *l == lane).unwrap_or(0)].load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_door_s_reasons_are_classed_and_none_is_latency() {
        assert_eq!(of_door("no writer"), Class::Availability);
        assert_eq!(of_door("claim busy"), Class::Availability);
        for compat in [
            "framing",
            "op",
            "not owned",
            "transient scope",
            "behind",
            "repr",
        ] {
            assert_eq!(of_door(compat), Class::Compat, "{compat}");
        }
        // A busy writer or record is answered busy (`Door::Busy`), so it is no forward's reason.
        for busy in [
            super::super::door::WRITER_BUSY,
            super::super::door::READ_BUSY,
        ] {
            assert!(!AVAILABILITY.contains(&busy), "{busy}");
        }
    }

    #[test]
    fn retired_agent_door_reasons_are_compatibility_and_the_measured_ones_stay() {
        for why in RETIRED_AT_WORKER {
            // Availability is never retired: it is the core failing to read or write.
            assert_eq!(of_door(why), Class::Compat, "{why}");
            assert!(retired_at_worker(why), "{why}");
        }
        // Still forwarded on TEST, or functional, or the grant bridge's: they stay.
        for kept in [
            "not owned",
            "op",
            // Python's answer is the 421 the front's own doors give (`answers::refused_host`).
            "host",
            "corpus",
            "a Magnet scope Python confines",
            "an organising op the minted grant lacks",
            "a session's grant",
            "a scope whose reach is Python's",
            "no participant",
            "no identity mirrored",
            "the authority in force could not be read",
            "the objects a reply references could not be read",
            "the Source step panicked",
            "no writer",
            "record unreadable",
        ] {
            assert!(!retired_at_worker(kept), "{kept}");
        }
    }

    #[test]
    fn busy_answers_are_counted_by_lane() {
        let forwards = Forwards::default();
        forwards.busy(Lane::Agent);
        forwards.busy(Lane::Agent);
        forwards.busy(Lane::Interactive);
        forwards.forwarded(Class::Compat);
        assert_eq!(forwards.busy_in(Lane::Agent), 2);
        assert_eq!(forwards.busy_in(Lane::Interactive), 1);
        assert_eq!(forwards.busy_in(Lane::External), 0);
        assert_eq!(forwards.count(Class::Compat), 1);
        assert_eq!(forwards.count(Class::Availability), 0);
    }
}
