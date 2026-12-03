//! The owner's Conversation commands on the M2 writer, Python-free:
//!
//! - `POST /fluid/api/conversations` (`fluid.commands.open_conversation`)
//! - `POST /fluid/api/conversations/<id>/name` (`fluid.commands.rename_conversation`)
//! - `POST /fluid/api/conversations/<id>/{archive,unarchive,trash,restore}`
//!   (`fluid.commands.conversation_state` -> `Conversations.change_conversation_state`)
//! - `POST /api/conversations` (production's door: `web._routes`, `open_conversation` + `join`)
//! - `POST /api/conversations/<id>/topics` (production's door: `open_topic`, behind `_keyed_door`)
//!
//! Each is one writer transaction: the author check, the operation key, the Conversation's entry,
//! its establishing link, the provisional-name act, the opener's `participates-in`, a rename's next
//! version and supersession, a state act, a Topic and its `topic-of`, in Python's order and words.
//! A refusal writes nothing. The Fluid door's answer is completed after the commit by the front
//! (the change cursor and the Conversation's projection, `_project_conversation`).
//!
//! Trash is refused while work is in flight there, decided as Python decides it
//! (`Conversations._flight`, [`work_in_flight`]): the walk over every request recorded in the
//! Conversation and everything under it, read inside the command's transaction, plus what only
//! the door observes ([`Here`]: the runs MARS holds there, and the requests this process is
//! handing to dispatch).

use std::collections::{BTreeSet, HashMap, HashSet};

use mentis_record::pyjson::{Py, dict};
use mentis_record::{Flow, Param};
use serde_json::Value as Json;

use crate::agent_post::World;
use crate::artifacts::{Act, R, Rec, fwd};
use crate::fluid_commands::{
    Decision, Done, attributed, bad_request, json_py, prior_outcome, py_strip,
    record_keyed_outcome, refused_dict,
};
use crate::turns::{CONVERSATION, SUPERSEDES};
use crate::versions::{UNATTRIBUTED, append_act, append_entry, append_link, line_of, standing_of};

const PARTICIPANT: &str = "participant";
const TOPIC: &str = "topic";
const ESTABLISHES: &str = "establishes";
const PARTICIPATES_IN: &str = "participates-in";
const TOPIC_OF: &str = "topic-of";
const HUMAN: &str = "human";
/// `conversation.PROVISIONALLY_NAMED`.
const PROVISIONALLY_NAMED: &str = "conversation-named-provisionally";
/// `conversation.CONVERSATION_RENAMED`.
const RENAMED: &str = "conversation-renamed";

/// The latest act that says where a Conversation is listed (`conversation_states([cid])`), by
/// `idx_operational_conversation`.
const STATE_NOW: &str = "SELECT act FROM operational WHERE conversation = ?1 AND act IN \
    ('conversation-archived','conversation-unarchived','conversation-trashed',\
    'conversation-restored','conversation-deleted') ORDER BY seq DESC LIMIT 1";
/// Whether the Conversation was opened under a provisional name (`provisional`'s first read).
const NAMED_PROVISIONALLY: &str = "SELECT 1 FROM operational WHERE conversation = ?1 \
    AND +act = 'conversation-named-provisionally' LIMIT 1";
/// The requests recorded in the Conversation (Trash's walk's seeds), by the Conversation's index.
const SEEDS: &str = "SELECT id FROM operational WHERE conversation = ?1 \
    AND +act = 'expectation-recorded' ORDER BY seq";

/// Every read of this module's own, registered with the door's EXPLAIN-plan guard.
pub const STATEMENTS: [&str; 3] = [STATE_NOW, NAMED_PROVISIONALLY, SEEDS];

/// Where a Conversation is listed: one of `CONVERSATION_STATE_CHANGES`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Archive,
    Unarchive,
    Trash,
    Restore,
}

impl Change {
    pub fn named(verb: &str) -> Option<Change> {
        match verb {
            "archive" => Some(Change::Archive),
            "unarchive" => Some(Change::Unarchive),
            "trash" => Some(Change::Trash),
            "restore" => Some(Change::Restore),
            _ => None,
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Change::Archive => "archive",
            Change::Unarchive => "unarchive",
            Change::Trash => "trash",
            Change::Restore => "restore",
        }
    }

    /// The act it records, the state it leaves, and the states it is allowed from.
    fn rule(self) -> (&'static str, &'static str, &'static [&'static str]) {
        match self {
            Change::Archive => ("conversation-archived", "archived", &["active"]),
            Change::Unarchive => ("conversation-unarchived", "active", &["archived"]),
            Change::Trash => ("conversation-trashed", "trashed", &["active", "archived"]),
            Change::Restore => ("conversation-restored", "active", &["trashed"]),
        }
    }

    /// `doing`, in the refusal's words.
    fn doing(self) -> &'static str {
        match self {
            Change::Archive => "archived",
            Change::Unarchive => "unarchived",
            Change::Trash => "moved to Trash",
            Change::Restore => "restored",
        }
    }
}

/// What only the door observes of the work in one Conversation, beside what the record says
/// (`fluid.commands.in_flight` and `dispatching_now`): the runs this process holds there (the
/// Conversation row's `working`), and the requests it is handing to dispatch now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Here {
    pub running: u64,
    pub dispatching: Vec<String>,
}

// -- reading -------------------------------------------------------------------------------------

fn first_text(rec: &mut Rec<'_, '_>, sql: &'static str, cid: &str) -> R<Option<String>> {
    let mut got = None;
    rec.tx.query(sql, &[Param::Text(cid)], &mut |row| {
        got = Some(crate::artifacts::text_col(row, 0)?.unwrap_or_default());
        Ok(Flow::Stop)
    })?;
    Ok(got)
}

fn any_row(rec: &mut Rec<'_, '_>, sql: &'static str, cid: &str) -> R<bool> {
    let mut any = false;
    rec.tx.query(sql, &[Param::Text(cid)], &mut |_| {
        any = true;
        Ok(Flow::Stop)
    })?;
    Ok(any)
}

/// `cv.conversation_state(cid)`: `active`, `archived`, `trashed` or `deleted`.
fn state_of(rec: &mut Rec<'_, '_>, cid: &str) -> R<&'static str> {
    Ok(match first_text(rec, STATE_NOW, cid)?.as_deref() {
        Some("conversation-archived") => "archived",
        Some("conversation-trashed") => "trashed",
        Some("conversation-deleted") => "deleted",
        _ => "active",
    })
}

/// Whether the entry is a node of this Kind (`cv._is`).
fn of_kind(rec: &mut Rec<'_, '_>, id: &str, kind: &str) -> R<bool> {
    Ok(rec
        .entry(id)?
        .is_some_and(|e| e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some(kind)))
}

/// `cv._is_kind(by, "participant")`: a Participant, and not a later version of one.
fn is_participant(rec: &mut Rec<'_, '_>, id: &str) -> R<bool> {
    Ok(of_kind(rec, id, PARTICIPANT)?
        && crate::turns::links_from(rec, id, SUPERSEDES)?.is_empty())
}

/// `cv.is_conversation(cid)`, or the refusal `rename` and the state changes answer with
/// (`version_refusal(cid) or "not a conversation"`).
fn conversation_refusal(rec: &mut Rec<'_, '_>, cid: &str) -> R<Option<Py>> {
    if let Some(root) = crate::session_work::version_of(rec, cid)? {
        return Ok(Some(dict([
            ("error", Py::str(crate::session_work::version_words(cid, &root))),
            ("conversation", Py::str(cid)),
            ("version_of", Py::str(root)),
        ])));
    }
    if !of_kind(rec, cid, CONVERSATION)? {
        return Ok(Some(dict([
            (
                "error",
                Py::str(format!("{cid} is not a conversation in this record")),
            ),
            ("conversation", Py::str(cid)),
        ])));
    }
    Ok(None)
}

/// `provisional_name(at)`: "Unnamed " and the UTC date and time, to the second.
pub fn provisional_name(now: f64) -> String {
    let secs = now.floor() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "Unnamed {year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Python's truthiness of a JSON value.
fn truthy(value: &Json) -> bool {
    match value {
        Json::Null => false,
        Json::Bool(b) => *b,
        Json::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Json::String(s) => !s.is_empty(),
        Json::Array(a) => !a.is_empty(),
        Json::Object(o) => !o.is_empty(),
    }
}

/// `type(x).__name__` of a JSON value as `json.loads` gives it.
fn py_type(value: &Json) -> &'static str {
    match value {
        Json::Null => "NoneType",
        Json::Bool(_) => "bool",
        Json::Number(n) if n.is_f64() => "float",
        Json::Number(_) => "int",
        Json::String(_) => "str",
        Json::Array(_) => "list",
        Json::Object(_) => "dict",
    }
}

/// `(body.get(key) or "").strip()`: the words, or the `AttributeError` a truthy non-text raises
/// (production answers a POST that raised 400, with what it was).
fn stripped_or_raised(body: &Json, key: &str) -> Result<String, Decision> {
    match body.get(key) {
        Some(Json::String(s)) => Ok(py_strip(s).to_owned()),
        Some(other) if truthy(other) => Err(Decision::Refused {
            status: 400,
            body: dict([
                (
                    "error",
                    Py::str(format!(
                        "'{}' object has no attribute 'strip'",
                        py_type(other)
                    )),
                ),
                ("kind", Py::str("AttributeError")),
            ]),
        }),
        _ => Ok(String::new()),
    }
}

/// A refusal answered as production answers a returned dict: 200, nothing written.
fn answered_refusal(body: Py) -> Decision {
    Decision::Refused { status: 200, body }
}

fn done_with(status: u16, body: Py) -> Decision {
    Decision::Done(Done {
        status,
        body,
        dispatch: Vec::new(),
    })
}

// -- writing -------------------------------------------------------------------------------------

/// `corpus.create_and_establish(kind, body, attributed_to, written_by)`: the node and the link
/// that establishes it, `origin` human.
fn create_and_establish(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    kind: &str,
    body: Py,
    by: &str,
    written_by: Option<&str>,
) -> R<String> {
    let id = append_entry(rec, world, kind, body, by, written_by, Some(HUMAN))?;
    append_link(rec, world, &id, &id, ESTABLISHES, "created directly", by, written_by)?;
    Ok(id)
}

/// `cv.open_conversation(name, about, attributed_to, written_by, provisional)`.
fn open_conversation(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    name: Option<&str>,
    about: Py,
    by: &str,
    written_by: Option<&str>,
) -> R<(String, String)> {
    let provisional = name.is_none();
    let name = match name {
        Some(name) => name.to_owned(),
        None => provisional_name(world.now),
    };
    let body = dict([("name", Py::str(&name)), ("about", about)]);
    let cid = create_and_establish(rec, world, CONVERSATION, body, by, written_by)?;
    if provisional {
        append_act(
            rec,
            world,
            by,
            PROVISIONALLY_NAMED,
            Some(&cid),
            None,
            None,
            None,
            vec![Py::str(&cid)],
            Some(dict([("name", Py::str(&name))])),
        )?;
    }
    Ok((cid, name))
}

/// `cv.join(participant, conversation, attributed_to, written_by)` of a Conversation this
/// transaction opened (so `ensure_writable` has nothing to refuse).
fn join(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    participant: &str,
    cid: &str,
    by: &str,
    written_by: Option<&str>,
) -> R<String> {
    append_link(rec, world, participant, cid, PARTICIPATES_IN, "takes part", by, written_by)
}

/// `_author(st, body)`: who the Fluid command is by, or its answer.
/// `fluid.commands._author(st, body)`: shared by every owner Conversation command (the
/// permanent deletion's too, `conversation_erasure`).
pub(crate) fn author(rec: &mut Rec<'_, '_>, body: &Json) -> R<Result<String, Decision>> {
    match body.get("author") {
        Some(Json::String(s)) if !py_strip(s).is_empty() => {}
        _ => {
            return Ok(Err(bad_request(
                "this writes to the record, so it needs to say who it is by: name the Participant in \"author\"",
            )));
        }
    }
    let by = match attributed(rec, body, "author")? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(refused_dict(refusal))),
    };
    if !is_participant(rec, &by)? {
        let mut out = dict([
            (
                "error",
                Py::str(format!("{by} is not a Participant in this record")),
            ),
            ("author", Py::str(&by)),
        ]);
        out.set("refused", Py::Bool(true));
        return Ok(Err(Decision::Refused {
            status: 422,
            body: out,
        }));
    }
    Ok(Ok(by))
}

/// `_name_field(body, required)`: `Ok(None)` for no name (provisional), or the 400.
fn name_field(body: &Json, required: bool) -> Result<Option<String>, Decision> {
    let bad = || bad_request("\"name\" is the conversation's name, as text");
    match body.get("name") {
        None | Some(Json::Null) if !required => Ok(None),
        Some(Json::String(s)) => {
            let s = py_strip(s);
            if s.is_empty() {
                if required { Err(bad()) } else { Ok(None) }
            } else {
                Ok(Some(s.to_owned()))
            }
        }
        _ => Err(bad()),
    }
}

/// `anchors.keyed(cv, by, body["op"], request, fn)` for a Fluid command: the replay, the
/// refusal, or `fn`'s result recorded under the key.
fn keyed(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    by: &str,
    op: Option<&Json>,
    request: &Py,
    run: impl FnOnce(&mut Rec<'_, '_>, &mut World<'_>) -> R<Result<Py, Decision>>,
) -> R<Result<(Py, bool), Decision>> {
    match prior_outcome(rec, by, op, request)? {
        Some(Ok(replayed)) => return Ok(Ok((replayed, true))),
        Some(Err(refusal)) => return Ok(Err(refused_dict(refusal))),
        None => {}
    }
    let result = match run(rec, world)? {
        Ok(result) => result,
        Err(refused) => return Ok(Err(refused)),
    };
    if let Some(op) = op.and_then(Json::as_str).filter(|s| !s.is_empty()) {
        record_keyed_outcome(rec, world, by, op, request, &result, None)?;
    }
    Ok(Ok((result, false)))
}

// -- the Fluid door ------------------------------------------------------------------------------

/// `POST /fluid/api/conversations` {author, name?, op?}: 201, or the replay's 200.
pub(crate) fn open(rec: &mut Rec<'_, '_>, world: &mut World<'_>, body: &Json) -> R<Decision> {
    let by = match author(rec, body)? {
        Ok(by) => by,
        Err(answer) => return Ok(answer),
    };
    let name = match name_field(body, false) {
        Ok(name) => name,
        Err(answer) => return Ok(answer),
    };
    if let Some(op) = body.get("op").and_then(Json::as_str) {
        if op.starts_with("magnet-conversation:") {
            return Ok(bad_request(
                "the \"magnet-conversation:\" operation-key prefix is reserved for the Magnet conversation route",
            ));
        }
        if op.chars().take(4).collect::<String>().to_lowercase() == "wsp-" {
            return Ok(bad_request(
                "\"wsp-\" names a workspace, so it is not a Conversation's key",
            ));
        }
    }
    let request = dict([
        ("route", Py::str("fluid-conversation-open")),
        ("name", Py::opt_str(name.as_deref())),
    ]);
    let wrote = Some(UNATTRIBUTED);
    let ran = keyed(rec, world, &by, body.get("op"), &request, |rec, world| {
        let (cid, named) =
            open_conversation(rec, world, name.as_deref(), Py::str(""), &by, wrote)?;
        join(rec, world, &by, &cid, &by, wrote)?;
        Ok(Ok(dict([
            ("conversation", Py::str(cid)),
            ("name", Py::str(named)),
            ("provisional", Py::Bool(name.is_none())),
        ])))
    })?;
    Ok(match ran {
        Ok((out, replayed)) => done_with(if replayed { 200 } else { 201 }, out),
        Err(answer) => answer,
    })
}

/// `POST /fluid/api/conversations/<id>/name` {author, name, op?}.
pub(crate) fn rename(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    cid: &str,
    body: &Json,
) -> R<Decision> {
    let by = match author(rec, body)? {
        Ok(by) => by,
        Err(answer) => return Ok(answer),
    };
    let name = match name_field(body, true) {
        Ok(Some(name)) => name,
        Ok(None) => return Ok(bad_request("\"name\" is the conversation's name, as text")),
        Err(answer) => return Ok(answer),
    };
    let request = dict([
        ("route", Py::str("fluid-conversation-name")),
        ("conversation", Py::str(cid)),
        ("name", Py::str(&name)),
    ]);
    let ran = keyed(rec, world, &by, body.get("op"), &request, |rec, world| {
        rename_conversation(rec, world, cid, &name, &by, None)
    })?;
    Ok(match ran {
        Ok((out, _)) => done_with(200, out),
        Err(answer) => answer,
    })
}

/// `cv.rename_conversation(cid, name, by, because, written_by)`, answered as the Fluid command
/// answers it.
fn rename_conversation(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    cid: &str,
    name: &str,
    by: &str,
    because: Option<&str>,
) -> R<Result<Py, Decision>> {
    // `ensure_writable` first: a Conversation in Trash or deleted is refused before anything else.
    if let Some(refused) = crate::session_work::not_writable(rec, cid)? {
        // Fluid's door answers `{**refusal, "refused": True}`; `kind` is production's.
        let body = match refused.body {
            Py::Dict(items) => Py::Dict(items.into_iter().filter(|(k, _)| k != "kind").collect()),
            other => other,
        };
        return Ok(Err(Decision::Refused {
            status: refused.status,
            body,
        }));
    }
    if let Some(refusal) = conversation_refusal(rec, cid)? {
        return Ok(Err(refused_dict(refusal)));
    }
    let Some(line) = line_of(rec, cid)? else {
        return fwd("a Conversation with no lineage");
    };
    let Some(head) = line.versions.last() else {
        return fwd("a Conversation with no version");
    };
    let head_id = head.id.clone();
    let Some(head_body @ Py::Dict(_)) = mentis_record::pyjson::loads(&head.body_json) else {
        return fwd("a Conversation version whose body this can't read");
    };
    let was = head_body.get("name").cloned().unwrap_or(Py::None);
    let provisional = any_row(rec, NAMED_PROVISIONALLY, cid)?
        && rec.links_to(cid, SUPERSEDES)?.is_empty();
    if was.as_str() == Some(name) && !provisional {
        return Ok(Err(refused_dict(dict([
            ("error", Py::str("that is already its name; nothing changed")),
            ("conversation", Py::str(cid)),
            ("name", Py::str(name)),
        ]))));
    }
    let mut new_body = head_body.clone();
    new_body.set("name", Py::str(name));
    let wrote = Some(UNATTRIBUTED);
    let stands = standing_of(rec, &head_id)?.stands;
    let new = append_entry(rec, world, CONVERSATION, new_body, by, wrote, None)?;
    let established = if stands {
        Some(append_link(
            rec,
            world,
            &new,
            &new,
            ESTABLISHES,
            "the current name of a Conversation; a name is a label for people and approves nothing",
            by,
            wrote,
        )?)
    } else {
        None
    };
    let link = append_link(
        rec,
        world,
        &new,
        &head_id,
        SUPERSEDES,
        because.unwrap_or("renamed"),
        by,
        wrote,
    )?;
    append_act(
        rec,
        world,
        by,
        RENAMED,
        Some(cid),
        None,
        because,
        None,
        vec![Py::str(cid), Py::str(&head_id), Py::str(&new)],
        Some(dict([
            ("name", Py::str(name)),
            ("was", was.clone()),
            ("version", Py::str(&new)),
            ("replaces", Py::str(&head_id)),
            ("link", Py::str(&link)),
            ("established", Py::opt_str(established.as_deref())),
            ("was_provisional", Py::Bool(provisional)),
        ])),
    )?;
    Ok(Ok(dict([
        ("conversation", Py::str(cid)),
        ("name", Py::str(name)),
        ("provisional", Py::Bool(false)),
        ("was", was),
        ("version", Py::str(new)),
    ])))
}

/// `POST /fluid/api/conversations/<id>/<archive|unarchive|trash|restore>` {author, because?, op?}.
pub(crate) fn change_state(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    cid: &str,
    change: Change,
    here: &Here,
    body: &Json,
) -> R<Decision> {
    let by = match author(rec, body)? {
        Ok(by) => by,
        Err(answer) => return Ok(answer),
    };
    let because = match body.get("because") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) => Some(s.as_str()).filter(|s| !s.is_empty()),
        Some(_) => return Ok(bad_request("\"because\" is words")),
    };
    let request = dict([
        (
            "route",
            Py::str(format!("fluid-conversation-{}", change.verb())),
        ),
        ("conversation", Py::str(cid)),
    ]);
    let ran = keyed(rec, world, &by, body.get("op"), &request, |rec, world| {
        change_state_now(rec, world, cid, change, here, &by, because)
    })?;
    Ok(match ran {
        Ok((out, _)) => done_with(200, out),
        Err(answer) => answer,
    })
}

/// `_change_state_now`, inside the command's transaction.
fn change_state_now(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    cid: &str,
    change: Change,
    here: &Here,
    by: &str,
    because: Option<&str>,
) -> R<Result<Py, Decision>> {
    if let Some(refusal) = conversation_refusal(rec, cid)? {
        return Ok(Err(refused_dict(refusal)));
    }
    let (act, now, allowed) = change.rule();
    let was = state_of(rec, cid)?;
    if !allowed.contains(&was) {
        let where_ = match was {
            "archived" => "archived",
            "deleted" => "permanently deleted",
            "trashed" => "in Trash",
            _ => "active",
        };
        return Ok(Err(refused_dict(dict([
            (
                "error",
                Py::str(format!(
                    "this conversation is {where_}, so it cannot be {}",
                    change.doing()
                )),
            ),
            ("conversation", Py::str(cid)),
            ("state", Py::str(was)),
        ]))));
    }
    if change == Change::Trash {
        let flight = work_in_flight(rec, cid, &here.dispatching, world.now)?;
        let running = flight.running.max(here.running);
        let (waiting, pending) = (flight.waiting, flight.pending);
        if running > 0 || waiting > 0 || pending > 0 {
            return Ok(Err(refused_dict(dict([
                (
                    "error",
                    Py::str(trash_refusal_words(running, waiting, pending)),
                ),
                ("conversation", Py::str(cid)),
                ("state", Py::str(was)),
                ("running", Py::int(running as i64)),
                ("waiting", Py::int(waiting as i64)),
                ("pending", Py::int(pending as i64)),
                ("code", Py::str("work-in-flight")),
            ]))));
        }
    }
    let act_id = append_act(
        rec,
        world,
        by,
        act,
        Some(cid),
        None,
        because,
        None,
        vec![Py::str(cid)],
        Some(dict([("state", Py::str(now)), ("was", Py::str(was))])),
    )?;
    Ok(Ok(dict([
        ("conversation", Py::str(cid)),
        ("state", Py::str(now)),
        ("was", Py::str(was)),
        ("act", Py::str(act_id)),
    ])))
}

// -- Trash's work check (`Conversations._flight`) ------------------------------------------------

const EXPECTATION: &str = "expectation-recorded";
const STARTED: &str = "execution-started";
const RESUMED: &str = "work-resumed";
/// `conversation.RUN_ENDS`.
const RUN_ENDS: [&str; 3] = ["result-returned", "delivery-failed", "result-recovered"];
const RECOVERED: &str = "delegation-recovered";
const NOT_RECOVERED: &str = "delegation-not-recovered";

/// What is in flight in one Conversation, as the record says it (`work_in_flight`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flight {
    pub running: u64,
    pub pending: u64,
    pub waiting: u64,
}

/// `trash_refusal_words(running, waiting, pending)`.
pub fn trash_refusal_words(running: u64, waiting: u64, pending: u64) -> String {
    let mut parts = Vec::new();
    if running > 0 {
        parts.push(format!(
            "{running} {} still working",
            if running == 1 { "run" } else { "runs" }
        ));
    }
    if pending > 0 {
        parts.push(format!("{pending} still waiting on other work or answers"));
    }
    if waiting > 0 {
        parts.push(format!("{waiting} waiting for you"));
    }
    let words = match parts.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    };
    words + ". Stop or finish them first."
}

/// `_resumption_pending(acts)`: resumed, with no run of it started or ended since.
fn resumption_pending(own: &[Act]) -> bool {
    let Some(last) = own.iter().filter(|a| a.is(RESUMED)).map(|a| a.seq).max() else {
        return false;
    };
    !own
        .iter()
        .any(|a| (a.is(STARTED) || RUN_ENDS.contains(&a.act.as_str())) && a.seq > last)
}

/// `"reason" in _pending_start(own)["pending_start"]`: the latest delegation-recovery mark (by its
/// time, the first of equals) says the server's start did not recover it.
fn not_recovered(own: &[Act]) -> bool {
    own.iter()
        .filter(|a| a.is(RECOVERED) || a.is(NOT_RECOVERED))
        .fold(None::<&Act>, |best, a| match best {
            Some(b) if b.at >= a.at => Some(b),
            _ => Some(a),
        })
        .is_some_and(|last| last.is(NOT_RECOVERED))
}

/// `Conversations.work_in_flight(cid)` read from the record (`_flight`, with no execution handle
/// of Python's own): every request recorded in the Conversation and everything recorded under it
/// by cause, at any depth, asked each predicate Python asks -- R2 a run started with no end since,
/// R3 a continuation pending, R4 a delegated child not started and not given up by recovery, R5 a
/// resumption under way, R6 a request this process is handing to dispatch; P1/P2 what it declared
/// it waits on; W1 the owner's own open obligations, or this Conversation's open questions to the
/// owner, whichever is more. `dispatching` is what the door observes; `now` dates a detached
/// operation's deadline.
pub(crate) fn work_in_flight(
    rec: &mut Rec<'_, '_>,
    cid: &str,
    dispatching: &[String],
    now: f64,
) -> R<Flight> {
    let owner = crate::turns::owner(rec)?;
    let mut seeds = Vec::new();
    rec.tx.query(SEEDS, &[Param::Text(cid)], &mut |row| {
        seeds.push(crate::artifacts::text_col(row, 0)?.unwrap_or_default());
        Ok(Flow::Continue)
    })?;
    // The closure: everything recorded under the seeds by cause, level by level.
    let mut seen: HashSet<String> = seeds.iter().cloned().collect();
    let mut acts: Vec<Act> = Vec::new();
    let mut frontier = seeds.clone();
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for parent in &frontier {
            for a in rec.children(parent)? {
                if seen.insert(a.id.clone()) {
                    next.push(a.id.clone());
                    acts.push(a);
                }
            }
        }
        frontier = next;
    }
    let work: BTreeSet<String> = seeds
        .iter()
        .cloned()
        .chain(acts.iter().filter(|a| a.is(EXPECTATION)).map(|a| a.id.clone()))
        .collect();
    let in_work = |id: &Option<String>| id.as_ref().is_some_and(|i| work.contains(i));
    // R2: a start of this work with no end, unless a later end of the same work superseded it.
    let starts: Vec<&Act> = acts
        .iter()
        .filter(|a| a.is(STARTED) && in_work(&a.caused_by))
        .collect();
    let start_of: HashMap<&str, &Act> = starts.iter().map(|a| (a.id.as_str(), *a)).collect();
    let mut ended_runs: HashSet<String> = HashSet::new();
    let mut last_end: HashMap<String, i64> = HashMap::new();
    for a in acts.iter().filter(|a| RUN_ENDS.contains(&a.act.as_str())) {
        if let Some(execution) = a.execution.as_ref().filter(|e| !e.is_empty()) {
            ended_runs.insert(execution.clone());
        }
        let of = match a.caused_by.as_deref().and_then(|c| start_of.get(c)) {
            Some(start) => {
                ended_runs.insert(start.id.clone());
                start.caused_by.clone()
            }
            None if in_work(&a.caused_by) => a.caused_by.clone(),
            None => None,
        };
        if let Some(e) = of.filter(|e| !e.is_empty()) {
            let at = last_end.entry(e).or_insert(-1);
            *at = (*at).max(a.seq);
        }
    }
    let mut running: HashSet<String> = HashSet::new();
    let mut started: HashSet<String> = HashSet::new();
    for a in &starts {
        let Some(e) = a.caused_by.clone() else {
            continue;
        };
        started.insert(e.clone());
        let ended = ended_runs.contains(&a.id)
            || a.execution.as_ref().is_some_and(|x| ended_runs.contains(x));
        if !ended && a.seq > *last_end.get(&e).unwrap_or(&-1) {
            running.insert(e);
        }
    }
    let states = crate::resumption::status::full_states(rec, work.iter().cloned().collect())?;
    let (mut waiting, mut pending) = (HashSet::new(), HashSet::new());
    for e in &work {
        let Some(st) = states.get(e) else {
            return fwd("a request in the walk with no state");
        };
        let closed = st.response_present || st.withdrawn.is_some() || st.lapsed.is_some();
        let carrier = st.expected_of.as_deref();
        if dispatching.iter().any(|d| d == e)
            && !started.contains(e)
            && !last_end.contains_key(e)
            && !closed
        {
            running.insert(e.clone()); // R6
        }
        if owner.is_some() && carrier == owner.as_deref() && !closed {
            waiting.insert(e.clone()); // W1
        }
        if running.contains(e) {
            continue;
        }
        let mine = crate::outcomes::own_acts(rec, e)?;
        if resumption_pending(&mine) {
            running.insert(e.clone()); // R5
            continue;
        }
        let parent = rec
            .act(Some(e))?
            .and_then(|a| a.caused_by)
            .filter(|p| !p.is_empty());
        if let Some(parent) = parent
            && crate::resumption::status::continuations_of(rec, &parent)?.contains(e)
            && crate::resumption::continuation_pending(rec, e)?
        {
            running.insert(e.clone()); // R3
            continue;
        }
        if !st.response_present
            && st.withdrawn.is_none()
            && !mine.iter().any(|a| a.is(STARTED))
            && crate::resumption::status::delegated(rec, e, &mine)?
            && !not_recovered(&mine)
        {
            running.insert(e.clone()); // R4
            continue;
        }
        if crate::resumption::pending_for_trash(rec, e, owner.as_deref(), now)? {
            pending.insert(e.clone()); // P1, P2
        }
    }
    let mut n_waiting = waiting.len() as u64;
    if let Some(owner) = owner.as_deref() {
        // `needs_you_in`: this Conversation's own requests the owner carries and has not answered.
        let asked = seeds
            .iter()
            .filter_map(|e| states.get(e))
            .filter(|s| s.expected_of.as_deref() == Some(owner) && !s.response_present)
            .count() as u64;
        n_waiting = n_waiting.max(asked);
    }
    Ok(Flight {
        running: running.len() as u64,
        pending: pending.iter().filter(|e| !running.contains(*e)).count() as u64,
        waiting: n_waiting,
    })
}

// -- production's door ---------------------------------------------------------------------------

/// `POST /api/conversations` {name, about?, author?}: opened as `human` (production's door names
/// nobody), and whoever `author` names joins it. Answers 200 throughout, as production does.
pub(crate) fn api_open(rec: &mut Rec<'_, '_>, world: &mut World<'_>, body: &Json) -> R<Decision> {
    if !body.is_object() {
        return fwd("a body that is not a JSON object");
    }
    let name = match stripped_or_raised(body, "name") {
        Ok(name) => name,
        Err(answer) => return Ok(answer),
    };
    if name.is_empty() {
        return Ok(answered_refusal(dict([(
            "error",
            Py::str("a conversation needs a name"),
        )])));
    }
    let about = match body.get("about") {
        None => Py::str(""),
        Some(value) => match json_py(value) {
            Some(about) => about,
            None => return fwd("an about value this can't spell"),
        },
    };
    let joining = match body.get("author") {
        Some(Json::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(other) if truthy(other) => return fwd("an author that isn't text"),
        _ => None,
    };
    let (cid, _) = open_conversation(rec, world, Some(&name), about, HUMAN, Some(UNATTRIBUTED))?;
    if let Some(author) = joining {
        join(rec, world, &author, &cid, HUMAN, None)?;
    }
    Ok(done_with(
        200,
        dict([("conversation", Py::str(cid)), ("name", Py::str(name))]),
    ))
}

/// `POST /api/conversations/<id>/topics` {name, author, about?, op?}: `cv.open_topic` behind
/// `_keyed_door` when `op` is given.
pub(crate) fn api_topic(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    cid: &str,
    body: &Json,
) -> R<Decision> {
    if !body.is_object() {
        return fwd("a body that is not a JSON object");
    }
    // NOTHING IS WRITTEN INTO A CONVERSATION'S LATER VERSION.
    if let Some(root) = crate::session_work::version_of(rec, cid)? {
        return Ok(answered_refusal(dict([
            ("error", Py::str(crate::session_work::version_words(cid, &root))),
            ("conversation", Py::str(cid)),
            ("version_of", Py::str(root)),
        ])));
    }
    let name = match stripped_or_raised(body, "name") {
        Ok(name) => name,
        Err(answer) => return Ok(answer),
    };
    if name.is_empty() {
        return Ok(answered_refusal(dict([(
            "error",
            Py::str("a topic needs a name"),
        )])));
    }
    let by = match attributed(rec, body, "author")? {
        Ok(by) => by,
        Err(refusal) => return Ok(answered_refusal(refusal)),
    };
    let about = match body.get("about") {
        None => Py::str(""),
        Some(value) => match json_py(value) {
            Some(about) => about,
            None => return fwd("an about value this can't spell"),
        },
    };
    let open_one = |rec: &mut Rec<'_, '_>, world: &mut World<'_>| -> R<Result<Py, Decision>> {
        if let Some(refused) = crate::session_work::not_writable(rec, cid)? {
            return Ok(Err(Decision::Refused {
                status: refused.status,
                body: refused.body,
            }));
        }
        let wrote = Some(UNATTRIBUTED);
        let topic = create_and_establish(
            rec,
            world,
            TOPIC,
            dict([("name", Py::str(&name)), ("about", about.clone())]),
            &by,
            wrote,
        )?;
        append_link(
            rec,
            world,
            &topic,
            cid,
            TOPIC_OF,
            "organises this conversation",
            &by,
            wrote,
        )?;
        Ok(Ok(dict([("topic", Py::str(topic)), ("name", Py::str(&name))])))
    };
    let op = body.get("op").filter(|op| truthy(op));
    if op.is_none() {
        return Ok(match open_one(rec, world)? {
            Ok(out) => done_with(200, out),
            Err(answer) => answer,
        });
    }
    let request = dict([
        ("route", Py::str("topics")),
        ("conversation", Py::str(cid)),
        ("name", Py::str(&name)),
        ("about", about.clone()),
    ]);
    match prior_outcome(rec, &by, op, &request)? {
        Some(Ok(replayed)) => return Ok(done_with(200, replayed)),
        Some(Err(refusal)) => return Ok(answered_refusal(refusal)),
        None => {}
    }
    let out = match open_one(rec, world)? {
        Ok(out) => out,
        Err(answer) => return Ok(answer),
    };
    let op = op.and_then(Json::as_str).unwrap_or_default();
    record_keyed_outcome(rec, world, &by, op, &request, &out, None)?;
    Ok(done_with(200, out))
}

/// Production's command (`None`: `POST /api/conversations`; a Conversation: its `/topics`) in one
/// writer job. Anything but a done answer rolls back.
pub fn run_api(
    writer: &mentis_record::write::Writer,
    topic_in: Option<String>,
    body: Json,
    root: std::path::PathBuf,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
) -> Result<Decision, mentis_record::write::WriteError> {
    use std::sync::{Arc, Mutex, PoisonError};
    let rolled_back: Arc<Mutex<Option<Decision>>> = Arc::default();
    let said = rolled_back.clone();
    let ran = writer.run(move |tx| {
        let mut world = World {
            root: &root,
            now,
            new_id: &mut *new_id,
            offers: None,
        };
        let mut rec = Rec::new(tx, &root);
        let decided = match &topic_in {
            None => api_open(&mut rec, &mut world, &body),
            Some(cid) => api_topic(&mut rec, &mut world, cid, &body),
        };
        let undone = match decided {
            Ok(done @ Decision::Done(_)) => return Ok(done),
            Ok(other) => other,
            Err(crate::artifacts::Stop::Forward(why)) => Decision::Forward(why),
            Err(crate::artifacts::Stop::Write(error)) => return Err(error),
        };
        *said.lock().unwrap_or_else(PoisonError::into_inner) = Some(undone);
        Err(mentis_record::write::WriteError::Refused {
            detail: "conversation command: nothing to write".into(),
        })
    });
    match rolled_back
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    {
        Some(decision) => Ok(decision),
        None => ran,
    }
}
