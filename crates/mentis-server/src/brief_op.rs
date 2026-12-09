//! `brief` at the agent door (`Surface.brief`, `worker.py`): the navigation brief a run receives
//! for a Conversation, composed for the Participant its grant names, never one the caller names.
//!
//! The Conversation's shared foundation and the caller's composition are `mentis_ops::brief`'s;
//! outstanding work is read from the kept current work (`mentis_ops::current_work`, whatever it
//! holds: open runs, delegation trees, questions); the Persona, Workflow, Task Gravity and the
//! post the request replies to come from the request the caller names, or the one its grant
//! carries. Composed from the record on every call: nothing is cached.
//!
//! **Equal bytes or forward,** as the door's other reads are.

use std::path::Path;

use mentis_ops::acts::Act;
use mentis_ops::current_work::tail::{CAP, cursor_text, since};
use mentis_ops::current_work::trunks::Trunks;
use mentis_ops::current_work::{CurrentWork, Model, NotCurrent, WAIT};
use mentis_ops::recall::standing_material;
use mentis_ops::{OpError, brief, compose, python};
use mentis_record::pyjson::{self, Py};
use mentis_record::{Flow, Param, Position, ReadClass, ReadScope, RecordReader};
use serde_json::{Map, Value};

use crate::artifacts::{R, Rec, Stop};
use crate::turns::FollowUp;
use crate::worker_reads::Read;

/// The op answered here.
pub const MOVED: [&str; 1] = ["brief"];

/// Who is asking, from the grant the door admitted the call under.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asker {
    pub participant: Option<String>,
    /// The Conversation the grant names: the scope the foundation is read under.
    pub conversation: Option<String>,
    /// The request a dispatched run carries: briefed for it where the call names none.
    pub expectation: Option<String>,
}

/// `outstanding_work_why_not` before the first build of the kept work has finished.
const PREPARING: &str = "current work is still being prepared after this Mentis started; ask \
     again shortly";
const KIND: &str = "SELECT family, def_name FROM entry WHERE id = ?1";
/// How many outstanding rows are asked whether the owner has since replied past them.
const REPLIED_MOST: usize = 20;
const TURN_BODY: &str = "SELECT body FROM entry WHERE id = ?1 AND family = 'entry' LIMIT 1";

pub const STATEMENTS: &[&str] = &[KIND, TURN_BODY];

fn forward(why: impl Into<String>) -> OpError {
    OpError::NotOwned { why: why.into() }
}

/// What `brief` was asked, before anything is read.
struct Asked<'a> {
    conversation: Option<&'a Value>,
    persona: Option<String>,
    workflow: Option<String>,
    work: Option<String>,
    expectation: Option<String>,
    follow_up: Option<Py>,
    detail: bool,
}

/// Python reads these by truth and `str()`s them; text and nothing are read here.
fn said(args: &Map<String, Value>, field: &str) -> Result<Option<String>, OpError> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(said)) if said.is_empty() => Ok(None),
        Some(Value::String(said)) => Ok(Some(said.clone())),
        Some(_) => Err(forward(format!("a brief's `{field}` Python would spell"))),
    }
}

impl<'a> Asked<'a> {
    fn read(args: &'a Map<String, Value>, asker: &Asker) -> Result<Asked<'a>, OpError> {
        let follow_up = match args.get("follow_up") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                pyjson::loads(&value.to_string())
                    .ok_or_else(|| forward("a follow_up pyjson can't hold"))?,
            ),
        };
        Ok(Asked {
            conversation: args.get("conversation"),
            persona: said(args, "persona")?,
            workflow: said(args, "workflow")?,
            work: said(args, "work")?
                .map(|work| python::strip(&work).to_owned())
                .filter(|work| !work.is_empty()),
            // `args.get("expectation") or grant.get("expectation")`
            expectation: said(args, "expectation")?
                .or_else(|| asker.expectation.clone().filter(|held| !held.is_empty())),
            follow_up,
            // `bool(args.get("detail"))`
            detail: args.get("detail").is_some_and(|value| match value {
                Value::Null => false,
                Value::Bool(value) => *value,
                Value::Number(number) => number.as_f64() != Some(0.0),
                Value::String(said) => !said.is_empty(),
                Value::Array(items) => !items.is_empty(),
                Value::Object(fields) => !fields.is_empty(),
            }),
        })
    }
}

fn refusal(why: impl Into<String>) -> Py {
    pyjson::dict([
        ("refused", Py::Bool(true)),
        ("asked", Py::str("brief")),
        ("why_not", Py::Str(why.into())),
    ])
}

/// A `Rec`'s answer as an op's: a read that ran out of its scope's time is the scope's to say.
fn read<T>(got: R<T>) -> Result<T, OpError> {
    got.map_err(|stop| match stop {
        Stop::Forward(why) => forward(why),
        Stop::Write(error) => forward(error.to_string()),
    })
}

fn scoped<T>(
    record: &dyn RecordReader,
    root: &Path,
    ask: impl FnOnce(&mut Rec<'_, '_>) -> R<T>,
) -> Result<T, OpError> {
    let mut scope = record.read_scope(ReadClass::Agent)?;
    let got = {
        let mut rec = Rec::reading(scope.as_mut(), root);
        ask(&mut rec)
    };
    if got.is_err() {
        // WHY IT FAILED, where it was the scope's limit: pressure, tried again, never forwarded
        scope.query(KIND, &[Param::Text("")], &mut |_| Ok(Flow::Stop))?;
    }
    read(got)
}

/// A detail field Python reads by truth: its text, nothing, or Python's to read.
fn detail_text(detail: &Py, field: &str) -> R<Option<String>> {
    match detail.get(field) {
        Some(Py::Str(text)) if !text.is_empty() => Ok(Some(text.clone())),
        Some(value) if value.truthy() => Err(Stop::Forward("a request's Persona or Workflow")),
        _ => Ok(None),
    }
}

/// The Persona and Workflow of the request, where the caller names none (`Surface.brief`). A
/// session's request, or work it took up, is briefed with the Workflow it is governed by now.
fn from_request(rec: &mut Rec<'_, '_>, asked: &mut Asked<'_>, participant: &str) -> R<()> {
    let Some(expectation) = asked.expectation.as_deref() else {
        return Ok(());
    };
    // THE REQUEST'S OWN WORDS AS THE QUESTION when no work is named (`dispatch.request_words`,
    // as a dispatched run of it is composed); words that can't be read leave it without them.
    if asked.work.is_none() {
        let id = python::strip(expectation).to_owned();
        asked.work = match crate::message_context::request_words_read(rec, &id)? {
            Ok(words) => Some(python::strip(&words).to_owned()).filter(|work| !work.is_empty()),
            Err(_) => None,
        };
    }
    if asked.persona.is_some() && asked.workflow.is_some() {
        return Ok(());
    }
    let id = python::strip(expectation).to_owned();
    let Some(act) = rec.act(Some(&id))? else {
        return Ok(());
    };
    if act.detail.truthy() && !act.detail.is_dict() {
        return Err(Stop::Forward("an act whose `detail` isn't an object"));
    }
    if asked.persona.is_none() {
        asked.persona = detail_text(&act.detail, "persona")?;
    }
    if asked.workflow.is_some() {
        return Ok(());
    }
    // `_session_carries`: the session's own request, work it took up, or owner Work granted to it.
    if crate::session_work::session_carries(rec, &id, participant)? {
        let named = crate::change_workflow::governed_named(rec, &act)?;
        asked.workflow = crate::change_workflow::workflows_of(rec, &named)?.pop();
    }
    if asked.workflow.is_none() {
        asked.workflow = detail_text(&act.detail, "workflow")?;
    }
    Ok(())
}

/// `dispatch.declared`: the request's repository declaration -- the latest pick-up's for
/// discovered work somebody picked up, else the request's own.
fn declared(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<Py>> {
    let Some(exp) = rec.expectation(Some(expectation))? else {
        return Ok(None);
    };
    let picked = rec.children(expectation)?.into_iter().rfind(|act| {
        act.is("expectation-assigned")
            && act.detail.get("picked_up_under").is_some_and(Py::truthy)
    });
    let from = picked.as_ref().unwrap_or(&exp);
    Ok(from
        .detail
        .get("repository")
        .filter(|value| !matches!(value, Py::None))
        .cloned())
}

/// What the request says of the caller's own part: Task Gravity and the post it replies to.
struct Own {
    task_gravity: Py,
    in_reply_to: String,
    /// Whether there is a request, whose repository declaration then says where the work is.
    of_request: bool,
    repository: Option<Py>,
    /// `authority_in_force` of the stripped request, wherever one was named (`Surface.brief`).
    authority: Option<Py>,
    /// The step the request was handed for (`activity_named`), as its dispatched run is composed
    /// with it (delivery correction C5).
    activity: Option<Py>,
    /// "# The work above yours" for the request (`lineage::above_block`), or empty.
    above: String,
}

fn follow_up_py(held: &FollowUp) -> Py {
    match held {
        FollowUp::Ask => Py::str("ask"),
        FollowUp::Unrestricted => Py::str("unrestricted"),
        FollowUp::Depth(depth) => pyjson::dict([("depth", Py::Int(depth.to_string()))]),
    }
}

fn own(rec: &mut Rec<'_, '_>, expectation: Option<&str>, said: Option<Py>) -> R<Own> {
    let expectation = expectation.map(python::strip);
    let authority = match expectation {
        Some(id) => Some(crate::turns::authority_in_force_answer(rec, id)?),
        None => None,
    };
    let mut given = said;
    let mut generation = 0;
    let mut in_reply_to = String::new();
    let mut repository = None;
    let mut activity = None;
    let mut above = String::new();
    let expectation = expectation.filter(|id| !id.is_empty());
    if let Some(expectation) = expectation {
        generation = crate::session_work::discovery(rec, expectation)?.1;
        if given.is_none() {
            given = Some(follow_up_py(&crate::turns::follow_up_for(rec, expectation)?));
        }
        in_reply_to = crate::resumption::reply_target_block(rec, expectation)?;
        repository = declared(rec, expectation)?;
        // A COMPOSITION PREVIEW of the request's run (delivery correction C5): its step and the
        // work above it, as composition gives them now; never the payload a run was sent.
        activity = crate::mars::governance::activity_named(rec, expectation)
            .map_err(|_| Stop::Forward("an activity this can't read"))?
            .filter(|a| a.as_str().is_some());
        above = match crate::lineage::above_block(rec, expectation) {
            Ok(above) => above.trim_matches('\n').to_owned(),
            Err(Stop::Forward(_)) => String::new(),
            Err(stop) => return Err(stop),
        };
    }
    // `follow_up_value`, an invalid one read as `ask`
    let setting = given
        .and_then(|given| crate::agent_post::follow_up_value(&given).ok())
        .unwrap_or_else(|| Py::str("ask"));
    let depth = match setting.get("depth") {
        Some(Py::Int(depth)) => Some(depth.parse::<i128>().unwrap_or(i128::MAX)),
        _ => None,
    };
    let held = match (setting.as_str(), depth) {
        (Some("unrestricted"), _) => FollowUp::Unrestricted,
        (_, Some(depth)) => FollowUp::Depth(depth),
        _ => FollowUp::Ask,
    };
    let may_pursue_next = match held {
        FollowUp::Unrestricted => true,
        FollowUp::Depth(depth) => i128::from(generation) < depth,
        FollowUp::Ask => false,
    };
    Ok(Own {
        task_gravity: pyjson::dict([
            ("setting", setting),
            ("label", Py::Str(crate::learning::follow_up_label(held))),
            ("generation", Py::int(generation)),
            ("may_pursue_next", Py::Bool(may_pursue_next)),
        ]),
        in_reply_to,
        of_request: expectation.is_some(),
        repository,
        authority,
        activity,
        above,
    })
}

/// The kept items of one Conversation, as the overview orders them; `Err` says why one is
/// Python's to word.
fn listed(model: &Model, conversation: &str, observes: bool) -> Result<Vec<Py>, String> {
    let mut items = Vec::new();
    for (position, act) in model.trunks.in_order().enumerate() {
        // WORK IN ITS OWN RIGHT ONLY (`work.is_trunk`): the model also holds each delegated
        // request as an Operations Work item; it is its parent's to carry, never a brief's
        // outstanding work (ops-delegated review B1). Its place in the order is kept.
        if act.conversation.as_deref() != Some(conversation) || !model.trunks.in_own_right(&act.id)
        {
            continue;
        }
        match model.items.get(&act.id) {
            Some(held) if observes || !held.moves => match &held.item {
                Ok(item) => items.push((position, item.clone())),
                Err(why) => return Err(why.clone()),
            },
            Some(_) => return Err("a run no end names, and nothing observes runs".into()),
            None => return Err("a work item the kept model does not hold".into()),
        }
    }
    crate::work_overview_op::ordered(&mut items);
    Ok(items
        .into_iter()
        .map(|(_, item)| item)
        .filter(|item| !matches!(item.get("objective_met"), Some(Py::Bool(true))))
        .collect())
}

/// Whom [`new_requests`] lists for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listed {
    /// Every Work item, as Operations lists them (`/api/work`): a delegated request included.
    Operations,
    /// Work in its own right (`work.is_trunk`), as an agent's brief lists it.
    OwnRight,
}

/// The requests recorded after the model's cursor that it does not hold yet and that `listed`
/// lists, in this Conversation or (`None`) any, in write order. `None` where more was written than
/// a tail reads.
pub fn new_requests(
    scope: &mut dyn ReadScope,
    model_cursor: Position,
    mut trunks: Trunks,
    held: &[String],
    conversation: Option<&str>,
    listed: Listed,
) -> Result<Option<Vec<Act>>, OpError> {
    let Some(tail) = since(scope, model_cursor, CAP)? else {
        return Ok(None);
    };
    let fetched = Trunks::fetch(scope, &tail)?;
    trunks.after(&tail, fetched);
    Ok(Some(
        tail.acts
            .into_iter()
            .map(|(_, act)| act)
            .filter(|act| {
                act.is("expectation-recorded")
                    && conversation.is_none_or(|cid| act.conversation.as_deref() == Some(cid))
                    && !held.contains(&act.id)
                    // what the read lists (`CurrentWork.standing(own_right=)`)
                    && match listed {
                        Listed::Operations => trunks.contains(&act.id),
                        Listed::OwnRight => trunks.in_own_right(&act.id),
                    }
            })
            .collect(),
    ))
}

/// The requests recorded after the model's cursor that it does not hold yet, in this
/// Conversation and work of their own (`CurrentWork.standing`'s `recorded_since`), each by its
/// post's first line. `None` where more was written than a tail reads.
fn recorded_since(
    scope: &mut dyn ReadScope,
    model_cursor: Position,
    trunks: Trunks,
    held: &[String],
    conversation: &str,
) -> Result<Option<Vec<Py>>, OpError> {
    let Some(new) =
        new_requests(scope, model_cursor, trunks, held, Some(conversation), Listed::OwnRight)?
    else {
        return Ok(None);
    };
    let mut rows = Vec::new();
    for act in &new {
        let mut title = String::new();
        if let Some(turn) = act.turn.as_deref().filter(|turn| !turn.is_empty()) {
            let mut body = None;
            scope.query(TURN_BODY, &[Param::Text(turn)], &mut |row| {
                body = mentis_ops::acts::text(row, 0)?;
                Ok(Flow::Stop)
            })?;
            if let Some(body) = body.as_deref().and_then(pyjson::loads) {
                let mut words = Vec::new();
                for part in body.get("parts").and_then(Py::as_list).unwrap_or(&[]) {
                    if part.get("type").and_then(Py::as_str) != Some("text") {
                        continue;
                    }
                    words.push(match part.get("text") {
                        None => "",
                        Some(Py::Str(text)) => text,
                        Some(_) => return Err(forward("Turn text is not text")),
                    });
                }
                title = python::first_line(python::strip(&words.join(" ")), 120).to_owned();
            }
        }
        if title.is_empty() {
            title = act.id.clone();
        }
        rows.push(pyjson::dict([
            ("id", Py::str(&act.id)),
            ("title", Py::Str(title)),
            ("recorded_since", Py::Bool(true)),
        ]));
    }
    Ok(Some(rows))
}

/// `orientation.outstanding`: `outstanding_work`, and why not or how it stands where the kept
/// work is not current, set on `shared`.
fn outstanding(
    shared: &mut Py,
    record: &dyn RecordReader,
    kept: &CurrentWork,
    root: &Path,
    conversation: &str,
) -> Result<(), OpError> {
    let observes = kept.observes();
    let python_words = |why: String| forward(format!("brief work Python words: {why}"));
    // The model as it stands where it can't be brought up in time, with how it stands.
    let mut behind: Option<(Position, Option<Position>, Option<String>)> = None;
    let items = match kept.current(record, WAIT, |model| listed(model, conversation, observes)) {
        Ok(items) => items.map_err(python_words)?,
        Err(why) => {
            let held = kept.with(|model| {
                model.map(|model| (model.cursor, listed(model, conversation, observes)))
            });
            match (held, why) {
                (None, NotCurrent::Failed(failed)) => {
                    shared.set("outstanding_work", Py::List(Vec::new()));
                    shared.set(
                        "outstanding_work_why_not",
                        Py::Str(format!("current work could not be prepared: {failed}")),
                    );
                    return Ok(());
                }
                (None, _) => {
                    shared.set("outstanding_work", Py::List(Vec::new()));
                    shared.set("outstanding_work_why_not", Py::str(PREPARING));
                    return Ok(());
                }
                (Some((cursor, items)), why) => {
                    let (record_at, failed) = match why {
                        NotCurrent::Behind { record_at, .. } => (Some(record_at), None),
                        NotCurrent::Failed(failed) => (None, Some(failed)),
                        // the record's position is read again below: measured, not a failure
                        NotCurrent::NotReady | NotCurrent::Unchecked(_) => (None, None),
                    };
                    behind = Some((cursor, record_at, failed));
                    items.map_err(python_words)?
                }
            }
        }
    };
    let mut scope = record.read_scope(ReadClass::Agent)?;
    let owner = mentis_ops::window::classify::owner_of(scope.as_mut())?;
    let mut rows = Vec::new();
    for (at, item) in items.iter().enumerate() {
        let id = item
            .get("expectation")
            .and_then(Py::as_str)
            .ok_or_else(|| forward("a work item naming no request"))?;
        let title = item
            .get("title")
            .filter(|title| title.truthy())
            .cloned()
            .unwrap_or_else(|| Py::str(id));
        let mut row = pyjson::dict([("id", Py::str(id)), ("title", title)]);
        // AN EARLIER ROUND THE OWNER HAS SINCE REPLIED PAST says so
        if at < REPLIED_MOST && owner.is_some() {
            let got = {
                let mut rec = Rec::reading(scope.as_mut(), root);
                crate::work_overview_op::owner_replied_later(&mut rec, id, owner.as_deref())
            };
            if let Some(later) = read(got)? {
                row.set(
                    "owner_replied",
                    Py::Str(format!(
                        "owner replied: {} \u{2192} {}",
                        later.get("turn").and_then(Py::as_str).unwrap_or(""),
                        later.get("request").and_then(Py::as_str).unwrap_or("")
                    )),
                );
            }
        }
        rows.push(row);
    }
    let Some((cursor, record_at, failed)) = behind else {
        shared.set("outstanding_work", Py::List(rows));
        return Ok(());
    };
    let now = record_at.unwrap_or_else(|| scope.position());
    let held: Vec<String> = kept.with(|model| model.map_or_else(Vec::new, |m| m.trunks.ids()));
    let trunks = kept
        .with(|model| model.map(|m| m.trunks.clone()))
        .unwrap_or_default();
    let mut standing = pyjson::dict([
        ("as_of", Py::Str(cursor_text(cursor))),
        ("record_at", Py::Str(cursor_text(now))),
        ("behind", Py::Bool(now != cursor)),
        ("failed", Py::opt_str(failed.as_deref())),
    ]);
    let mut listed = Vec::new();
    if let Some(since) = recorded_since(scope.as_mut(), cursor, trunks, &held, conversation)? {
        listed = since.clone();
        standing.set(
            "recorded_since",
            Py::List(
                since
                    .iter()
                    .map(|row| {
                        pyjson::dict([("id", row.get("id").cloned().unwrap_or(Py::None))])
                    })
                    .collect(),
            ),
        );
    }
    listed.extend(rows);
    shared.set("outstanding_work", Py::List(listed));
    shared.set("outstanding_work_standing", standing);
    Ok(())
}

/// The answer, or why there is none here: one attempt, as [`read_brief`] makes them.
pub fn answered(
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    kept: &CurrentWork,
    root: &Path,
    asker: &Asker,
) -> Result<Py, OpError> {
    let mut asked = Asked::read(args, asker)?;
    let participant = asker.participant.clone().filter(|held| !held.is_empty());
    scoped(record, root, |rec| {
        from_request(rec, &mut asked, participant.as_deref().unwrap_or(""))
    })?;
    // WHO AND WHAT FIRST, refused before anything is composed.
    let given = match asked.conversation {
        Some(Value::String(given)) if !python::strip(given).is_empty() => given,
        _ => {
            return Ok(refusal(
                "brief needs `conversation`, a Conversation's ent-... id (`orient` lists them)",
            ));
        }
    };
    let conversation = python::strip(given);
    let mut scope = record.read_scope(ReadClass::Agent)?;
    let mut is_conversation = false;
    scope.query(KIND, &[Param::Text(conversation)], &mut |row| {
        is_conversation = row.value(0)?.text() == Some("entry")
            && row.value(1)?.text() == Some("conversation");
        Ok(Flow::Stop)
    })?;
    if !is_conversation {
        let shown = python::repr(given)
            .ok_or_else(|| forward("a Conversation id Python would represent differently"))?;
        return Ok(refusal(format!(
            "{shown} is not a Conversation in this record"
        )));
    }
    let Some(participant) = participant else {
        return Ok(refusal(
            "this caller's grant names no Participant, so there is nobody to compose the brief \
             for (what is owed to you depends on who you are)",
        ));
    };
    let mut worn: Option<(String, Py)> = None;
    if let Some(persona) = &asked.persona {
        match standing_material(scope.as_mut(), persona, "persona", true)? {
            Ok(found) => worn = Some(found),
            Err(why) => return Ok(refusal(why)),
        }
    }
    let mut named: Option<(String, Py)> = None;
    if let Some(workflow) = &asked.workflow {
        match standing_material(scope.as_mut(), workflow, "workflow", false)? {
            Ok(found) => named = Some(found),
            Err(why) => return Ok(refusal(why)),
        }
    }
    drop(scope);

    let access = match asker.conversation.as_deref().filter(|held| !held.is_empty()) {
        Some(held) => format!("conversation:{held}"),
        None => "brain".to_owned(),
    };
    let mut shared =
        brief::durable_foundation(record, ReadClass::Agent, conversation, &access)?;
    outstanding(&mut shared, record, kept, root, conversation)?;

    let own = scoped(record, root, |rec| {
        own(rec, asked.expectation.as_deref(), asked.follow_up.clone())
    })?;
    let behavioural: Vec<String> = named.iter().map(|(id, _)| id.clone()).collect();
    let mut scope = record.read_scope(ReadClass::Agent)?;
    let composition = brief::composed(
        scope.as_mut(),
        root,
        &compose::Args {
            conversation,
            participant: &participant,
            persona: worn.as_ref().map(|(id, _)| id.as_str()),
            behavioural: &behavioural,
            question: asked.work.as_deref(),
            activity: own.activity.as_ref(),
            carrying: None,
            request: "",
        },
    )?;
    drop(scope);
    let mut scope = record.read_scope(ReadClass::Agent)?;
    let composed = brief::delivered(
        scope.as_mut(),
        &composition,
        asked.work.as_deref(),
        if own.of_request {
            compose::Repository::Declared(own.repository.as_ref())
        } else {
            compose::Repository::Unstated
        },
    )?;
    let alias = {
        let mut rec = Rec::reading(scope.as_mut(), root);
        read(crate::contribute::alias(&mut rec, &participant))?
    };
    let entry = |held: &Option<(String, Py)>| held.as_ref().map(|(id, _)| id.clone());
    let mut mine = pyjson::dict([
        ("for", Py::str(&participant)),
        ("persona", Py::opt_str(entry(&worn).as_deref())),
        ("workflow", Py::opt_str(entry(&named).as_deref())),
        ("delivered", Py::Str(composed.delivered)),
        ("levels", Py::List(composed.levels)),
        ("withheld", Py::List(composed.withheld)),
        ("task_gravity", own.task_gravity),
    ]);
    if !own.in_reply_to.is_empty() {
        mine.set("in_reply_to", Py::Str(own.in_reply_to));
    }
    if !own.above.is_empty() {
        mine.set("above", Py::Str(own.above));
    }
    let carried = brief::Carried {
        persona: worn.as_ref().map(|(_, wearing)| wearing),
        workflow: named.as_ref().map(|(_, named)| named),
        authority: own.authority.as_ref(),
    };
    if !asked.detail {
        return brief::compact(&shared, &mine, &participant, &alias, carried);
    }
    let mut scope = record.read_scope(ReadClass::Agent)?;
    let parts = brief::detailed(
        scope.as_mut(),
        conversation,
        &participant,
        &composition,
        asked.work.as_deref(),
        carried,
    )?;
    let mut parts = parts;
    if let Some(authority) = own.authority {
        parts.push(("authority", authority));
    }
    brief::whole(parts, &shared, &mine, &participant, &alias)
}

/// `brief` as the agent door asks it. Blocking.
pub fn read_brief(
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    kept: &CurrentWork,
    root: &Path,
    asker: &Asker,
) -> Read {
    let got = crate::pressure::patiently(crate::pressure::patience(), || {
        answered(args, record, kept, root, asker)
    });
    match got {
        Ok(value) => Read::Body(value.dumps().into_bytes()),
        Err(error) if crate::pressure::under_pressure(&error) => Read::Busy,
        Err(OpError::Record(_)) => Read::Unavailable,
        Err(_) => Read::NotOwned,
    }
}
