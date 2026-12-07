//! Record-derived awareness for an already authenticated run. This is not operation authority.
//!
//! The worker door binds the opaque live grant to this Brain before constructing
//! `artifacts::Grant` (which intentionally has no caller-supplied corpus field). Keep that
//! owner/corpus constraint outside this internal Conversation exception. Revocation remains
//! the live grant table's responsibility; durable run ends are checked again here.
//!
//! # Who reads as the Caretaker (the authority model; `mentis/read_access.py` is its twin)
//!
//! Caretaker awareness -- reading held evidence across Conversations, past ordinary
//! Conversation boundaries and evidence offering -- belongs to a run only when all three hold,
//! each read from the record, never from a name, a Persona or a claim:
//!
//! 1. EXECUTION IDENTITY. The grant is the live, authenticated grant of a dispatched run (never a
//!    hand-started session) whose committed `execution-started` act names the same Participant,
//!    execution, runtime, request, Conversation and Turn, and which has not ended, been stopped
//!    or had its execution reused.
//! 2. DESIGNATION. That Participant is the one the Brain's single standing intake designation
//!    names (`agent_post_intake::designated`), in a Brain with a recorded owner. The Persona the
//!    run wears is NOT consulted: a Persona is chosen by whoever asks, so it can confer nothing.
//! 3. STEWARDSHIP SCOPE. The request the run carries lies in the Caretaker's stewardship
//!    ([`stewardship`]): walking its request lineage upward, every request is the Caretaker's own
//!    (a Caretaker line: the Caretaker delegating to itself, or work the Caretaker recorded in a
//!    run that was itself in scope) until one the OWNER asked for (a post, a continuation, an
//!    intake request addressed to nobody, or a finding the owner explicitly chose to pursue and
//!    nobody else picked up). A request PICKED UP is judged first by its latest pick-up: by the
//!    owner, in scope; by the Caretaker in a run of its own, follow that run's request; by
//!    anybody else, out. A request any other Participant asked for -- a delegation, an agent's
//!    post, a finding it recorded -- ends the walk out of scope, whoever asked that Participant. So nobody acquires
//!    the Caretaker's reach by delegating to the Caretaker, with any Persona: that run reads as
//!    an ordinary agent, with what its requester offered it. And what an in-scope run returns
//!    flows back only up a line whose every requester is the Caretaker or the owner.
//!
//! What awareness reaches is decided in `artifacts::reachable`: ordinary Conversation
//! boundaries, offering and agent-chosen restrictions do not bind it; the owner's own
//! restriction of work (owner-marked confidentiality), erasure/purge, missing or corrupt bytes,
//! and the connector/credential boundary (acquired material keeps `read_source`) still do.
//! Deleted material is read marked, and is never handed on.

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
        /// Where the stewardship walk found the owner's word: the request the owner asked for
        /// (or the finding the owner chose to pursue) at the top of this Caretaker line.
        origin: String,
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
    let key = format!(
        "{}\u{1f}{:?}\u{1f}{:?}\u{1f}{:?}\u{1f}{:?}\u{1f}{:?}\u{1f}{:?}",
        grant.scope,
        grant.participant,
        grant.execution,
        grant.runtime,
        grant.expectation,
        grant.conversation,
        grant.run
    );
    if let Some((held, access)) = &rec.read_access
        && *held == key
    {
        return Ok(access.clone());
    }
    let access = resolved(rec, grant)?;
    rec.read_access = Some((key, access.clone()));
    Ok(access)
}

fn resolved(rec: &mut Rec<'_, '_>, grant: &Grant) -> R<ReadAccess> {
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
        } if designated == participant => match stewardship(rec, request, &owner, &designated)? {
            Ok(origin) => ReadAccess::Caretaker {
                owner,
                designation,
                participant: designated,
                origin,
            },
            Err(reason) => ordinary(reason),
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

/// How far up a request lineage the stewardship walk reads. A real line is a handful of levels.
const MOST_LEVELS: usize = 64;

/// STEWARDSHIP SCOPE: `Ok(origin)` when `request` lies in the designated Caretaker's stewardship,
/// else `Err(why)`. See the module comment for the rule. Read-only, bounded, fail-closed: a
/// lineage that leaves the record, loops, or runs past [`MOST_LEVELS`] is out of scope.
///
/// Each request is judged by WHO ASKED FOR IT, read as `delegate` reads it: its `actor`, except a
/// finding the owner explicitly chose to pursue (`owner_selected`), which the owner asked for.
/// Acts between requests (an outcome that recorded discovered work, say) are walked through by
/// `caused_by` and judge nothing. A request the Caretaker recorded with no request above it is
/// followed to the run it was recorded in (its `execution`'s start), so work the Caretaker
/// originates is in scope exactly when the run that originated it was.
pub(crate) fn stewardship(
    rec: &mut Rec<'_, '_>,
    request: &str,
    owner: &str,
    caretaker: &str,
) -> R<Result<String, &'static str>> {
    let mut seen: Vec<String> = Vec::new();
    let mut cur = Some(request.to_owned());
    while let Some(id) = cur.take().filter(|c| !c.is_empty()) {
        if seen.contains(&id) || seen.len() >= MOST_LEVELS {
            return Ok(Err("the request lineage loops or is too deep to read as stewardship"));
        }
        seen.push(id.clone());
        let Some(act) = rec.act(Some(&id))? else {
            return Ok(Err("the request lineage leaves the record"));
        };
        if !act.is(crate::turns::EXPECTATION) {
            cur = act.caused_by.clone();
            continue;
        }
        // A PICKED-UP REQUEST IS CARRIED FOR WHOEVER PICKED IT UP (review B1, 2026-12-07): the
        // picker chooses the carrier and the instructions, and the results belong to the picker's
        // Work (`picked_up_under`). So the LATEST pick-up is judged first, before the request's
        // own actor and before the owner's choice to pursue it: by the owner, in scope; by the
        // Caretaker, from a run of its own, the walk continues to the request that run carried;
        // by anybody else, out -- whatever the owner chose, and whatever standing follow-up
        // permission let it be picked up.
        if let Some(last) = crate::artifacts::pick_ups(rec, &act)?.pop() {
            match last.actor.as_deref() {
                Some(who) if who == owner => return Ok(Ok(act.id)),
                Some(who) if who == caretaker => {
                    let under = last.detail_text("picked_up_under")?;
                    let execution = last.detail_text("execution")?.or(last.execution.clone());
                    match run_request(rec, execution.as_deref(), last.seq, caretaker)? {
                        Some(carried) if Some(&carried) == under.as_ref() => {
                            cur = Some(carried);
                            continue;
                        }
                        _ => {
                            return Ok(Err(
                                "the Caretaker picked this up in no run of its own carrying the \
                                 request it was picked up under",
                            ));
                        }
                    }
                }
                _ => {
                    return Ok(Err(
                        "another Participant picked this request up for the Caretaker: it reads \
                         as an ordinary agent's",
                    ));
                }
            }
        }
        // Nobody picked it up: the owner's own choice to pursue a finding is the owner's word.
        if crate::artifacts::is_finding(rec, &act)?
            && let Some(chosen) = crate::session_work::owner_selected(rec, &act.id)?
            && rec.act(Some(&chosen))?.and_then(|a| a.actor).as_deref() == Some(owner)
        {
            return Ok(Ok(act.id));
        }
        match act.actor.as_deref() {
            Some(who) if who == owner => return Ok(Ok(act.id)),
            Some(who) if who == caretaker => {
                if act.caused_by.as_deref().is_some_and(|c| !c.is_empty()) {
                    cur = act.caused_by.clone();
                    continue;
                }
                // Recorded by the Caretaker with no request above it: the run it was recorded in.
                if act.execution.as_deref().is_none_or(str::is_empty) {
                    return Ok(Err(
                        "a request the Caretaker recorded outside any run of its own",
                    ));
                }
                let Some(carried) =
                    run_request(rec, act.execution.as_deref(), act.seq, caretaker)?
                else {
                    return Ok(Err(
                        "a request the Caretaker recorded in no run of its own the record holds",
                    ));
                };
                cur = Some(carried);
            }
            _ => {
                return Ok(Err(
                    "the request was asked of the Caretaker by another Participant, not by the \
                     owner or a Caretaker line: it reads as an ordinary agent's",
                ));
            }
        }
    }
    Ok(Err("the request lineage names no request"))
}

/// The request carried by the Caretaker's own run of `execution` that was current at `seq` (its
/// last `execution-started` before it, which must be the Caretaker's), or `None`.
fn run_request(
    rec: &mut Rec<'_, '_>,
    execution: Option<&str>,
    seq: i64,
    caretaker: &str,
) -> R<Option<String>> {
    let Some(execution) = execution.filter(|e| !e.is_empty()) else {
        return Ok(None);
    };
    let started = rec
        .of_execution(execution)?
        .into_iter()
        .filter(|a| a.is("execution-started") && a.seq < seq)
        .next_back();
    Ok(started
        .filter(|s| s.actor.as_deref() == Some(caretaker))
        .and_then(|s| s.caused_by)
        .filter(|c| !c.is_empty()))
}

/// Inspect awareness using an existing trusted read scope. This helper authenticates no token:
/// production consumers use `caretaker` after the worker door's corpus/live-grant checks.
pub fn read(scope: &mut dyn ReadScope, root: &Path, grant: &Grant) -> Result<ReadAccess, String> {
    caretaker(&mut Rec::reading(scope, root), grant).map_err(|stop| match stop {
        Stop::Forward(reason) => reason.to_owned(),
        Stop::Write(error) => error.to_string(),
    })
}
