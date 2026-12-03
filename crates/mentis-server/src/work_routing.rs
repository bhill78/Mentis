//! What a piece of work requires, read against the record (`dispatch.work_requirements`), and the
//! tier it needs with everything that decided it (`dispatch.routing_inputs`): the shape a
//! request records and every run of it reads.
//!
//! [`crate::requirements`] is the pure contract; this is its lineage. What work continues is
//! read from the record and never from words: a Turn it references (or the Turn that replies
//! to), the Turn that started the work it is delegated under, and earlier delegations of the
//! same activity to the same Participant. One reply hop, one Conversation. What it inherits is
//! what those requests recorded. An `implements` takes its own requirements only where its
//! `relation_ref` names an approval that is the owner's own act.
//!
//! Reads are point reads, one Turn's acts, one request's children and the reference index.

use mentis_record::pyjson::{self, Py};
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, R, Rec, fwd, text_col};
use crate::requirements::{self, Asked, Continuation, Inherited, Lineage, Said};

const EXPECTATION: &str = "expectation-recorded";
const STARTED: &str = "execution-started";
const RETURNED: &str = "result-returned";
const ASSIGNED: &str = "expectation-assigned";
const DELEGATED: &str = "work-delegated";
const VERDICT: &str = "result-verdict";
const ANSWERED: &str = "decision-answered";
const REPLIES_TO: &str = "replies-to";
/// `routing.TIERS`, least first.
const TIERS: [&str; 3] = ["economy", "coding", "frontier"];

/// The owner's verdicts naming a request in their `about`, by the reference index.
const VERDICTS_NAMING: &str =
    "SELECT src FROM ref_index WHERE target = ?1 AND kind = 'act:result-verdict'";
/// How far into the acts the reference index has read (`ref_index_mark`).
const REF_MARK: &str = "SELECT op_seq FROM ref_index_mark WHERE one = 1";
/// The verdicts written after the index's mark, by `seq`.
const VERDICTS_AFTER: &str =
    "SELECT id FROM operational WHERE seq > ?1 AND act = 'result-verdict' ORDER BY seq";

/// Every statement this module adds to the door's own (`door_query_plans`).
pub const STATEMENTS: [&str; 3] = [VERDICTS_NAMING, REF_MARK, VERDICTS_AFTER];

fn strs(items: &[String]) -> Py {
    Py::List(items.iter().map(Py::str).collect())
}

fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn repr(text: &str) -> R<String> {
    match pyjson::repr(text) {
        Some(quoted) => Ok(quoted),
        None => fwd("a value Rust can't quote as Python does"),
    }
}

/// `routing.DIFFICULTY_TIER.get(difficulty)`.
fn difficulty_tier(difficulty: Option<&str>) -> Option<&'static str> {
    Some(match difficulty? {
        "mechanical" => "economy",
        "bounded" | "routine" => "coding",
        "complex" | "architecture" | "debugging" => "frontier",
        _ => return None,
    })
}

fn tier_rank(tier: &str) -> Option<usize> {
    TIERS.iter().position(|t| *t == tier)
}

/// `routing.TARGET_EFFORT.get(tier)`.
fn target_effort(tier: Option<&str>) -> Option<&'static str> {
    Some(match tier? {
        "economy" => "low",
        "coding" => "medium",
        "frontier" => "high",
        _ => return None,
    })
}

/// `_is_work_request(act)`: a recorded request for work, not a decision asked of somebody.
fn is_work_request(act: &Act) -> R<bool> {
    Ok(act.is(EXPECTATION) && act.detail_get("expects")?.and_then(Py::as_str) != Some("decision"))
}

/// `_work_on_turn(cv, turn)`: the work a Turn names, as (request, how): a result returned on it,
/// a request it answers, or a request recorded on it.
fn work_on_turn(rec: &mut Rec<'_, '_>, turn: &str) -> R<Vec<(String, &'static str)>> {
    let acts = rec.on_turn(turn)?;
    let mut out = Vec::new();
    for a in acts.iter().filter(|a| a.is(RETURNED)) {
        let Some(start) = a.caused_by.clone().filter(|c| !c.is_empty()) else {
            continue;
        };
        if let Some(start) = rec.act(Some(&start))?
            && start.is(STARTED)
            && let Some(exp) = start.caused_by.filter(|e| !e.is_empty())
        {
            out.push((exp, "a result was returned on"));
        }
    }
    for a in acts.iter().filter(|a| a.is("turn-said")) {
        let Some(cause) = a.caused_by.clone().filter(|c| !c.is_empty()) else {
            continue;
        };
        if let Some(asked) = rec.act(Some(&cause))?
            && is_work_request(&asked)?
        {
            out.push((cause, "it answers"));
        }
    }
    for a in &acts {
        if is_work_request(a)? {
            out.push((a.id.clone(), "it was requested on"));
        }
    }
    Ok(out)
}

/// `_replied_to(cv, turn)`: the Turns this Turn replies to.
fn replied_to(rec: &mut Rec<'_, '_>, turn: &str) -> R<Vec<String>> {
    Ok(crate::turns::links_from(rec, turn, REPLIES_TO)?
        .into_iter()
        .map(|(_, to)| to)
        .filter(|to| !to.is_empty())
        .collect())
}

/// `_conversation_of_request(cv, exp)`: its act's Conversation.
fn conversation_of_request(rec: &mut Rec<'_, '_>, exp: &str) -> R<Option<String>> {
    let Some(act) = rec.act(Some(exp))? else {
        return Ok(None);
    };
    match act.conversation.filter(|c| !c.is_empty()) {
        Some(conversation) => Ok(Some(conversation)),
        None => match act.turn.as_deref().filter(|t| !t.is_empty()) {
            Some(turn) => crate::thread_placement::conversation_of(rec, turn),
            None => Ok(None),
        },
    }
}

/// The whole activity label, Workflow and key, or `None` for anything that is not one.
fn label(said: Option<&str>) -> Option<String> {
    let said = said?;
    if said.matches('#').count() != 1 {
        return None;
    }
    Some(
        said.split('#')
            .map(|part| part.trim_matches(is_py_space))
            .collect::<Vec<_>>()
            .join("#"),
    )
}

/// `continuation_found(cv, parent=, participant=, activity=, references=, conversation=)`:
/// the requests a piece of work continues, each with how it was found, in the order found.
fn continuation_found(
    rec: &mut Rec<'_, '_>,
    parent: Option<&str>,
    participant: Option<&str>,
    activity: Option<&str>,
    references: &[String],
    conversation: Option<&str>,
) -> R<Vec<(String, String)>> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for reference in references {
        for (exp, how) in work_on_turn(rec, reference)? {
            seen.push((exp, format!("{how} {reference}, which this references")));
        }
        for to in replied_to(rec, reference)? {
            for (exp, how) in work_on_turn(rec, &to)? {
                seen.push((exp, format!("{how} {to}, which {reference} replies to")));
            }
        }
    }
    if let Some(parent) = parent.filter(|p| !p.is_empty()) {
        let trigger = rec.act(Some(parent))?.and_then(|a| a.turn).filter(|t| !t.is_empty());
        if let Some(trigger) = trigger {
            for to in replied_to(rec, &trigger)? {
                for (exp, how) in work_on_turn(rec, &to)? {
                    seen.push((
                        exp,
                        format!(
                            "{how} {to}, which {trigger} (the Turn that started {parent}) \
                             replies to"
                        ),
                    ));
                }
            }
        }
        // The whole label: `implement` of another Workflow is other work.
        if let (Some(participant), Some(mine)) =
            (participant.filter(|p| !p.is_empty()), label(activity))
        {
            for a in rec.children(parent)? {
                if !a.is(DELEGATED) {
                    continue;
                }
                let Some(Py::Str(about)) = a.about_first()?.cloned() else {
                    continue;
                };
                if a.detail_get("participant")?.and_then(Py::as_str) == Some(participant)
                    && label(a.detail_get("activity")?.and_then(Py::as_str)).as_ref() == Some(&mine)
                {
                    seen.push((
                        about,
                        format!(
                            "delegated earlier under {parent} to the same participant for {mine}"
                        ),
                    ));
                }
            }
        }
    }
    // Within one Conversation: work in another is never continued automatically.
    let here = match conversation {
        Some(conv) => Some(conv.to_string()),
        None => match parent.filter(|p| !p.is_empty()) {
            Some(parent) => conversation_of_request(rec, parent)?,
            None => None,
        },
    };
    let mut out: Vec<(String, String)> = Vec::new();
    for (exp, how) in seen {
        if exp.is_empty() || Some(exp.as_str()) == parent || out.iter().any(|(e, _)| *e == exp) {
            continue;
        }
        if let Some(here) = &here
            && conversation_of_request(rec, &exp)?.is_some_and(|c| c != *here)
        {
            continue;
        }
        out.push((exp, how));
    }
    Ok(out)
}

/// `dispatch.corrective_regards`: the earlier work a new request is recorded as regarding when it
/// is made. The requests a recorded `revises` names ([`requests_of_ref`]), and the work an explicitly referenced Turn names when
/// it belongs to another Conversation (what [`continuation_found`] leaves a reference): linked,
/// never continued. Never the parent; at most `MAX_REGARDING` (20).
pub(crate) fn corrective_regards(
    rec: &mut Rec<'_, '_>,
    requirements: Option<&Py>,
    references: &[String],
    parent: Option<&str>,
    conversation: Option<&str>,
) -> R<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    if let Some(rel @ Py::Dict(_)) = requirements.and_then(|r| match r {
        Py::Dict(_) => r.get("relation"),
        _ => None,
    }) && rel.get("value").and_then(Py::as_str) == Some("revises")
        && let Some(Py::List(refs)) = rel.get("ref")
    {
        // Read by `requests_of_ref`; a ref naming no request is kept only when `regarding` may
        // name it itself (`check_regarding`), so every link written is one Python accepts.
        for reference in refs.iter().filter_map(Py::as_str).filter(|r| !r.is_empty()) {
            let named = requests_of_ref(rec, reference)?;
            if !named.is_empty() {
                out.extend(named);
                continue;
            }
            let one = Py::List(vec![Py::str(reference)]);
            if let Ok(ids) = crate::regarding::check_regarding(rec, Some(&one))? {
                out.extend(ids);
            }
        }
    }
    let parent = parent.filter(|p| !p.is_empty());
    let here = match conversation.filter(|c| !c.is_empty()) {
        Some(conv) => Some(conv.to_owned()),
        None => match parent {
            Some(parent) => conversation_of_request(rec, parent)?,
            None => None,
        },
    };
    if let Some(here) = here {
        for reference in references {
            for (exp, _) in work_on_turn(rec, reference)? {
                if exp.is_empty() || Some(exp.as_str()) == parent {
                    continue;
                }
                if conversation_of_request(rec, &exp)?.is_some_and(|c| c != here) {
                    out.push(exp);
                }
            }
        }
    }
    let mut once: Vec<String> = Vec::new();
    for exp in out {
        if Some(exp.as_str()) != parent && !once.contains(&exp) {
            once.push(exp);
        }
    }
    once.truncate(20);
    Ok(once)
}

/// `requests_of_ref(cv, ref)`: the requests a `relation_ref` names.
fn requests_of_ref(rec: &mut Rec<'_, '_>, reference: &str) -> R<Vec<String>> {
    if let Some(act) = rec.act(Some(reference))? {
        if act.is(EXPECTATION) {
            return Ok(vec![reference.to_owned()]);
        }
        let cause = act.caused_by.clone().filter(|c| !c.is_empty());
        if act.is(STARTED) {
            return Ok(cause.into_iter().collect());
        }
        if act.is(RETURNED)
            && let Some(start) = cause
        {
            let request = rec
                .act(Some(&start))?
                .and_then(|start| start.caused_by)
                .filter(|c| !c.is_empty());
            return Ok(request.into_iter().collect());
        }
        return Ok(Vec::new());
    }
    let named = work_on_turn(rec, reference)?;
    for how in ["a result was returned on", "it answers"] {
        let got: Vec<String> = named
            .iter()
            .filter(|(_, found)| *found == how)
            .map(|(exp, _)| exp.clone())
            .collect();
        if !got.is_empty() {
            return Ok(got);
        }
    }
    // Every request recorded on the Turn, a decision among them.
    Ok(rec
        .on_turn(reference)?
        .into_iter()
        .filter(|a| a.is(EXPECTATION))
        .map(|a| a.id)
        .collect())
}

/// The owner's `result-verdict` acts naming any of `requests`, in write order.
fn verdicts_naming(rec: &mut Rec<'_, '_>, requests: &[String]) -> R<Vec<Act>> {
    let mut found: Vec<String> = Vec::new();
    for request in requests {
        rec.tx
            .query(VERDICTS_NAMING, &[Param::Text(request)], &mut |row| {
                if let Some(id) = text_col(row, 0)? {
                    found.push(id);
                }
                Ok(Flow::Continue)
            })?;
    }
    let mut mark: i64 = 0;
    rec.tx.query(REF_MARK, &[], &mut |row| {
        mark = row.value(0)?.integer().unwrap_or(0);
        Ok(Flow::Stop)
    })?;
    rec.tx
        .query(VERDICTS_AFTER, &[Param::Integer(mark)], &mut |row| {
            if let Some(id) = text_col(row, 0)? {
                found.push(id);
            }
            Ok(Flow::Continue)
        })?;
    let mut acts: Vec<Act> = Vec::new();
    for id in found {
        if acts.iter().any(|a| a.id == id) {
            continue;
        }
        if let Some(a) = rec.act(Some(&id))?.filter(|a| a.is(VERDICT)) {
            let mut names = false;
            for request in requests {
                names |= a.about_has(request)?;
            }
            if names {
                acts.push(a);
            }
        }
    }
    acts.sort_by_key(|a| a.seq);
    Ok(acts)
}

/// `owner_approval(cv, ref)`: the owner approval `ref` names, as the record holds it:
/// `{"ref", "by", "why"}`. An approval is the owner's act, never an agent's.
fn owner_approval(rec: &mut Rec<'_, '_>, reference: &str) -> R<Option<Py>> {
    let Some(owner) = crate::turns::owner(rec)?.filter(|o| !o.is_empty()) else {
        return Ok(None);
    };
    if reference.is_empty() {
        return Ok(None);
    }
    let approval = |by: &str, why: String| {
        Some(pyjson::dict([
            ("ref", Py::str(reference)),
            ("by", Py::str(by)),
            ("why", Py::str(why)),
        ]))
    };
    if let Some(act) = rec.act(Some(reference))? {
        let by_owner = act.actor.as_deref() == Some(owner.as_str());
        if act.is(ANSWERED) && by_owner {
            let asked = act.caused_by.as_deref().unwrap_or("None");
            return Ok(approval(
                "owner_decision",
                format!("the owner answered decision {asked}"),
            ));
        }
        if act.is(VERDICT) && by_owner {
            return Ok(
                if act.detail_get("verdict")?.and_then(Py::as_str) == Some("accepted") {
                    approval(
                        "owner_verdict",
                        "the owner's verdict accepts the result".into(),
                    )
                } else {
                    None
                },
            );
        }
        if act.is(EXPECTATION) && act.detail_get("expects")?.and_then(Py::as_str) == Some("decision")
        {
            let answered = rec
                .children(reference)?
                .into_iter().rfind(|a| a.is(ANSWERED) && a.actor.as_deref() == Some(owner.as_str()));
            return Ok(answered.and_then(|a| {
                approval(
                    "owner_decision",
                    format!("the owner answered it ({})", a.id),
                )
            }));
        }
        // A request, or a result: the owner's latest verdict on its request.
        let about = requests_of_ref(rec, reference)?;
        if about.is_empty() {
            return Ok(None);
        }
        let is_request = act.is(EXPECTATION);
        let mut latest: Option<Act> = None;
        for verdict in verdicts_naming(rec, &about)? {
            if verdict.actor.as_deref() != Some(owner.as_str()) {
                continue;
            }
            let of_this = match verdict.detail_get("result")? {
                None | Some(Py::None) => true,
                Some(Py::Str(result)) => result == reference,
                Some(_) => false,
            };
            if is_request || of_this {
                latest = Some(verdict);
            }
        }
        return Ok(match latest {
            Some(verdict)
                if verdict.detail_get("verdict")?.and_then(Py::as_str) == Some("accepted") =>
            {
                approval(
                    "owner_verdict",
                    format!("the owner's verdict {} accepts it", verdict.id),
                )
            }
            _ => None,
        });
    }
    let Some(entry) = rec.entry(reference)? else {
        return Ok(None);
    };
    if entry.attributed_to.as_deref() == Some(owner.as_str())
        && entry.family.as_deref() == Some("entry")
        && entry.def_name.as_deref() == Some("contribution")
    {
        return Ok(approval(
            "owner_turn",
            "a Turn the owner wrote, cited as the approval".into(),
        ));
    }
    Ok(None)
}

/// `execution_scope(cv, expectation)["routing"]`: the latest pick-up's, else its own.
fn recorded_routing(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<Py>> {
    let Some(own) = rec.act(Some(expectation))? else {
        return Ok(None);
    };
    let mut picked: Option<Act> = None;
    for a in rec.children(expectation)? {
        if a.is(ASSIGNED) && a.detail_get("picked_up_under")?.is_some_and(Py::truthy) {
            picked = Some(a);
        }
    }
    let of = |a: &Act| -> R<Option<Py>> {
        Ok(a.detail_get("routing")?.filter(|r| r.truthy()).cloned())
    };
    if let Some(picked) = &picked
        && let Some(routing) = of(picked)?
    {
        return Ok(Some(routing));
    }
    of(&own)
}

/// `inherited_requirements(cv, requests)`: what the work these requests carried demanded, the
/// most demanding field by field, or `None` where none said anything.
fn inherited_requirements(rec: &mut Rec<'_, '_>, requests: &[String]) -> R<Option<Inherited>> {
    let (mut demands, mut sources) = (Vec::new(), Vec::new());
    let mut asked: Vec<&String> = Vec::new();
    for exp in requests {
        if asked.contains(&exp) {
            continue;
        }
        asked.push(exp);
        let stored = recorded_routing(rec, exp)?;
        if stored.as_ref().is_some_and(|s| !s.is_dict()) {
            return fwd("a routing record that isn't an object");
        }
        let req = requirements::from_routing(stored.as_ref());
        let mut got = Vec::new();
        if let Some(req) = req.as_ref().filter(|r| r.truthy()) {
            got.push(requirements::demand(Some(req)));
        }
        let floor = stored
            .as_ref()
            .and_then(|s| s.get("advisory_tier"))
            .and_then(Py::as_str)
            .and_then(requirements::tier_need);
        if let Some(floor) = floor {
            got.push((Some(floor.0.to_owned()), Some(floor.1.to_owned())));
        }
        let top = requirements::strongest(&got);
        if top.0.is_some() || top.1.is_some() {
            demands.push(top);
            sources.push(exp.clone());
        }
    }
    if demands.is_empty() {
        return Ok(None);
    }
    let (solution, reasoning) = requirements::strongest(&demands);
    Ok(Some(Inherited {
        solution,
        reasoning,
        from: sources,
    }))
}

/// What `work_requirements` is asked besides the stated fields.
#[derive(Clone, Copy, Debug, Default)]
pub struct Work<'a> {
    pub difficulty: Option<&'a str>,
    pub requires: &'a [String],
    pub parent: Option<&'a str>,
    pub participant: Option<&'a str>,
    pub activity: Option<&'a str>,
    pub references: &'a [String],
    pub continues: &'a [String],
    pub conversation: Option<&'a str>,
}

/// What a piece of work requires: the requirements (or `None` when nothing at all was said or
/// inherited), the warnings for whoever stated them, and the requests it continues or revises.
#[derive(Clone, Debug, PartialEq)]
pub struct Required {
    pub requirements: Option<Py>,
    pub warnings: Vec<String>,
    pub prior: Vec<String>,
}

fn once(items: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// `work_requirements(cv, ...)`: `Err` holds `requirements.Invalid`'s words.
pub(crate) fn work_requirements(
    rec: &mut Rec<'_, '_>,
    asked: &Asked<'_>,
    work: &Work<'_>,
) -> R<Result<Required, String>> {
    let said: Said = match requirements::check(asked) {
        Ok(said) => said,
        Err(requirements::Stop::Invalid(why)) => return Ok(Err(why)),
        Err(requirements::Stop::Unread(why)) => return fwd(why),
    };
    let mut unknown = Vec::new();
    for r in &said.relation_ref {
        if rec.act(Some(r))?.is_none() && rec.entry(r)?.is_none() {
            unknown.push(repr(r)?);
        }
    }
    if !unknown.is_empty() {
        return Ok(Err(format!(
            "relation_ref [{}] names nothing this record holds; give the id of the request, \
             returned result or approved artifact/decision it relates to",
            unknown.join(", ")
        )));
    }
    let mut found_map: Vec<(String, String)> = Vec::new();
    for c in work.continues {
        if !c.is_empty() && !found_map.iter().any(|(e, _)| e == c) {
            found_map.push((c.clone(), "the request this reply continues".into()));
        }
    }
    for (e, how) in continuation_found(
        rec,
        work.parent,
        work.participant,
        work.activity,
        work.references,
        work.conversation,
    )? {
        if e.is_empty() {
            continue;
        }
        match found_map.iter_mut().find(|(held, _)| *held == e) {
            Some(held) => held.1 = how,
            None => found_map.push((e, how)),
        }
    }
    if let Some(parent) = work.parent {
        found_map.retain(|(e, _)| e != parent);
    }
    let found = found_map;
    let detected: Vec<String> = found.iter().map(|(e, _)| e.clone()).collect();
    let words: Vec<String> = found.iter().map(|(e, how)| format!("{e}: {how}")).collect();
    let shown = || Continuation {
        value: Some("continues".into()),
        refs: detected.clone(),
        found: words.clone(),
    };
    let mut named = Vec::new();
    let relation = said.relation.as_deref();
    let inheriting = relation.is_some_and(|r| requirements::INHERITING.contains(&r));
    if inheriting || relation == Some("implements") {
        for r in &said.relation_ref {
            named.extend(requests_of_ref(rec, r)?);
        }
    }
    let (mut approval, mut detected_said, mut continuation) = (None, None, None);
    let prior: Vec<String> = match relation {
        Some(_) if inheriting => once(if said.relation_ref.is_empty() {
            detected.clone()
        } else {
            named
        }),
        Some("implements") => {
            for r in &said.relation_ref {
                approval = owner_approval(rec, r)?;
                if approval.is_some() {
                    break;
                }
            }
            if approval.is_some() {
                if !detected.is_empty() {
                    detected_said = Some(shown());
                }
                Vec::new()
            } else {
                // Not approved by the owner, so not a legitimate lowering.
                named.extend(detected.clone());
                once(named)
            }
        }
        Some(_) => {
            if !detected.is_empty() {
                detected_said = Some(shown());
            }
            Vec::new()
        }
        None => {
            if !detected.is_empty() {
                continuation = Some(shown());
            }
            detected.clone()
        }
    };
    let inherited = if prior.is_empty() {
        None
    } else {
        inherited_requirements(rec, &prior)?
    };
    let lineage = Lineage {
        difficulty: work.difficulty.map(str::to_owned),
        requires: work.requires.to_vec(),
        continuation,
        inherited,
        approval,
        detected: detected_said,
    };
    let (mut req, mut warnings) = match requirements::derive(&said, &lineage) {
        Ok(got) => got,
        Err(requirements::Stop::Invalid(why)) => return Ok(Err(why)),
        Err(requirements::Stop::Unread(why)) => return fwd(why),
    };
    let field = |req: &Py, name: &str, key: &str| -> Option<Py> {
        req.get(name).and_then(|f| f.get(key)).cloned()
    };
    let rel_value = field(&req, "relation", "value");
    if rel_value
        .as_ref()
        .and_then(Py::as_str)
        .is_some_and(|v| requirements::INHERITING.contains(&v))
        && !field(&req, "relation", "ref").is_some_and(|r| r.truthy())
        && let Some(mut rel) = req.get("relation").cloned()
    {
        rel.set("ref", strs(&prior));
        req.set("relation", rel);
    }
    if let Some(relation) = relation.filter(|_| inheriting && prior.is_empty()) {
        warnings.push(format!(
            "relation {} was stated, and nothing in the record says what this {relation}, so \
             nothing is inherited. Give relation_ref: the request or returned result it {relation}",
            repr(relation)?
        ));
    }
    let said_any = ["solution", "reasoning", "relation", "exploratory", "scope"]
        .iter()
        .any(|name| field(&req, name, "source").as_ref().and_then(Py::as_str) != Some("default"));
    Ok(Ok(Required {
        requirements: said_any.then_some(req),
        warnings,
        prior,
    }))
}

/// `activity_signals(cv, label)`: what one Workflow activity says about the work it is for, at
/// the current version of the Workflow: (its default tier, whether it is authority sensitive).
fn activity_signals(rec: &mut Rec<'_, '_>, activity: Option<&str>) -> R<(Option<String>, bool)> {
    let Some(said) = activity.filter(|a| a.matches('#').count() == 1) else {
        return Ok((None, false));
    };
    let (reference, key) = said.split_once('#').expect("one #");
    let (reference, key) = (
        reference.trim_matches(is_py_space),
        key.trim_matches(is_py_space),
    );
    if reference.is_empty() || rec.entry(reference)?.is_none() {
        return Ok((None, false));
    }
    let now = crate::change_workflow::current_entry(rec, reference)?;
    let Some(entry) = rec.entry(&now)? else {
        return Ok((None, false));
    };
    let Some(kind) = entry.def_name.clone() else {
        return Ok((None, false));
    };
    for field in crate::agent_post::fields_with_input(rec, &kind, "activities")? {
        let Some(Py::List(rows)) = entry.body.get(&field) else {
            continue;
        };
        for row in rows {
            if !row.is_dict() || !row.get("key").is_some_and(Py::truthy) {
                continue;
            }
            if row.get("key").and_then(Py::as_str) != Some(key) {
                continue;
            }
            let tier = row
                .get("default_tier")
                .and_then(Py::as_str)
                .filter(|t| TIERS.contains(t))
                .map(str::to_owned);
            let sensitive = row.get("authority_sensitive") == Some(&Py::Bool(true));
            return Ok((tier, sensitive));
        }
    }
    Ok((None, false))
}

/// `review_signal_of(cv, persona, repository)[0]`: review is what the run wears or declares.
pub(crate) fn is_review(
    rec: &mut Rec<'_, '_>,
    persona: Option<&str>,
    repository: Option<&Py>,
) -> R<bool> {
    let declared = repository
        .filter(|r| r.is_dict())
        .and_then(|r| r.get("review_of"))
        .and_then(Py::as_str)
        .is_some_and(|r| !r.is_empty());
    if declared {
        return Ok(true);
    }
    let Some(persona) = persona.filter(|p| !p.is_empty()) else {
        return Ok(false);
    };
    let name = match rec.entry(persona)? {
        Some(entry) => match entry.body.get("name") {
            Some(Py::Str(name)) => name.clone(),
            None | Some(Py::None) => String::new(),
            Some(other) if !other.truthy() => String::new(),
            Some(_) => return fwd("a Persona whose name isn't text"),
        },
        None => String::new(),
    };
    Ok(name.to_lowercase().contains("review"))
}

/// What `routing_inputs` is asked.
#[derive(Clone, Copy, Debug, Default)]
pub struct Routing<'a> {
    pub difficulty: Option<&'a str>,
    pub authority_sensitive: bool,
    pub advisory_tier: Option<&'a str>,
    pub advisory_by: Option<&'a str>,
    pub activity: Option<&'a str>,
    pub persona: Option<&'a str>,
    pub repository: Option<&'a Py>,
    pub requirements: Option<&'a Py>,
    /// What the request recorded of its Workflow step's tier (`workflow_default_tier`); read
    /// before the activity's current signals (`routing_now`).
    pub workflow_tier: Option<&'a str>,
    /// The tier inherited from the work this continues, and the requests it was read from, as
    /// the request recorded them (`routing_now`).
    pub inherited_tier: Option<&'a str>,
    pub inherited_from: Option<&'a Py>,
}

/// `routing_inputs(cv, ...)`: the tier this work needs and everything that decided it, in the
/// shape a request records; `None` when nothing says anything.
pub(crate) fn routing_inputs(rec: &mut Rec<'_, '_>, asked: &Routing<'_>) -> R<Option<Py>> {
    let (signalled, activity_sensitive) = activity_signals(rec, asked.activity)?;
    // `workflow_tier or signals.get("default_tier")`.
    let workflow = asked
        .workflow_tier
        .filter(|tier| !tier.is_empty())
        .map(str::to_owned)
        .or(signalled);
    let authority = asked.authority_sensitive || activity_sensitive;
    let reviewed = asked
        .repository
        .filter(|r| r.is_dict())
        .and_then(|r| r.get("review_of"))
        .filter(|r| r.truthy())
        .cloned();
    let review = reviewed.is_some() || is_review(rec, asked.persona, asked.repository)?;
    let named = asked.difficulty.filter(|d| difficulty_tier(Some(d)).is_some());
    let advisory = asked.advisory_tier.filter(|t| !t.is_empty());
    let requirements = asked.requirements.filter(|r| r.is_dict());
    let (mut inherited_tier, mut inherited_from): (Option<String>, Vec<Py>) = (
        asked
            .inherited_tier
            .filter(|tier| !tier.is_empty())
            .map(str::to_owned),
        match asked.inherited_from {
            Some(Py::List(from)) => from.clone(),
            _ => Vec::new(),
        },
    );
    let (tier, sources): (Option<String>, Vec<String>) = match requirements {
        Some(req) => {
            let mut forced = Vec::new();
            if review {
                forced.push("review");
            }
            if authority {
                forced.push("authority_sensitive");
            }
            let need = requirements::need(
                Some(req),
                &forced,
                &[
                    ("workflow_default", workflow.as_deref()),
                    ("advisory", advisory),
                ],
            );
            // The old field for what was inherited, for readers that know only it.
            let took = |name: &str| req.get(name).filter(|f| f.truthy());
            if inherited_tier.is_none()
                && [took("solution"), took("reasoning")]
                    .iter()
                    .flatten()
                    .any(|f| f.get("source").and_then(Py::as_str) == Some("inherited"))
            {
                let fields = pyjson::dict([
                    ("solution", req.get("solution").cloned().unwrap_or(Py::None)),
                    ("reasoning", req.get("reasoning").cloned().unwrap_or(Py::None)),
                ]);
                inherited_tier =
                    Some(requirements::tier_of(&requirements::need(Some(&fields), &[], &[])).into());
                for field in [took("solution"), took("reasoning")].iter().flatten() {
                    if let Some(Py::List(from)) = field.get("from") {
                        for id in from {
                            if !inherited_from.contains(id) {
                                inherited_from.push(id.clone());
                            }
                        }
                    }
                }
            }
            if need.soft && !need.open {
                (None, Vec::new())
            } else {
                (
                    Some(requirements::tier_of(&need).to_owned()),
                    requirements::tier_sources(&need),
                )
            }
        }
        None => {
            // `routing.required_tier`: review and authority force frontier; below that the
            // stronger of the Workflow's default and an advisory tier; a difficulty only when
            // neither says anything.
            let mut forced = Vec::new();
            if review {
                forced.push("review".to_owned());
            }
            if authority {
                forced.push("authority_sensitive".to_owned());
            }
            let said: Vec<(&str, &str)> = [
                ("workflow_default", workflow.as_deref()),
                ("advisory", advisory),
            ]
            .into_iter()
            .filter_map(|(source, tier)| Some((source, tier.filter(|t| TIERS.contains(t))?)))
            .collect();
            if !forced.is_empty() {
                (Some("frontier".to_owned()), forced)
            } else if !said.is_empty() {
                // `max(.., key=tier_rank)`: the first of the greatest.
                let best = said.iter().fold(said[0].1, |best, (_, tier)| {
                    if tier_rank(tier) > tier_rank(best) {
                        tier
                    } else {
                        best
                    }
                });
                (
                    Some(best.to_owned()),
                    said.iter()
                        .filter(|(_, tier)| *tier == best)
                        .map(|(source, _)| (*source).to_owned())
                        .collect(),
                )
            } else if let Some(tier) = difficulty_tier(asked.difficulty) {
                (Some(tier.to_owned()), vec!["difficulty".to_owned()])
            } else if let Some(tier) = inherited_tier
                .as_deref()
                .filter(|tier| TIERS.contains(tier))
            {
                // The tier inherited from the work this continues, only when nothing at all said.
                (Some(tier.to_owned()), vec!["inherited".to_owned()])
            } else {
                (None, Vec::new())
            }
        }
    };
    if tier.is_none() && named.is_none() && requirements.is_none() {
        return Ok(None);
    }
    let mut out = pyjson::dict([
        ("required_tier", Py::opt_str(tier.as_deref())),
        ("target_effort", Py::opt_str(target_effort(tier.as_deref()))),
        ("tier_sources", strs(&sources)),
    ]);
    if let Some(named) = named {
        out.set("difficulty", Py::str(named));
    }
    if authority {
        out.set("authority_sensitive", Py::Bool(true));
    }
    if review {
        out.set("review", Py::Bool(true));
    }
    if let Some(reviewed) = reviewed {
        out.set("review_of", reviewed);
    }
    if let Some(workflow) = &workflow {
        out.set("workflow_default_tier", Py::str(workflow));
    }
    if let Some(advisory) = advisory {
        out.set("advisory_tier", Py::str(advisory));
        if let Some(by) = asked.advisory_by.filter(|b| !b.is_empty()) {
            out.set("advisory_by", Py::str(by));
        }
    }
    if let Some(inherited) = inherited_tier.filter(|t| TIERS.contains(&t.as_str())) {
        out.set("inherited_tier", Py::str(inherited));
        out.set("inherited_from", Py::List(inherited_from));
    }
    if let Some(req) = requirements {
        out.set("requirements", req.clone());
    }
    Ok(Some(out))
}

/// Both readings of one piece of work, in one writer transaction, as a delegation asks them:
/// what it requires, then the routing that records. For a caller outside a job, and the oracle.
#[derive(Clone, Debug)]
pub struct Ask {
    pub args: Py,
    pub parent: Option<String>,
    pub participant: Option<String>,
    pub actor: Option<String>,
    pub persona: Option<String>,
    pub repository: Option<Py>,
    pub references: Vec<String>,
}

/// `Ok(Ok(..))`: `{"requirements", "warnings", "prior", "routing"}`; `Ok(Err(..))`: Python's
/// `Invalid` words; `Err`: a shape this port does not read.
pub fn read(
    tx: &mut mentis_record::write::Txn<'_>,
    ask: &Ask,
) -> Result<Result<Py, String>, &'static str> {
    let root = std::path::Path::new("");
    let mut rec = Rec::new(tx, root);
    let answered = (|| -> R<Result<Py, String>> {
        let arg = |name: &str| ask.args.get(name);
        let text = |name: &str| -> Option<String> {
            match arg(name) {
                Some(Py::Str(said)) => {
                    let said = said.trim_matches(is_py_space);
                    (!said.is_empty()).then(|| said.to_owned())
                }
                _ => None,
            }
        };
        let difficulty = text("difficulty");
        let advisory = text("advisory_tier");
        let activity = text("activity");
        let requires: Vec<String> = match arg("requires") {
            Some(Py::List(items)) => items
                .iter()
                .filter_map(|i| i.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        };
        let asked = Asked {
            solution: arg("solution"),
            reasoning: arg("reasoning"),
            relation: arg("relation"),
            relation_ref: arg("relation_ref"),
            exploratory: arg("exploratory"),
            done_when: arg("done_when"),
            scope: arg("scope"),
        };
        let work = Work {
            difficulty: difficulty.as_deref(),
            requires: &requires,
            parent: ask.parent.as_deref(),
            participant: ask.participant.as_deref(),
            activity: activity.as_deref(),
            references: &ask.references,
            ..Work::default()
        };
        let required = match work_requirements(&mut rec, &asked, &work)? {
            Ok(required) => required,
            Err(why) => return Ok(Err(why)),
        };
        let routing = routing_inputs(
            &mut rec,
            &Routing {
                difficulty: difficulty.as_deref(),
                authority_sensitive: arg("authority_sensitive").is_some_and(Py::truthy),
                advisory_tier: advisory.as_deref(),
                advisory_by: ask.actor.as_deref(),
                activity: activity.as_deref(),
                persona: ask.persona.as_deref(),
                repository: ask.repository.as_ref(),
                requirements: required.requirements.as_ref(),
                ..Routing::default()
            },
        )?;
        let regards = corrective_regards(
            &mut rec,
            required.requirements.as_ref(),
            &ask.references,
            ask.parent.as_deref(),
            None,
        )?;
        Ok(Ok(pyjson::dict([
            (
                "requirements",
                required.requirements.clone().unwrap_or(Py::None),
            ),
            ("warnings", strs(&required.warnings)),
            ("prior", strs(&required.prior)),
            ("routing", routing.unwrap_or(Py::None)),
            ("regards", strs(&regards)),
        ])))
    })();
    match answered {
        Ok(answer) => Ok(answer),
        Err(crate::artifacts::Stop::Forward(why)) => Err(why),
        Err(crate::artifacts::Stop::Write(_)) => Err("the record could not be read"),
    }
}
