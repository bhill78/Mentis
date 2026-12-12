//! What a post that replies means for the work it asks for, read from the record and never from
//! words: which open request it continues and what that may organise (`posting.continuation`,
//! `continuation_candidates`), the earlier requests the work relates to and what it keeps of what
//! they demanded (`dispatch.work_requirements`, `requirements.derive`), the Workflows and the
//! runtime it carries on, the post it answers (`threads.in_reply_to`), and the claim a replied-to
//! question was holding (`completion.reconcile_held_by`).
//!
//! Every read is by id, or by an indexed Turn, cause or reference target. A value Python would
//! trip on, or spell its own way, forwards the whole post.

use mentis_record::pyjson::{Py, dict};
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, R, Rec, delegation, fwd, is_finding, py_repr, text_col};
use crate::session_work::{assigned_carrier, governed_named};
use crate::thread_placement::{conversation_of, requests_of_post};
use crate::turns::{EXPECTATION, authority_in_force, authority_of, links_from};

const REPLIES_TO: &str = "replies-to";
const MET: &str = "expectation-met";
const RETURNED: &str = "result-returned";
const AWAITED: &str = "work-awaited";
/// The most steps `_enclosing_work` walks.
const MOST_UP: usize = 64;

/// The acts naming a request in their `about` as awaited, by the reference index.
const AWAITERS: &str = "SELECT src FROM ref_index WHERE target = ?1 \
     AND kind = 'act:work-awaited'";
/// How far into the acts the reference index has read (`ref_index_mark`).
const REF_MARK: &str = "SELECT op_seq FROM ref_index_mark WHERE one = 1";
/// The waits written after the index's mark (a writer that did not keep it), by `seq`.
const AWAITERS_AFTER: &str = "SELECT id FROM operational WHERE seq > ?1 \
     AND act = 'work-awaited' ORDER BY seq";

pub const STATEMENTS: [&str; 3] = [AWAITERS, REF_MARK, AWAITERS_AFTER];

/// `worker.AUTHORITY`, in its own order: the organising operations and `coordinate`.
const ORGANISING: [&str; 7] = [
    "open_topic",
    "open_conversation",
    "summon_participant",
    "propose_material",
    "respond",
    "write_source",
    "coordinate",
];

/// Operations that only a Work-specific explicit grant may carry. They are also the only
/// authority a delegation passes on (`delegate`): organising authority and `coordinate` never are.
pub(crate) const GOVERNED: [&str; 2] = ["initiate_release", "submit_job"];

/// What the author's spec says about what the work may do.
#[derive(Clone, Copy)]
pub(crate) struct Said<'a> {
    pub(crate) coordinate: bool,
    pub(crate) authority: Option<&'a [String]>,
    /// A follow-up permission is stated.
    pub(crate) permissions: bool,
}

/// A refusal of an `authority` list, naming what may be organised: `list(AUTHORITY)` where the
/// list names a capability, `list(AUTHORITY_ALLOWED)` (the governed operations too) where it names
/// an operation that is not one (`posting.owe`).
fn authority_refusal(words: String, allowed: bool) -> Py {
    let governed: &[&str] = if allowed { &GOVERNED } else { &[] };
    dict([
        ("error", Py::str(words)),
        (
            "organising",
            Py::List(ORGANISING.iter().chain(governed.iter()).map(|op| Py::str(*op)).collect()),
        ),
    ])
}

/// `sorted(set(AUTHORITY))`, as a grant records it.
pub(crate) const AUTHORITY_SORTED: [&str; 7] = [
    "coordinate",
    "open_conversation",
    "open_topic",
    "propose_material",
    "respond",
    "summon_participant",
    "write_source",
];

/// The open request a reply may continue (`continuation_candidates`).
pub(crate) struct Candidate {
    pub(crate) expectation: String,
    turn: Option<String>,
    pub(crate) number: Option<i64>,
    operations: Vec<String>,
    via: Option<String>,
}

impl Candidate {
    fn py(&self) -> Py {
        let mut out = dict([
            ("expectation", Py::str(&self.expectation)),
            ("turn", Py::opt_str(self.turn.as_deref())),
            ("number", self.number.map_or(Py::None, Py::int)),
            ("operations", strings(&self.operations)),
        ]);
        if let Some(via) = &self.via {
            out.set("via", Py::str(via));
        }
        out
    }
}

/// What one dispatch continues, and what it may therefore organise.
pub(crate) struct Plan {
    pub(crate) continues: Option<String>,
    pub(crate) operations: Option<Vec<String>>,
    pub(crate) source: Option<&'static str>,
    pub(crate) because: String,
}

impl Plan {
    /// The plan as the post's answer says it.
    pub(crate) fn py(&self) -> Py {
        dict([
            ("continues", Py::opt_str(self.continues.as_deref())),
            (
                "operations",
                self.operations.as_deref().map_or(Py::None, strings),
            ),
            ("source", Py::opt_str(self.source)),
            ("because", Py::str(&self.because)),
        ])
    }
}

fn strings(items: &[String]) -> Py {
    Py::List(items.iter().map(Py::str).collect())
}

/// `cv.turn_number(turn)`: its place in its own Conversation.
pub(crate) fn turn_number(rec: &mut Rec<'_, '_>, turn: &str) -> R<Option<i64>> {
    let Some(home) = conversation_of(rec, turn)? else {
        return Ok(None);
    };
    crate::agent_post::number_in(rec, &home, turn)
}

/// `state["satisfied_by"]`, as far as whether there is any.
fn satisfied(rec: &mut Rec<'_, '_>, expectation: &str) -> R<bool> {
    Ok(crate::outcomes::own_acts(rec, expectation)?
        .iter()
        .any(|a| a.is(MET)))
}

/// `steps_up(a)`: whether an expectation was raised under the work as part of it.
fn steps_up(rec: &mut Rec<'_, '_>, a: &Act) -> R<bool> {
    if matches!(
        a.detail_get("expects")?.and_then(Py::as_str),
        Some("decision" | "input")
    ) {
        return Ok(true);
    }
    Ok(a.detail_get("returns_to")?.is_some_and(Py::truthy)
        && !is_finding(rec, a)?
        && !satisfied(rec, &a.id)?)
}

fn consider(
    rec: &mut Rec<'_, '_>,
    seen: &mut Vec<String>,
    out: &mut Vec<Candidate>,
    asked: (&str, &str, bool),
    expectation: &str,
    via: Option<&str>,
) -> R<()> {
    let (requester, carrier, ordinary) = asked;
    if seen.iter().any(|id| id == expectation) {
        return Ok(());
    }
    seen.push(expectation.to_owned());
    let Some(a) = rec.expectation(Some(expectation))? else {
        return Ok(());
    };
    if a.actor.as_deref() != Some(requester)
        || satisfied(rec, expectation)?
        || assigned_carrier(rec, &a)?.0.as_deref() != Some(carrier)
    {
        return Ok(());
    }
    if authority_of(rec, expectation)?.0.is_empty() && via.is_none() && !ordinary {
        return Ok(());
    }
    let number = match a.turn.as_deref() {
        Some(turn) => turn_number(rec, turn)?,
        None => None,
    };
    let operations = authority_in_force(rec, expectation)?;
    out.push(Candidate {
        expectation: expectation.to_owned(),
        turn: a.turn.clone(),
        number,
        operations,
        via: via.map(str::to_owned),
    });
    Ok(())
}

/// `Conversations.continuation_candidates`. `asked`: (requester, carrier, ordinary).
pub(crate) fn candidates(
    rec: &mut Rec<'_, '_>,
    replying_to: &str,
    asked: (&str, &str, bool),
) -> R<Vec<Candidate>> {
    let mut turns = vec![replying_to.to_owned()];
    for (_, to) in links_from(rec, replying_to, REPLIES_TO)? {
        if !turns.contains(&to) {
            turns.push(to);
        }
    }
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for turn in turns {
        for a in rec.on_turn(&turn)? {
            if !a.is(EXPECTATION) {
                continue;
            }
            consider(rec, &mut seen, &mut out, asked, &a.id, None)?;
            if let Some(cause) = a.caused_by.clone().filter(|c| !c.is_empty())
                && steps_up(rec, &a)?
            {
                consider(rec, &mut seen, &mut out, asked, &cause, Some(&a.id))?;
            }
        }
    }
    // One line of work is not two candidates: the nearer continuation stands for its ancestor.
    let mut continued = Vec::new();
    for c in &out {
        if let Some(cause) = rec.act(Some(&c.expectation))?.and_then(|a| a.caused_by) {
            continued.push(cause);
        }
    }
    out.retain(|c| !continued.contains(&c.expectation));
    Ok(out)
}

/// `posting.continuation`. `Err` is Python's refusal body, nothing written.
pub(crate) fn plan(
    rec: &mut Rec<'_, '_>,
    participant: &str,
    said: Said<'_>,
    author: &str,
    replying_to: Option<&str>,
) -> R<Result<Plan, Py>> {
    let says_permissions = said.permissions || said.authority.is_some() || said.coordinate;
    let mut found = match replying_to {
        Some(to) => candidates(rec, to, (author, participant, false))?,
        None => Vec::new(),
    };
    if found.is_empty()
        && says_permissions
        && let Some(to) = replying_to
    {
        found = candidates(rec, to, (author, participant, true))?;
    }
    // `coordinate` grants the organising set unless the spec names its own list.
    let explicit: Option<Vec<String>> = match said.authority {
        Some(named) => Some(named.to_vec()),
        None => said
            .coordinate
            .then(|| ORGANISING.iter().map(|op| (*op).to_owned()).collect()),
    };
    if let Some(named) = &explicit {
        let listed = |ops: &[&String]| {
            py_repr(&Py::List(ops.iter().map(|op| Py::str(op.as_str())).collect()))
        };
        let capability: Vec<&String> = named.iter().filter(|op| *op == "delegate").collect();
        if !capability.is_empty() {
            return Ok(Err(authority_refusal(format!(
                "{} is not authority: every run can hand on the work it carries, with its \
                 runtime, model, effort and participant. To let this work organise work beyond \
                 what it carries -- pick up discovered work -- name 'coordinate'",
                listed(&capability)?
            ), false)));
        }
        let unknown: Vec<&String> = named
            .iter()
            .filter(|op| !ORGANISING.contains(&op.as_str()) && !GOVERNED.contains(&op.as_str()))
            .collect();
        if !unknown.is_empty() {
            return Ok(Err(authority_refusal(format!(
                "authority names operations that are not organising operations: {}",
                listed(&unknown)?
            ), true)));
        }
    }
    if found.len() > 1 && explicit.is_none() {
        let numbers: Vec<String> = found
            .iter()
            .map(|c| format!("#{}", c.number.map_or_else(|| "None".into(), |n| n.to_string())))
            .collect();
        return Ok(Err(dict([
            (
                "error",
                Py::str(format!(
                    "this reply could continue more than one piece of organising work ({}). \
                     Reply to the Turn of the one you mean, or say what it may organise.",
                    numbers.join(", ")
                )),
            ),
            (
                "ambiguous_continuation",
                Py::List(found.iter().map(Candidate::py).collect()),
            ),
        ])));
    }
    let chosen = if found.len() == 1 { found.pop() } else { None };
    if let Some(mut operations) = explicit {
        operations.sort();
        operations.dedup();
        return Ok(Ok(Plan {
            continues: chosen.map(|c| c.expectation),
            operations: Some(operations),
            source: Some("explicit"),
            because: if said.coordinate {
                "the author granted this work coordination".into()
            } else {
                "the author said what this work may organise".into()
            },
        }));
    }
    Ok(Ok(match chosen {
        Some(chosen) => Plan {
            because: format!(
                "continues the author's {}request at #{}",
                if chosen.operations.is_empty() {
                    ""
                } else {
                    "authorised "
                },
                chosen
                    .number
                    .map_or_else(|| "None".into(), |n| n.to_string())
            ),
            continues: Some(chosen.expectation),
            operations: Some(chosen.operations),
            source: Some("continuation"),
        },
        None => Plan {
            continues: None,
            operations: None,
            source: None,
            because: "no authorised work is being continued".into(),
        },
    }))
}

/// `posting.continued_request`: the request whose result, the same carrier's, this reply answers.
pub(crate) fn continued_request(
    rec: &mut Rec<'_, '_>,
    replying_to: &str,
    carrier: &str,
) -> R<Option<String>> {
    for a in rec.on_turn(replying_to)? {
        if !a.is(RETURNED) || a.actor.as_deref() != Some(carrier) {
            continue;
        }
        if let Some(started) = rec.act(a.caused_by.as_deref())?
            && let Some(cause) = started.caused_by.filter(|c| !c.is_empty())
        {
            return Ok(Some(cause));
        }
    }
    Ok(None)
}



/// `posting.handed_over_request`: the request a replied-to post belongs to, when this reply
/// continues none by [`plan`] or [`continued_request`] -- a result put to another Participant, or
/// a post of work that granted nothing. The lineage follows it, so the owner's earlier words and
/// what the work carried stay told; nothing else does: no authority, runtime, Workflow or activity
/// comes with it. What the post answered comes before what it asked for; a post that answered
/// several requests names none of them.
pub(crate) fn handed_over_request(
    rec: &mut Rec<'_, '_>,
    replying_to: &str,
    addressee: &str,
) -> R<Option<String>> {
    let requests = requests_of_post(rec, replying_to)?;
    let mut answered = requests.iter().filter(|(_, recorded)| !recorded);
    Ok(match (answered.next(), answered.next()) {
        (Some((one, _)), None) => Some(one.clone()),
        (Some(_), Some(_)) => None,
        // Several recorded on one post are the same words put to several Participants: the
        // addressee's own, where one is theirs.
        (None, _) => {
            for (request, _) in &requests {
                if let Some(exp) = rec.expectation(Some(request))?
                    && assigned_carrier(rec, &exp)?.0.as_deref() == Some(addressee)
                {
                    return Ok(Some(request.clone()));
                }
            }
            requests.into_iter().next().map(|(request, _)| request)
        }
    })
}

/// `posting.carried_governed`: the Workflows the continued request names as governing it.
/// Only a Workflow is carried (owner's scope item 6, 2026-10-29); a Discipline or other material
/// named for the earlier request is not assumed for this one. Its step is carried with it (R4).
pub(crate) fn carried_governed(rec: &mut Rec<'_, '_>, continued: &str) -> R<Vec<String>> {
    let Some(request) = rec.act(Some(continued))? else {
        return Ok(Vec::new());
    };
    let mut out: Vec<String> = Vec::new();
    for named in governed_named(rec, &request)? {
        if !named.truthy() {
            continue;
        }
        let Py::Str(named) = named else {
            return fwd("governed material that isn't a reference");
        };
        if out.contains(&named) {
            continue;
        }
        let Some(kind) = rec
            .entry(&named)?
            .and_then(|e| e.def_name)
            .filter(|k| !k.is_empty())
        else {
            continue;
        };
        if !crate::agent_post::fields_with_input(rec, &kind, "activities")?.is_empty() {
            out.push(named);
        }
    }
    Ok(out)
}

/// `threads.in_reply_to`: the post replied to, its author, and the requests it belongs to.
pub(crate) fn in_reply_to(rec: &mut Rec<'_, '_>, replies_to: &str) -> R<Option<Py>> {
    let Some(entry) = rec.entry(replies_to)? else {
        return Ok(None);
    };
    let mut requests: Vec<String> = Vec::new();
    for (request, _) in requests_of_post(rec, replies_to)? {
        if !requests.contains(&request) {
            requests.push(request);
        }
    }
    for request in requests.clone() {
        let Some(exp) = rec.expectation(Some(&request))? else {
            continue;
        };
        if delegation(rec, &exp)?.is_none() {
            continue;
        }
        if let Some(parent) = rec.expectation(exp.caused_by.as_deref())?
            && !requests.contains(&parent.id)
        {
            requests.push(parent.id);
        }
    }
    let number = turn_number(rec, replies_to)?;
    Ok(Some(dict([
        ("turn", Py::str(replies_to)),
        ("author", Py::opt_str(entry.attributed_to.as_deref())),
        ("number", number.map_or(Py::None, Py::int)),
        ("requests", strings(&requests)),
    ])))
}

/// `awaited_by`: every request that declared it waits on this one, by the reference index and
/// whatever was written past its mark.
pub(crate) fn awaited_by(rec: &mut Rec<'_, '_>, awaited: &str) -> R<Vec<String>> {
    let mut ids: Vec<String> = Vec::new();
    rec.tx
        .query(AWAITERS, &[Param::Text(awaited)], &mut |row| {
            ids.extend(text_col(row, 0)?);
            Ok(Flow::Continue)
        })?;
    let mut mark: i64 = 0;
    rec.tx.query(REF_MARK, &[], &mut |row| {
        mark = row.value(0)?.integer().unwrap_or(0);
        Ok(Flow::Stop)
    })?;
    rec.tx
        .query(AWAITERS_AFTER, &[Param::Integer(mark)], &mut |row| {
            ids.extend(text_col(row, 0)?);
            Ok(Flow::Continue)
        })?;
    let mut waits: Vec<Act> = Vec::new();
    for id in ids {
        if waits.iter().any(|a| a.id == id) {
            continue;
        }
        if let Some(a) = rec.act(Some(&id))?.filter(|a| a.is(AWAITED)) {
            waits.push(a);
        }
    }
    waits.sort_by_key(|a| a.seq);
    let mut out: Vec<String> = Vec::new();
    for wait in waits {
        if wait.about_first()?.and_then(Py::as_str) == Some(awaited)
            && let Some(waiter) = wait.caused_by.filter(|c| !c.is_empty())
            && !out.contains(&waiter)
        {
            out.push(waiter);
        }
    }
    Ok(out)
}

/// `_enclosing_work`: the request this one was asked or delegated under.
fn enclosing_work(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<String>> {
    let mut current = rec.act(Some(expectation))?.and_then(|a| a.caused_by);
    let mut seen: Vec<String> = Vec::new();
    while let Some(id) = current.filter(|c| !c.is_empty() && !seen.contains(c)) {
        if seen.len() >= MOST_UP {
            break;
        }
        seen.push(id.clone());
        let Some(a) = rec.act(Some(&id))? else {
            return Ok(None);
        };
        if a.is(EXPECTATION) {
            return Ok(Some(a.id));
        }
        current = a.caused_by;
    }
    Ok(None)
}

/// A claim of met an open question was holding is reconciled again once it is answered
/// (`reconcile_held_by`): the question a choice answered or withdrew, and every question asked on
/// the post replied to. For each, the work it was asked under and every work waiting on it.
pub(crate) fn reconcile_answered(
    rec: &mut Rec<'_, '_>,
    chosen: Option<String>,
    replies_to: Option<&str>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<()> {
    let mut questions: Vec<String> = chosen.into_iter().collect();
    if let Some(replies_to) = replies_to {
        for a in rec.on_turn(replies_to)? {
            if a.is(EXPECTATION)
                && a.detail_get("expects")?.and_then(Py::as_str) == Some("decision")
                && !questions.contains(&a.id)
            {
                questions.push(a.id);
            }
        }
    }
    for question in questions {
        let mut targets: Vec<String> = enclosing_work(rec, &question)?.into_iter().collect();
        for waiter in awaited_by(rec, &question)? {
            if !targets.contains(&waiter) {
                targets.push(waiter);
            }
        }
        for target in targets {
            crate::review_writes::reconcile_held(rec, &target, now, new_id)?;
            rec.forget();
        }
    }
    Ok(())
}
