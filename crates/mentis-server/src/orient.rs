//! `orient` at the agent door (M3): `Surface.orient`. With a Conversation it answers
//! `orientation.foundation` under the grant's read scope (`mentis_ops::brief::durable_foundation`,
//! the one `brief` composes from). Without one it answers for the whole Brain: a page of its
//! Conversations, most recent activity first, each with its Turn count, the Kinds in brief, the
//! standing governance, its main uses and what this caller may do.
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
const SESSION_NEEDS_UNDER: [&str; 15] = [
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
    "submit_job",
];

/// `worker.ORIENT_PAGE`: Conversations a page holds when `limit` names none.
const ORIENT_PAGE: i64 = 20;

/// `worker.ORIENT_USES`: what the Brain offers, in a few words. A pointer, not the toolbox.
const ORIENT_USES: [&str; 7] = [
    "recall(work=<the task in plain words>): the governance that applies and what is known, each \
     with its source",
    "brief / history (conversation): a Conversation's posts, results and what is owed",
    "find / resolve: a name to a reference; any reference opened",
    "work_overview: outstanding Work",
    "participants: who else is here, in one Conversation or the whole Brain",
    "record_request / record_outcome: Work made durable, coordinated or resumable",
    "claim_resource / resources: leases on worktrees, ports and services others may also use",
];

/// `worker.SESSION_MAY_BECAUSE`: a hand-started session was not dispatched.
const SESSION_MAY_BECAUSE: &str = "the grant this session was started with, as the Mentis that \
     owns this record reads it. Not a durable fact and not something the record holds -- ask \
     again and it is computed again.";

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

/// `orient`'s `limit` and `before`, as `_result` and `Surface.orient` read them; a value Python
/// would read some other way forwards.
fn page_asked(args: &Map<String, Value>) -> Result<(usize, Option<String>), OpError> {
    let limit = match args.get("limit") {
        None | Some(Value::Null | Value::Bool(false)) => ORIENT_PAGE,
        Some(Value::Number(n)) if n.as_i64() == Some(0) => ORIENT_PAGE,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64().unwrap_or(ORIENT_PAGE),
        Some(_) => return Err(forward("a limit Python's int() would decide")),
    };
    let before = match args.get("before") {
        None | Some(Value::Null | Value::Bool(false)) => None,
        Some(Value::String(named)) if named.is_empty() => None,
        Some(Value::String(named)) => Some(named.clone()),
        Some(_) => return Err(forward("a before Python's truth would decide")),
    };
    Ok((usize::try_from(limit.max(1)).unwrap_or(usize::MAX), before))
}

/// The Conversations most recent activity first (`sorted(..., key=(last_active_at, i),
/// reverse=True)`), the page `before` and `limit` ask, and what says how it was paged. `Err` is
/// the refusal of a `before` this listing does not hold.
fn conversations_page(
    rows: Vec<Py>,
    limit: usize,
    before: Option<&str>,
) -> Result<(Vec<Py>, Py), Py> {
    let at = |row: &Py| {
        mentis_ops::window::reads::as_f64(row.get("last_active_at").unwrap_or(&Py::None))
    };
    let mut order: Vec<(f64, usize, Py)> = rows
        .into_iter()
        .enumerate()
        .map(|(i, row)| (at(&row), i, row))
        .collect();
    order.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.1.cmp(&a.1))
    });
    let mut rows: Vec<Py> = order.into_iter().map(|(_, _, row)| row).collect();
    let total = rows.len();
    if let Some(before) = before {
        let Some(at) = rows
            .iter()
            .position(|row| row.get("conversation").and_then(Py::as_str) == Some(before))
        else {
            return Err(refused(
                "`before` names no Conversation this listing holds; read from the most recent \
                 again",
            ));
        };
        rows.drain(..=at);
    }
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = match rows.last() {
        Some(last) if more => last.get("conversation").cloned().unwrap_or(Py::None),
        _ => Py::None,
    };
    let page = dict([
        (
            "order",
            Py::str("most recent activity first: a Conversation's latest post, else its opening"),
        ),
        ("total", Py::int(total)),
        ("omitted", Py::int(total - rows.len())),
        ("next", next),
        (
            "how",
            Py::str(
                "`omitted` counts the Conversations not on this page; while `next` is set, \
                 before=<next> reads the page after it, and limit sets its size",
            ),
        ),
    ]);
    Ok((rows, page))
}

fn whole(
    record: &dyn RecordReader,
    caller: &Caller,
    args: &Map<String, Value>,
    at: f64,
) -> Result<Py, OpError> {
    let (limit, before) = page_asked(args)?;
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
    let (conversations, page) = match conversations_page(conversations, limit, before.as_deref()) {
        Ok(paged) => paged,
        Err(mut refusal) => {
            refusal.set("cache", computed());
            return Ok(refusal);
        }
    };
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
                "the Brain this Mentis server holds: its Conversations, Work, knowledge and \
                 governance. It is the only Brain this surface can see.",
            ),
        ),
        ("conversations", Py::List(conversations)),
        ("conversations_page", page),
        ("participants", Py::int(participants)),
        ("kinds", kinds_in_brief(kinds)),
        ("standing_governance", Py::List(governance)),
        ("main_uses", words(ORIENT_USES.to_vec())),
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
        out.set("you_may_because", Py::str(SESSION_MAY_BECAUSE));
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

/// The whole-Brain `orient`, for a call [`asks_whole`] says asks it, paged by its `limit` and
/// `before`. `at` is the time its Kinds are said to be read at. Blocking.
pub fn read_whole(
    record: &dyn RecordReader,
    caller: &Caller,
    args: &Map<String, Value>,
    at: f64,
) -> Read {
    answer(crate::pressure::patiently(crate::pressure::patience(), || {
        whole(record, caller, args, at)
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
