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
use crate::mars::{admission, model};
use crate::session_work::{assigned_carrier, governed_named};
use crate::thread_placement::{conversation_of, requests_of_post};
use crate::turns::{EXPECTATION, authority_in_force, authority_of, links_from};

const REPLIES_TO: &str = "replies-to";
const ASSIGNED: &str = "expectation-assigned";
const MET: &str = "expectation-met";
const STARTED: &str = "execution-started";
const RETURNED: &str = "result-returned";
const AWAITED: &str = "work-awaited";
const SOLUTIONS: [&str; 2] = ["specified", "open"];
const LEVELS: [&str; 3] = ["light", "substantial", "deep"];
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

/// What the author's spec says about what the work may do.
#[derive(Clone, Copy)]
pub(crate) struct Said<'a> {
    pub(crate) coordinate: bool,
    pub(crate) authority: Option<&'a [String]>,
    /// A consent or a follow-up permission is stated.
    pub(crate) permissions: bool,
}

/// A refusal of an `authority` list, naming what may be organised.
fn authority_refusal(words: String) -> Py {
    dict([
        ("error", Py::str(words)),
        (
            "organising",
            Py::List(ORGANISING.iter().map(|op| Py::str(*op)).collect()),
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
struct Candidate {
    expectation: String,
    turn: Option<String>,
    number: Option<i64>,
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
fn turn_number(rec: &mut Rec<'_, '_>, turn: &str) -> R<Option<i64>> {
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

/// `Conversations.continuation_candidates`.
fn candidates(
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
            ))));
        }
        let unknown: Vec<&String> = named
            .iter()
            .filter(|op| !ORGANISING.contains(&op.as_str()))
            .collect();
        if !unknown.is_empty() {
            return Ok(Err(authority_refusal(format!(
                "authority names operations that are not organising operations: {}",
                listed(&unknown)?
            ))));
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

/// Whether the request, or one handed on under it, has a run the record holds open: a start
/// nothing under it has ended.
pub(crate) fn has_open_run(rec: &mut Rec<'_, '_>, request: &str) -> R<bool> {
    let mut seen = vec![request.to_owned()];
    let mut frontier = vec![request.to_owned()];
    while let Some(id) = frontier.pop() {
        for a in rec.children(&id)? {
            if a.is(STARTED) {
                let ended = rec.children(&a.id)?.iter().any(|end| {
                    matches!(
                        end.act.as_str(),
                        "result-returned" | "delivery-failed" | "result-recovered"
                    )
                });
                if !ended {
                    return Ok(true);
                }
            } else if a.is(EXPECTATION) && !seen.contains(&a.id) {
                seen.push(a.id.clone());
                frontier.push(a.id);
            }
        }
    }
    Ok(false)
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

/// `_is_work_request`: a recorded request for work, not a decision asked of somebody.
fn is_work_request(a: &Act) -> R<bool> {
    Ok(a.is(EXPECTATION)
        && a.detail_get("expects")?.and_then(Py::as_str) != Some("decision"))
}

/// `_work_on_turn`: the work a Turn names, as (request, how).
fn work_on_turn(rec: &mut Rec<'_, '_>, turn: &str) -> R<Vec<(String, &'static str)>> {
    let acts = rec.on_turn(turn)?;
    let mut out = Vec::new();
    for a in &acts {
        if a.is(RETURNED)
            && let Some(started) = rec.act(a.caused_by.as_deref())?
            && started.is(STARTED)
            && let Some(exp) = started.caused_by.filter(|c| !c.is_empty())
        {
            out.push((exp, "a result was returned on"));
        }
    }
    for a in &acts {
        if a.is("turn-said")
            && let Some(request) = rec.act(a.caused_by.as_deref())?
            && is_work_request(&request)?
        {
            out.push((request.id, "it answers"));
        }
    }
    for a in &acts {
        if is_work_request(a)? {
            out.push((a.id.clone(), "it was requested on"));
        }
    }
    Ok(out)
}

/// What the record says a piece of work continues, as (request, how it was found), in the order
/// found: the requests `continues` names, then what the Turn it replies to names, itself and one
/// reply further (`continuation_found`), within one Conversation.
fn found_work(
    rec: &mut Rec<'_, '_>,
    continues: &[String],
    reference: &str,
    conversation: &str,
) -> R<Vec<(String, String)>> {
    let mut seen: Vec<(String, String)> = work_on_turn(rec, reference)?
        .into_iter()
        .map(|(exp, how)| (exp, format!("{how} {reference}, which this references")))
        .collect();
    for (_, to) in links_from(rec, reference, REPLIES_TO)? {
        if to.is_empty() {
            continue;
        }
        seen.extend(work_on_turn(rec, &to)?.into_iter().map(|(exp, how)| {
            (exp, format!("{how} {to}, which {reference} replies to"))
        }));
    }
    let mut referenced: Vec<(String, String)> = Vec::new();
    for (exp, how) in seen {
        if exp.is_empty() || referenced.iter().any(|(held, _)| *held == exp) {
            continue;
        }
        let there = match rec.act(Some(&exp))? {
            Some(a) => match a.conversation.filter(|c| !c.is_empty()) {
                Some(there) => Some(there),
                None => match a.turn.as_deref().filter(|t| !t.is_empty()) {
                    Some(turn) => conversation_of(rec, turn)?,
                    None => None,
                },
            },
            None => None,
        };
        if there.is_some_and(|there| there != conversation) {
            continue;
        }
        referenced.push((exp, how));
    }
    // `dict(continues + referenced)`: a request in both keeps its place and the later words.
    let mut found: Vec<(String, String)> = continues
        .iter()
        .map(|c| (c.clone(), "the request this reply continues".to_owned()))
        .fold(Vec::new(), |mut held, pair| {
            if !held.iter().any(|(id, _): &(String, String)| *id == pair.0) {
                held.push(pair);
            }
            held
        });
    for (exp, how) in referenced {
        match found.iter_mut().find(|(held, _)| *held == exp) {
            Some(held) => held.1 = how,
            None => found.push((exp, how)),
        }
    }
    Ok(found)
}

/// `execution_scope(cv, expectation)["routing"]`: the latest pick-up's, else the request's own.
fn scope_routing(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<Py>> {
    let Some(own) = rec.act(Some(expectation))? else {
        return Ok(None);
    };
    let mut latest = None;
    for a in rec.children(expectation)? {
        if a.is(ASSIGNED) && a.detail_get("picked_up_under")?.is_some_and(Py::truthy) {
            latest = Some(a);
        }
    }
    let picked = match &latest {
        Some(a) => a.detail_get("routing")?.filter(|r| r.truthy()).cloned(),
        None => None,
    };
    let routing = match picked {
        Some(routing) => Some(routing),
        None => own.detail_get("routing")?.filter(|r| r.truthy()).cloned(),
    };
    match routing {
        Some(routing @ Py::Dict(_)) => Ok(Some(routing)),
        Some(_) => fwd("a request's routing that isn't an object"),
        None => Ok(None),
    }
}

fn rank(order: &[&str], value: &str) -> Option<usize> {
    order.iter().position(|held| *held == value)
}

/// `TIER_NEED`, as (solution, reasoning).
fn tier_need(tier: &str) -> Option<(&'static str, &'static str)> {
    match tier {
        "economy" => Some(("specified", "light")),
        "coding" => Some(("specified", "substantial")),
        "frontier" => Some(("open", "deep")),
        _ => None,
    }
}

/// `COMPAT`: what a legacy difficulty word means.
fn compat(difficulty: &str) -> Option<(Option<&'static str>, &'static str)> {
    match difficulty {
        "mechanical" => Some((Some("specified"), "light")),
        "bounded" => Some((None, "substantial")),
        "routine" => Some((Some("specified"), "substantial")),
        "complex" | "architecture" | "debugging" => Some((Some("open"), "deep")),
        _ => None,
    }
}

/// The most demanding solution and reasoning said, field by field.
#[derive(Clone, Copy, Default)]
struct Demand {
    solution: Option<usize>,
    reasoning: Option<usize>,
}

impl Demand {
    fn raise(&mut self, solution: Option<usize>, reasoning: Option<usize>) {
        self.solution = self.solution.max(solution);
        self.reasoning = self.reasoning.max(reasoning);
    }
}

fn word<'a>(value: Option<&'a Py>) -> R<Option<&'a str>> {
    match value {
        Some(Py::Str(s)) => Ok(Some(s)),
        Some(Py::List(_) | Py::Dict(_)) => fwd("a routing word Python can't look up"),
        _ => Ok(None),
    }
}

/// What one request's routing demanded (`demand(requirements or from_routing(...))`, and an
/// advisory tier as its floor).
fn demanded(routing: Option<&Py>) -> R<Demand> {
    let mut out = Demand::default();
    let Some(routing) = routing else {
        return Ok(out);
    };
    match routing.get("requirements") {
        Some(requirements @ Py::Dict(_)) => {
            let said = |name: &str| -> R<Option<&str>> {
                match requirements.get(name) {
                    Some(field @ Py::Dict(_)) => word(field.get("value")),
                    Some(field) if field.truthy() => fwd("a requirement that isn't an object"),
                    _ => Ok(None),
                }
            };
            out.raise(
                said("solution")?.and_then(|s| rank(&SOLUTIONS, s)),
                said("reasoning")?.and_then(|r| rank(&LEVELS, r)),
            );
        }
        _ => {
            let legacy = word(routing.get("difficulty"))?.and_then(compat);
            let inherited = word(routing.get("inherited_tier"))?
                .and_then(tier_need)
                .map(|(s, r)| (Some(s), r));
            if let Some((solution, reasoning)) = legacy.or(inherited) {
                out.raise(
                    solution.and_then(|s| rank(&SOLUTIONS, s)),
                    rank(&LEVELS, reasoning),
                );
            }
        }
    }
    if let Some((solution, reasoning)) = word(routing.get("advisory_tier"))?.and_then(tier_need) {
        out.raise(rank(&SOLUTIONS, solution), rank(&LEVELS, reasoning));
    }
    Ok(out)
}

/// What the work a reply asks for requires, and the warnings said to its author.
pub(crate) struct Requirements {
    /// `requirements.derive`, or `None` when nothing was inherited or related.
    pub(crate) req: Option<Py>,
    pub(crate) warnings: Vec<String>,
}

/// `posting.spec_requirements` for a spec that states none of its own: what the record says the
/// reply continues, and what that work demanded.
pub(crate) fn requirements(
    rec: &mut Rec<'_, '_>,
    continues: &[String],
    replying_to: &str,
    conversation: &str,
) -> R<Requirements> {
    let found = found_work(rec, continues, replying_to, conversation)?;
    if found.is_empty() {
        return Ok(Requirements {
            req: None,
            warnings: Vec::new(),
        });
    }
    let detected: Vec<String> = found.iter().map(|(exp, _)| exp.clone()).collect();
    let words: Vec<String> = found
        .iter()
        .map(|(exp, how)| format!("{exp}: {how}"))
        .collect();
    let mut top = Demand::default();
    let mut from: Vec<String> = Vec::new();
    for exp in &detected {
        let demand = demanded(scope_routing(rec, exp)?.as_ref())?;
        if demand.solution.is_some() || demand.reasoning.is_some() {
            top.raise(demand.solution, demand.reasoning);
            from.push(exp.clone());
        }
    }
    let inherited = |value: Option<&str>| match value {
        Some(value) => dict([
            ("value", Py::str(value)),
            ("source", Py::str("inherited")),
            ("from", strings(&from)),
        ]),
        None => dict([
            ("value", Py::str("unstated")),
            ("source", Py::str("default")),
            ("from", Py::List(Vec::new())),
        ]),
    };
    let solution = top.solution.map(|i| SOLUTIONS[i]);
    let reasoning = top.reasoning.map(|i| LEVELS[i]);
    let req = dict([
        ("solution", inherited(solution)),
        ("reasoning", inherited(reasoning)),
        (
            "relation",
            dict([
                ("value", Py::str("continues")),
                ("ref", strings(&detected)),
                ("source", Py::str("inherited")),
                ("found", strings(&words)),
            ]),
        ),
        (
            "exploratory",
            dict([
                ("value", Py::Bool(false)),
                ("done_when", Py::None),
                ("source", Py::str("default")),
            ]),
        ),
        (
            "scope",
            dict([("value", Py::str("unstated")), ("source", Py::str("default"))]),
        ),
        ("requires", Py::List(Vec::new())),
    ]);
    let kept: Vec<String> = [("solution", solution), ("reasoning", reasoning)]
        .into_iter()
        .filter_map(|(name, value)| value.map(|v| format!("{name} '{v}'")))
        .collect();
    let warnings = if kept.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "the record shows this continues {} ({}); it keeps {} from that work. State relation \
             `new` if it does not continue it",
            detected.join(", "),
            words.join("; "),
            kept.join(" and ")
        )]
    };
    Ok(Requirements {
        req: Some(req),
        warnings,
    })
}

/// `requirements.tier_of`.
fn tier_of(need: &model::Need) -> &'static str {
    if need.open || need.level == "deep" {
        "frontier"
    } else if need.level == "light" {
        "economy"
    } else {
        "coding"
    }
}

/// `requirements.tier_sources`.
fn tier_sources(need: &model::Need) -> Py {
    let mut out: Vec<String> = Vec::new();
    for source in &need.sources {
        let word = match source.split_once(':') {
            Some((_, "compat")) => "difficulty",
            Some((_, kept @ ("inherited" | "stated" | "default"))) => kept,
            _ => source,
        };
        if !out.iter().any(|held| held == word) {
            out.push(word.to_owned());
        }
    }
    strings(&out)
}

/// `routing_inputs` for work whose only structured inputs are review and its requirements.
pub(crate) fn routing(review: bool, requirements: Py) -> R<Py> {
    let mut asked = dict([("requirements", requirements.clone())]);
    if review {
        asked.set("review", Py::Bool(true));
    }
    let need = admission::model_need(Some(&asked))?;
    let decided = !need.soft || need.open;
    let tier = decided.then(|| tier_of(&need));
    let mut out = dict([
        ("required_tier", Py::opt_str(tier)),
        (
            "target_effort",
            Py::opt_str(tier.map(|tier| match tier {
                "economy" => "low",
                "coding" => "medium",
                _ => "high",
            })),
        ),
        (
            "tier_sources",
            if decided {
                tier_sources(&need)
            } else {
                Py::List(Vec::new())
            },
        ),
    ]);
    if review {
        out.set("review", Py::Bool(true));
    }
    let took: Vec<&Py> = ["solution", "reasoning"]
        .iter()
        .filter_map(|name| requirements.get(name))
        .collect();
    if took
        .iter()
        .any(|t| t.get("source").and_then(Py::as_str) == Some("inherited"))
    {
        let only = dict(["solution", "reasoning"].map(|name| {
            (
                name,
                requirements.get(name).cloned().unwrap_or(Py::None),
            )
        }));
        let inherited = admission::model_need(Some(&dict([("requirements", only)])))?;
        let mut from: Vec<Py> = Vec::new();
        for field in took {
            if let Some(Py::List(ids)) = field.get("from") {
                for id in ids {
                    if !from.contains(id) {
                        from.push(id.clone());
                    }
                }
            }
        }
        out.set("inherited_tier", Py::str(tier_of(&inherited)));
        out.set("inherited_from", Py::List(from));
    }
    out.set("requirements", requirements);
    Ok(out)
}

/// `posting.carried_workflows`: the Workflows the continued request names as governing it.
pub(crate) fn carried_workflows(rec: &mut Rec<'_, '_>, continued: &str) -> R<Vec<String>> {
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
