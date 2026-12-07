//! Record-derived awareness for an already authenticated run. This is not operation authority.
//!
//! The worker door binds the opaque live grant to this Brain before constructing
//! `artifacts::Grant` (which intentionally has no caller-supplied corpus field). Keep that
//! owner/corpus constraint outside this internal Conversation exception. Revocation remains
//! the live grant table's responsibility; durable run ends are checked again here.

use std::path::Path;

use mentis_record::ReadScope;

use crate::agent_post_intake::{self, Designated};
use crate::artifacts::{Grant, R, Rec, Stop};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadAccess {
    Caretaker {
        owner: String,
        designation: String,
        participant: String,
    },
    Ordinary {
        reason: &'static str,
    },
    Unresolved {
        reason: &'static str,
        detail: String,
        candidates: Vec<String>,
    },
}

impl ReadAccess {
    pub fn is_caretaker(&self) -> bool {
        matches!(self, Self::Caretaker { .. })
    }
}

fn ordinary(reason: &'static str) -> ReadAccess {
    ReadAccess::Ordinary { reason }
}

/// Read only, in the same transaction as the evidence admission. Never cache this across calls,
/// put it on a child grant, or use it to admit an operation.
pub(crate) fn caretaker(rec: &mut Rec<'_, '_>, grant: &Grant) -> R<ReadAccess> {
    // A manual session must not acquire awareness even if it somehow names the Participant.
    if grant.scope == crate::session_grant::SESSION_SCOPE {
        return Ok(ordinary("a hand-started session is not a Caretaker run"));
    }
    let (Some(participant), Some(execution), Some(runtime), Some(request), Some(here), Some(run)) = (
        grant.participant.as_deref().filter(|s| !s.is_empty()),
        grant.execution.as_deref().filter(|s| !s.is_empty()),
        grant.runtime.as_deref().filter(|s| !s.is_empty()),
        grant.expectation.as_deref().filter(|s| !s.is_empty()),
        grant.conversation.as_deref().filter(|s| !s.is_empty()),
        grant.run.as_deref().filter(|s| !s.is_empty()),
    ) else {
        return Ok(ordinary("missing authenticated run identity"));
    };
    let (Some(start), Some(asked)) = (rec.act(Some(run))?, rec.expectation(Some(request))?) else {
        return Ok(ordinary("run or request is absent from this corpus"));
    };
    if !start.is("execution-started")
        || start.actor.as_deref() != Some(participant)
        || start.execution.as_deref() != Some(execution)
        || start.runtime.as_deref() != Some(runtime)
        || start.caused_by.as_deref() != Some(request)
        || start.conversation.as_deref() != Some(here)
        || asked.conversation.as_deref() != Some(here)
        || asked.turn.as_deref().is_none_or(str::is_empty)
        || start.turn != asked.turn
    {
        return Ok(ordinary(
            "run identity does not match this corpus's committed start",
        ));
    }
    // A reused execution cannot reuse an earlier run's identity, even before a stale grant is
    // retired at the outer door. An end need not carry execution to end its named start.
    if rec.children(run)?.iter().any(|act| {
        matches!(
            act.act.as_str(),
            "execution-stop-asked" | "result-returned" | "delivery-failed" | "result-recovered"
        )
    }) || rec
        .of_execution(execution)?
        .iter()
        .any(|act| act.seq > start.seq && act.is("execution-started"))
    {
        return Ok(ordinary(
            "run has ended, was stopped, or its execution was reused",
        ));
    }
    let Some(owner) = crate::turns::owner(rec)?.filter(|s| !s.is_empty()) else {
        return Ok(ReadAccess::Unresolved {
            reason: "owner is unresolved",
            detail: "this Brain has no recorded owner".into(),
            candidates: Vec::new(),
        });
    };
    Ok(match agent_post_intake::designated(rec)? {
        Designated::Carries {
            designation,
            participant: designated,
            ..
        } if designated == participant => ReadAccess::Caretaker {
            owner,
            designation,
            participant: designated,
        },
        Designated::Carries { .. } => ordinary("run Participant is not the designated Caretaker"),
        Designated::Nobody {
            reason,
            detail,
            candidates,
        } => ReadAccess::Unresolved {
            reason,
            detail,
            candidates,
        },
    })
}

/// Inspect awareness using an existing trusted read scope. This helper authenticates no token:
/// production consumers use `caretaker` after the worker door's corpus/live-grant checks.
pub fn read(scope: &mut dyn ReadScope, root: &Path, grant: &Grant) -> Result<ReadAccess, String> {
    caretaker(&mut Rec::reading(scope, root), grant).map_err(|stop| match stop {
        Stop::Forward(reason) => reason.to_owned(),
        Stop::Write(error) => error.to_string(),
    })
}
