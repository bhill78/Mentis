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
    "the authority in force could not be read",
    "the objects a reply references could not be read",
    "the Source step panicked",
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
///
/// ONLY WHERE THIS FRONT ANSWERS THE OP (coordinator, 12-04 09:00): the evidence is a front that
/// names every writer family. A reason met once the op is known ([`RETIRED_AT_NATIVE_OP`]) is
/// only ever met for an op this front answers -- a read, or a write whose family it names -- so it
/// is retired wherever it occurs. A reason met before the op is read ([`RETIRED_BEFORE_OP`]) could
/// be any op's, including one whose family is not named and which Python still answers, so it is
/// retired only where the front names every family the door writes ([`retired_at_worker`]'s
/// `every_family`); elsewhere it reaches Python as before.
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

/// The retired reasons the door meets before it knows the op (`front/door.rs::answer`, `asked`).
pub const RETIRED_BEFORE_OP: &[&str] = &[
    "framing",
    "body not whole",
    "no grant",
    "content type",
    "json",
];

/// The retired reasons the door meets only once the op is one it answers: `asked` has accepted it
/// (a read, or a write whose family is named), and every write door and job comes after that.
pub const RETIRED_AT_NATIVE_OP: &[&str] = &[
    "the write job forwarded",
    "args",
    "repr",
    "arguments pyjson can't hold",
    "a write with no op_key",
    "transient scope",
];

/// Whether the agent door answers `why` itself rather than handing it to Python. `every_family`:
/// this front names every family the agent door writes (`front/door.rs::names_every_family`).
pub fn retired_at_worker(why: &str, every_family: bool) -> bool {
    RETIRED_AT_NATIVE_OP.contains(&why) || (every_family && RETIRED_BEFORE_OP.contains(&why))
}

/// What a front with Python attached answers itself, for [`retired_route_answered_here`].
pub struct Natively<'a> {
    /// `MENTIS_DISPATCH=rust`: this front starts and drains agent runs.
    pub dispatch: bool,
    /// MARS is configured, so `/api/capacity` is asked of it here.
    pub mars: bool,
    /// `MENTIS_WRITE_DOOR=rust`: the front holds the one writer.
    pub write_door: bool,
    /// `MENTIS_RUST_WRITES` names this family.
    pub writes: &'a dyn Fn(&str) -> bool,
}

/// Whether a route whose Python handler the table retires (`python_handler: false`) is one this
/// front actually answers natively, so that a case it does not answer may end here. Where it is
/// not -- its family, dispatcher or MARS not enabled here -- the case goes to an attached Python as
/// before the retirement (coordinator, 12-04 09:00: TEST's counters cover only a front naming
/// every family). A route not listed here keeps Python: nothing retires it by default.
///
/// The reads listed last answer from the record alone: their handlers see no family, dispatcher or
/// MARS (`handlers::Context`), so every case they leave is a request shape. The write routes above
/// state their exact family gates; no retired route goes through `entry_writes` or `erasure`.
pub fn retired_route_answered_here(id: &str, here: &Natively<'_>) -> bool {
    match id {
        // `front/post.rs::post`: a post that asks an agent (or answers a choice) is answered here
        // only with the native dispatcher and `posting`, and every write needs the one writer.
        "conversation-turns-compat" => here.dispatch && here.write_door && (here.writes)("posting"),
        "fluid-conversation-open-compat" => {
            here.write_door && (here.writes)("conversation_writes")
        }
        "conversation-participants-compat" => here.write_door && (here.writes)("participants"),
        "artifact-stage-compat" => here.write_door && (here.writes)("artifacts"),
        // `front/connection.rs`: answered at the connection only where MARS is configured.
        "capacity" => here.mars,
        // `handlers/working.rs::unheld`: a drain Python's dispatcher reports is Python's to word.
        "working" | "activity" => here.dispatch,
        "pulse"
        | "conversation-fields"
        | "latest"
        | "turns"
        | "thread-view"
        | "needs-you-items"
        | "fluid-conversations"
        | "changes"
        | "anchors"
        | "api-participants"
        | "brain-identity"
        | "ladder-adopted"
        | "ladder-items"
        | "fluid-participants"
        | "magnet-collection-new"
        | "posts"
        | "artifact-serve"
        | "execution"
        | "magnet-collection"
        | "magnet-perspectives"
        | "magnet-perspective"
        | "magnet-perspective-history"
        | "magnet-perspective-intent"
        | "references"
        | "api-conversations"
        | "needs-you-brain"
        | "needs-you-about"
        | "fluid-runs"
        | "work"
        | "record-who"
        | "presentation"
        | "presentation-picture" => true,
        _ => false,
    }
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
        assert_eq!(
            of_door("the authority in force could not be read"),
            Class::Availability
        );
        assert_eq!(
            of_door("the objects a reply references could not be read"),
            Class::Availability
        );
        assert_eq!(of_door("the Source step panicked"), Class::Availability);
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
            assert!(retired_at_worker(why, true), "{why}");
        }
        // The two halves are the whole list, and neither overlaps the other.
        let mut halves: Vec<&str> = RETIRED_BEFORE_OP
            .iter()
            .chain(RETIRED_AT_NATIVE_OP)
            .copied()
            .collect();
        let mut whole = RETIRED_AT_WORKER.to_vec();
        halves.sort_unstable();
        whole.sort_unstable();
        assert_eq!(halves, whole);
        // Where some family is not named, a reason met before the op is read is Python's still.
        for why in RETIRED_BEFORE_OP {
            assert!(!retired_at_worker(why, false), "{why}");
        }
        for why in RETIRED_AT_NATIVE_OP {
            assert!(retired_at_worker(why, false), "{why}");
        }
        // Still forwarded on TEST, or functional, or the grant bridge's: they stay.
        for kept in [
            "not owned",
            "op",
            // Python's answer is the 421 the front's own doors give (`answers::refused_host`).
            "corpus",
            "a Magnet scope Python confines",
            "a session's grant",
            "a scope whose reach is Python's",
            "no participant",
            "no identity mirrored",
            "no writer",
            "record unreadable",
        ] {
            assert!(!retired_at_worker(kept, true), "{kept}");
            assert!(!retired_at_worker(kept, false), "{kept}");
        }
    }

    /// The retired routes (`route_table`'s shipped default): every one is answered here by a
    /// front configured as TEST and DAY-TO-DAY are; with Python attached and nothing enabled only
    /// the record-only reads are, and each gate opens exactly its own routes.
    #[test]
    fn a_retired_route_is_answered_here_only_where_its_family_and_dispatcher_are() {
        const RETIRED: [&str; 21] = [
            "pulse",
            "conversation-fields",
            "capacity",
            "conversation-turns-compat",
            "activity",
            "latest",
            "turns",
            "thread-view",
            "needs-you-items",
            "fluid-conversations",
            "changes",
            "anchors",
            "api-participants",
            "brain-identity",
            "ladder-adopted",
            "ladder-items",
            "fluid-participants",
            "magnet-collection-new",
            "working",
            "presentation",
            "presentation-picture",
        ];
        const KEPT_FOR_PYTHON: [&str; 18] = [
            "posts",
            "fluid-conversation-open-compat",
            "artifact-stage-compat",
            "artifact-serve",
            "execution",
            "magnet-collection",
            "magnet-perspectives",
            "magnet-perspective",
            "magnet-perspective-history",
            "magnet-perspective-intent",
            "references",
            "api-conversations",
            "needs-you-brain",
            "needs-you-about",
            "conversation-participants-compat",
            "fluid-runs",
            "work",
            "record-who",
        ];
        let core: Vec<&str> = mentis_install::runtime::CORE_WRITES.split(',').collect();
        let core_writes = |family: &str| core.contains(&family);
        let none = |_: &str| false;
        let configured = Natively {
            dispatch: true,
            mars: true,
            write_door: true,
            writes: &core_writes,
        };
        for id in RETIRED {
            assert!(retired_route_answered_here(id, &configured), "{id}");
        }
        let gated = [
            "conversation-turns-compat",
            "capacity",
            "working",
            "activity",
        ];
        let bare = Natively {
            dispatch: false,
            mars: false,
            write_door: false,
            writes: &none,
        };
        for id in RETIRED {
            assert_eq!(
                retired_route_answered_here(id, &bare),
                !gated.contains(&id),
                "{id}"
            );
        }
        // `MENTIS_DISPATCH=rust` alone (npaccept's reference server): reads with a drain, no post.
        let dispatch_only = Natively {
            dispatch: true,
            mars: true,
            write_door: false,
            writes: &none,
        };
        assert!(!retired_route_answered_here(
            "conversation-turns-compat",
            &dispatch_only
        ));
        assert!(retired_route_answered_here("working", &dispatch_only));
        assert!(retired_route_answered_here("activity", &dispatch_only));
        assert!(retired_route_answered_here("capacity", &dispatch_only));
        // Each of the post's three conditions is needed.
        let posting = |family: &str| family == "posting";
        for (dispatch, write_door, writes) in [
            (false, true, &posting as &dyn Fn(&str) -> bool),
            (true, false, &posting),
            (true, true, &none),
        ] {
            let here = Natively {
                dispatch,
                mars: true,
                write_door,
                writes,
            };
            assert!(!retired_route_answered_here(
                "conversation-turns-compat",
                &here
            ));
        }
        let post = Natively {
            dispatch: true,
            mars: false,
            write_door: true,
            writes: &posting,
        };
        assert!(retired_route_answered_here(
            "conversation-turns-compat",
            &post
        ));
        assert!(!retired_route_answered_here("capacity", &post));
        // A route not retired by evidence is never answered here by this rule.
        for id in ["work-detail", "worker", "personas", "source-list"] {
            assert!(!retired_route_answered_here(id, &configured), "{id}");
        }
        // KEPT FOR PYTHON (coordinator 12-05 00:25, R2 blocker): each of these handlers can still
        // decline a case on a real record (production's front.log forwards `work`, `references`,
        // `api-conversations`), so with Python attached such a case reaches Python, never a
        // terminal "not supported" answer. `docs/rust/PY-RETIREMENT.md`, "R2 correction".
        for id in KEPT_FOR_PYTHON {
            assert!(!retired_route_answered_here(id, &configured), "{id}");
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
