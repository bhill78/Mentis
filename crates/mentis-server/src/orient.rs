//! `orient` at the agent door (M3): `Surface.orient`. With a Conversation it answers
//! `orientation.foundation` under the grant's read scope (`mentis_ops::brief::durable_foundation`,
//! the one `brief` composes from). Without one it answers for the whole Brain: every Conversation
//! with its Turn count, the Kinds in brief, the standing governance and what this caller may do.
//!
//! **Equal bytes or forward.** A shape a composer does not read forwards whole.
//!
//! The whole-Brain answer costs what Python's does (it lists every Conversation and counts every
//! Kind), computed for each call: `cache` always says so, because nothing is kept here.

use std::time::Instant;

use mentis_ops::kinds::{Kinds, KindsArgs, KindsPage};
use mentis_ops::pyjson::{Py, dict};
use mentis_ops::{OpError, ReadClass, ReadRequest};
use mentis_record::{Flow, Param, READ_SCOPE_LIMIT, RecordReader};
use serde_json::{Map, Value};

use crate::leases::is_py_space;
use crate::worker_reads::Read;

/// The op this answers.
pub const MOVED: [&str; 1] = ["orient"];

/// `worker.SESSION_NEEDS_UNDER`: what a hand-started session may call only under a request it
/// carries.
const SESSION_NEEDS_UNDER: [&str; 14] = [
    "delegate",
    "summon_participant",
    "attach_follow_up",
    "change_workflow",
    "resume_intake",
    "write_source",
    "record_discovered_work",
    "take_up",
    "request_decision",
    "request_input",
    "answer",
    "await_work",
    "record_verdict",
    "workspace_objects",
];

/// `worker.SESSION_ONLY_UNDER_WHY`.
const SESSION_ONLY_UNDER_WHY: &str = "a hand-started session coordinates, finds work, asks the \
     owner, waits, answers a form, records a verdict and reads a workspace only under a request it \
     carries (one it recorded with record_request, took up, or was granted): pass its expectation \
     as `under`. Without it these are refused. contribute needs no request; respond, \
     return_artifact, read_artifact, propose_revision and timer reads work without one, and act \
     on that request when `under` names it.";

/// Who is asking for the whole-Brain orientation, as the door admitted them.
pub struct Caller {
    /// The record's path, as the server that holds it names it (`Surface.path`).
    pub path: String,
    /// `permitted(scope, operations)` under the authority in force.
    pub may: Vec<&'static str>,
    /// A hand-started session's grant (`manual-session`), told apart what needs a request.
    pub session: bool,
}

/// Whether the call asks for the whole Brain: `if conversation:` is false.
pub fn asks_whole(args: &Map<String, Value>) -> bool {
    match args.get("conversation") {
        None | Some(Value::Null | Value::Bool(false)) => true,
        Some(Value::String(named)) => named.is_empty(),
        Some(_) => false,
    }
}

const IS_CONVERSATION: &str = "SELECT family, def_name FROM entry WHERE id = ?1";

fn forward(why: &str) -> OpError {
    OpError::NotOwned { why: why.into() }
}

fn refused(why: &str) -> Py {
    dict([
        ("refused", Py::Bool(true)),
        ("asked", Py::str("orient")),
        ("why_not", Py::str(why)),
    ])
}

fn answered(
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    grant_conversation: Option<&str>,
) -> Result<Py, OpError> {
    const NEEDS: &str =
        "orient needs `conversation`, a Conversation's ent-... id (`orient` lists them)";
    // `if conversation:` -- anything false is the whole-Brain orientation.
    let named = match args.get("conversation") {
        Some(Value::String(named)) if !named.is_empty() => named,
        None | Some(Value::Null | Value::Bool(false) | Value::String(_)) => {
            return Err(forward("the whole-Brain orientation is `read_whole`'s"));
        }
        Some(Value::Bool(true)) => return Ok(refused(NEEDS)),
        Some(_) => return Err(forward("a conversation Python's truth would decide")),
    };
    let conversation = named.trim_matches(is_py_space);
    if conversation.is_empty() {
        return Ok(refused(NEEDS));
    }
    let mut is_conversation = false;
    record.read_scope(ReadClass::Agent)?.query(
        IS_CONVERSATION,
        &[Param::Text(conversation)],
        &mut |row| {
            is_conversation = row.value(0)?.text() == Some("entry")
                && row.value(1)?.text() == Some("conversation");
            Ok(Flow::Stop)
        },
    )?;
    if !is_conversation {
        let shown = mentis_ops::python::repr(named)
            .ok_or_else(|| forward("a Conversation id Python would represent differently"))?;
        return Ok(refused(&format!(
            "{shown} is not a Conversation in this record"
        )));
    }
    let scope = grant_conversation
        .filter(|held| !held.is_empty())
        .map_or_else(|| "brain".to_owned(), |held| format!("conversation:{held}"));
    let mut foundation =
        mentis_ops::brief::durable_foundation(record, ReadClass::Agent, conversation, &scope)?;
    foundation.set("cache", computed());
    Ok(foundation)
}

/// `Surface._kinds_in_brief` over one read of `kinds`.
fn kinds_in_brief(page: &KindsPage) -> Py {
    let count = |value: Option<u64>| value.map_or_else(|| "None".to_owned(), |v| v.to_string());
    let lines = page.kinds.iter().map(|kind| {
        let head = format!("{}: {}", kind.kind, kind.entries);
        let line = match &kind.split {
            None => {
                let why = if kind.ground == "standing_not_meaningful" {
                    "standing not meaningful"
                } else {
                    "split unknown"
                };
                format!("{head} ({why})")
            }
            Some(split) if split.proposed.is_none() => format!(
                "{head} (standing undeclared: {} unknown)",
                count(split.unknown)
            ),
            Some(split) => {
                let mut parts = vec![
                    format!("{} recorded", count(split.recorded)),
                    format!("{} proposed", count(split.proposed)),
                    format!("{} standing", count(split.standing)),
                    format!("{} history", count(split.history)),
                ];
                if let Some(unknown) = split.unknown.filter(|unknown| *unknown > 0) {
                    parts.push(format!("{unknown} unknown"));
                }
                format!("{head} ({})", parts.join(", "))
            }
        };
        Py::str(&line)
    });
    let definitions = format!(
        "{} Kinds, {} Relations, {} links",
        page.definitions.kinds, page.definitions.relations, page.links.total
    );
    dict([
        ("as_read_at", Py::str(&page.as_read_at)),
        ("lines", Py::List(lines.collect())),
        ("definitions", Py::str(&definitions)),
        (
            "more",
            Py::str(
                "as read at that moment. Ask `kinds` for each Kind's fields and meaning, the full \
                 proposed / standing / history / unknown split, and why any figure is unknown",
            ),
        ),
    ])
}

fn whole(record: &dyn RecordReader, caller: &Caller, at: f64) -> Result<Py, OpError> {
    let kinds = mentis_ops::run(
        &Kinds,
        record,
        ReadClass::Agent,
        &ReadRequest {
            args: KindsArgs { at },
            cursor: None,
            limit: None,
            deadline: Instant::now() + READ_SCOPE_LIMIT,
        },
    )?;
    let kinds = kinds
        .rows
        .first()
        .ok_or_else(|| forward("kinds answered no row"))?;
    let mut scope = record.read_scope(ReadClass::Agent)?;
    let conversations = mentis_ops::lists::orientation_conversations(&mut *scope)?;
    let participants = mentis_ops::brief::participant_count(&mut *scope)?;
    let governance = mentis_ops::brief::brain_wide_governance(&mut *scope)?;
    drop(scope);
    let words = |ops: Vec<&str>| Py::List(ops.into_iter().map(Py::str).collect());
    let (may, later): (Vec<&str>, Vec<&str>) = if caller.session {
        caller
            .may
            .iter()
            .copied()
            .partition(|op| !SESSION_NEEDS_UNDER.contains(op))
    } else {
        (caller.may.clone(), Vec::new())
    };
    let told = !caller.may.is_empty();
    let mut out = dict([
        ("corpus_id", Py::str(record.corpus_id())),
        ("corpus_path", Py::str(&caller.path)),
        (
            "you_are_reading",
            Py::str(
                "the Mark IV record this worker was dispatched from. It is the only corpus this \
                 surface can see.",
            ),
        ),
        ("conversations", Py::List(conversations)),
        ("participants", Py::int(participants)),
        ("kinds", kinds_in_brief(kinds)),
        ("standing_governance", Py::List(governance)),
        ("you_may", if told { words(may) } else { Py::None }),
        (
            "you_may_because",
            Py::str(if told {
                "the grant this execution was dispatched with, as the Mentis that owns this \
                 record reads it. Not a durable fact and not something the record holds -- ask \
                 again and it is computed again."
            } else {
                "nothing answered for this call, so what you may do is whatever the door admits; \
                 treat a refusal as the answer"
            }),
        ),
        ("owner_only", owner_only()),
        ("owner_only_why", Py::str(owner_only_why())),
        ("cache", computed()),
    ]);
    if caller.session && told {
        out.set("you_may_only_under_a_request", words(later));
        out.set("you_may_only_under_why", Py::str(SESSION_ONLY_UNDER_WHY));
    }
    Ok(out)
}

/// WHAT ONLY THE OWNER DOES (delivery correction A2, `worker.owner_only_orient`): named act by
/// act, with where the owner does it and how a run may propose it. A signpost: it grants and
/// refuses nothing.
fn owner_only() -> Py {
    Py::List(
        mentis_ops::rules::permitted::OWNER_ONLY
            .iter()
            .map(|(act, place, proposals, _)| {
                dict([
                    ("act", Py::str(*act)),
                    ("where", Py::str(*place)),
                    (
                        "propose_with",
                        Py::List(proposals.iter().map(|op| Py::str(*op)).collect()),
                    ),
                ])
            })
            .collect(),
    )
}

fn owner_only_why() -> String {
    format!(
        "a signpost, not a permission and not a security boundary: these acts are the owner's. Ask the owner with `{}`, or propose with the operation named where there is one.",
        mentis_ops::rules::permitted::OWNER_ASK
    )
}

fn computed() -> Py {
    dict([("hit", Py::Bool(false)), ("coalesced", Py::Bool(false))])
}

fn answer(got: Result<Py, OpError>) -> Read {
    match got {
        Ok(value) => Read::Body(value.dumps().into_bytes()),
        Err(error) if crate::pressure::under_pressure(&error) => Read::Busy,
        Err(OpError::Record(_)) => Read::Unavailable,
        Err(_) => Read::NotOwned,
    }
}

/// The whole-Brain `orient`, for a call [`asks_whole`] says asks it. `at` is the time its Kinds
/// are said to be read at. Blocking.
pub fn read_whole(record: &dyn RecordReader, caller: &Caller, at: f64) -> Read {
    answer(crate::pressure::patiently(crate::pressure::patience(), || {
        whole(record, caller, at)
    }))
}

/// `orient` as the agent door asks it, for the Conversation the grant names. Blocking.
pub fn read(
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    grant_conversation: Option<&str>,
) -> Read {
    answer(crate::pressure::patiently(crate::pressure::patience(), || {
        answered(args, record, grant_conversation)
    }))
}
