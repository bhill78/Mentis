//! `operational.learning`, native: the five questions a request's ending is read against
//! (`signals`), and at a dispatched run's end (`after_run`, hook A) the one evaluation they may
//! open -- its brief as a post, its request, the act that says it was opened and one key per
//! signal, in one transaction -- which the caller then dispatches natively.
//!
//! **What is read natively, and what still forwards.** All five questions are read and, where
//! they fire, opened here: scope (both limbs), repeated corrections, repeated failures, contested
//! basis (the governance delivered for the request, else the brief's governance from the native
//! composer) and adoption effectiveness where the ending is met (`applied`). One reading is still
//! Python's: a claim short of met whose words share a content word with adopted material
//! (`knowledge.considered`'s ranking over all propositional material; where no adopted material
//! shares a word, nothing can fire and the reading is native). That, a brief the native composer
//! refuses, and record shapes Python reads its own way forward: nothing is written (the job rolls
//! back) and the caller asks Python (`/private/learning`).
//!
//! `record_outcome` (hook B, `outcomes.rs`) reads the same questions and forwards where any
//! fires: its evaluation's dispatches go back in the door's answer, which is Python's.
//!
//! Reads that grow with history, each as Python's does: a Participant's delivery records
//! (`idx_delivery_participant`, narrowed in SQL to those naming the request), and, only for a
//! claim short of met, the links of the establishing Relations (adoptions, not history at large).

use mentis_ops::evidence::failure_class;
use mentis_ops::expectation_states::{ExpectationStates, ExpectationStatesArgs};
use mentis_ops::{ReadOp, ReadRequest};
use mentis_record::pyjson::{self, Py};
use mentis_record::write::opkeys;
use mentis_record::write::{WriteError, Writer};
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, InTxn, R, Rec, Stop, fwd, is_finding, json_col, repr, text_col};
use crate::outcomes::{
    DISPUTES, KIND_VERSIONS, LINK_BODIES_TO, claims_of, clip, entry_ids, expects, own_acts, says,
    strip,
};
use crate::session_work::{assigned_carrier, discovery, owner_decided, owner_selected};
use crate::turns::{EXPECTATION, FollowUp, follow_up_for};

const CLAIMED: &str = "outcome-claimed";
const PENDING: &str = "outcome-pending";
const MET: &str = "expectation-met";
const ASSIGNED: &str = "expectation-assigned";
const STARTED: &str = "execution-started";
const DELEGATED: &str = "work-delegated";
const FAILED: &str = "delivery-failed";
const FOLLOW_UP_ATTACHED: &str = "follow-up-attached";
/// `learning.MARK`.
pub(crate) const MARK: &str = "learning_evaluation";
/// `learning.OPENED`.
const OPENED: &str = "learning-evaluation-opened";
/// `workflow_change.CHANGE`.
const CHANGE: &str = "workflow_change";
/// `learning._MOVED`.
const MOVED: [&str; 3] = [
    "supersession-proposed",
    "material-revised",
    "material-superseded",
];
/// `learning._NOT_WORK`.
const NOT_WORK: [&str; 3] = ["clarification", "decision", "input"];
/// `learning.TREE_DEPTH`, `TREE_NODES`: the bound on the read, Python's own.
const TREE_DEPTH: usize = 3;
const TREE_NODES: usize = 40;
/// `learning.CORRECTIONS`.
const CORRECTIONS: usize = 2;
/// `learning.OBSERVED`, `SUSPECTED`.
const OBSERVED: &str = "observed";
const SUSPECTED: &str = "suspected";
/// `learning._STOPPED`: how a run ended that is not a failure of it.
const STOPPED: [&str; 2] = ["cancelled", "interrupted"];

pub(crate) const NO_SIGNAL: &str =
    "no signal: nothing in this ending differs from what was authorized";
const IS_EVALUATION: &str = "this request IS a learning evaluation; one is never opened on another";

/// `learning.ASKED`.
const ASKED: &str = "Answer one of two ways, then record the outcome.\n  * Nothing here is worth \
preserving -- ordinary work, or a difference already accounted for. Say so, and record no \
material. That is a complete answer.\n  * Something is. Record it with `record_material`, with \
the Kind the evidence supports -- an `observation` or `finding` for what was seen, a \
`hypothesis` (with its falsifier) where the cause is not established, a `lesson` where it is, a \
`problem` for a difficulty itself -- and the references above as its `basis`.\nA measure that \
would BIND future work is a `rule`, and the owner's to establish: record it and ask with \
`request_adoption`. Never establish or adopt anything yourself. If the evidence does not support \
a claim, say that instead of making one.";

/// `learning.compose`'s effectiveness-verdict instructions.
const VERDICT: &str = "For EACH adopted item, record one `outcome` OF it with `record_material`: kind \"outcome\", outcome_of the item, in_context the Turn named, basis the evidence you relied on, and body {text, result, attempted}. `result` is `worked` (it helped), `failed` (it did not help, or did not prevent this) or `inconclusive`. `attempted` is true ONLY if the evidence shows the work actually applied it -- a delivery record shows it was given, not that it was used. Say in `text` what the evidence does and does not show. This records what happened once and changes no standing; a challenge to the item itself is a separate act, and yours to make only if the evidence argues it.";

/// `learning.ABOUT`: why each event might matter, and the one question asked about it.
fn about(signal: &str) -> (&'static str, &'static str) {
    match signal {
        "scope-expansion" => (
            "Work done under a request without the authorization the record shows for it may be \
             work nobody asked for.",
            "Was this work authorized in a way the record shows, or necessary to the request? If \
             neither, what about how it came to be done is worth preserving?",
        ),
        "repeated-failure" => (
            "One request failing to run more than once may have a single cause worth knowing \
             before the next attempt.",
            "Do these failures share a cause, and is that cause established by the evidence or \
             only suspected?",
        ),
        "repeated-correction" => (
            "A request corrected more than once says the first correction did not settle it -- \
             or, where it was then met, that something the corrections changed worked.",
            "What did the corrections change, and is that worth preserving?",
        ),
        "contested-basis" => (
            "Work governed by material that stands challenged may have relied on something in \
             doubt.",
            "Did the challenged material affect this work? Delivery is not reliance.",
        ),
        "adoption-effectiveness" => (
            "Whether adopted guidance helped the work it reached is how the record learns what \
             its guidance is worth.",
            "Did the adopted item help here, fail to, or does the evidence not say?",
        ),
        _ => ("", ""),
    }
}

fn texts<'a>(items: impl IntoIterator<Item = &'a String>) -> Py {
    Py::List(items.into_iter().map(Py::str).collect())
}

// -- the learning hook, read in the job ------------------------------------------------------------

/// `learning._said(cv, expectation)`: its Turn's words, else its reason.
fn said_of(rec: &mut Rec<'_, '_>, expectation: &str) -> R<String> {
    let Some(exp) = rec.act(Some(expectation))? else {
        return Ok(String::new());
    };
    let mut words = String::new();
    if let Some(t) = exp.turn.clone().filter(|t| !t.is_empty())
        && let Some(e) = rec.entry(&t)?
    {
        let parts = match &e.body {
            Py::Dict(_) => e.body.get("parts").cloned().unwrap_or(Py::None),
            _ => return fwd("a Turn whose body isn't an object"),
        };
        let mut texts: Vec<String> = Vec::new();
        match parts {
            v if !v.truthy() => {}
            Py::List(items) => {
                for p in items {
                    if !p.is_dict() {
                        return fwd("a part that isn't an object");
                    }
                    if p.get("type").and_then(Py::as_str) != Some("text") {
                        if matches!(p.get("type"), Some(Py::Str(_)) | None | Some(Py::None)) {
                            continue;
                        }
                        return fwd("a part type `==` reads its own way");
                    }
                    match p.get("text") {
                        None => texts.push(String::new()),
                        Some(Py::Str(s)) => texts.push(s.clone()),
                        Some(_) => return fwd("a part whose text isn't text"),
                    }
                }
            }
            _ => return fwd("parts that aren't a list"),
        }
        words = strip(&texts.join(" ")).to_owned();
    }
    if words.is_empty() {
        words = exp.because.clone().unwrap_or_default();
    }
    Ok(strip(&words).to_owned())
}

fn ruled(signal: &str, reference: &str, reason: &str, because: String) -> Py {
    pyjson::dict([
        ("signal", Py::str(signal)),
        ("ref", Py::str(reference)),
        ("reason", Py::str(reason)),
        ("because", Py::str(because)),
    ])
}

/// `learning._requests_under`: (request, the one it is under), breadth first, Python's bound.
fn requests_under(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<(Act, String)>> {
    let mut out: Vec<(Act, String)> = Vec::new();
    let mut seen = vec![expectation.to_owned()];
    let mut frontier = vec![expectation.to_owned()];
    for _ in 0..TREE_DEPTH {
        let mut next = Vec::new();
        for node in &frontier {
            for a in rec.children(node)? {
                if !a.is(EXPECTATION) || seen.contains(&a.id) || out.len() >= TREE_NODES {
                    continue;
                }
                if says(&a, MARK)? {
                    continue;
                }
                seen.push(a.id.clone());
                next.push(a.id.clone());
                out.push((a, node.clone()));
            }
        }
        frontier = next;
        if frontier.is_empty() || out.len() >= TREE_NODES {
            break;
        }
    }
    Ok(out)
}

/// `learning._executed(cv, child, under)`.
fn executed(rec: &mut Rec<'_, '_>, child: &str, under: &str) -> R<Vec<String>> {
    let mut out: Vec<String> = rec
        .children(child)?
        .into_iter()
        .filter(|a| a.is(ASSIGNED) || a.is(STARTED) || a.is(CLAIMED))
        .map(|a| a.id)
        .collect();
    for a in rec.children(under)? {
        if a.is(DELEGATED) && a.about_has(child)? {
            out.push(a.id);
        }
    }
    Ok(out)
}

/// An actor or carrier that is a reference, else `None` (`- {None}`).
fn named(v: Option<&Py>) -> R<Option<String>> {
    match v {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(s)) => Ok(Some(s.clone())),
        Some(_) => fwd("a participant named by something odd"),
    }
}

/// `learning._doing(cv, expectation)`.
fn doing(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for a in rec.children(&exp.id)? {
        if a.is(STARTED) || a.is(CLAIMED) {
            out.extend(a.actor.clone());
        } else if a.is(ASSIGNED) {
            out.extend(named(a.about_first()?)?);
        }
    }
    out.extend(assigned_carrier(rec, exp)?.0);
    Ok(out)
}

/// `learning._authorisers(cv, expectation)`.
fn authorisers(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Vec<String>> {
    let mut who: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut node = Some(exp.id.clone());
    while let Some(id) =
        node.filter(|n| !n.is_empty() && !seen.contains(n) && seen.len() <= TREE_NODES)
    {
        seen.push(id.clone());
        let a = rec.act(Some(&id))?;
        if let Some(a) = &a
            && a.is(EXPECTATION)
            && let Some(actor) = a.actor.clone().filter(|x| !x.is_empty())
        {
            who.push(actor);
        }
        node = a.and_then(|a| a.caused_by);
    }
    let doing = doing(rec, exp)?;
    who.retain(|w| !doing.contains(w));
    Ok(who)
}

/// `learning._owner_acts(cv, expectation)`, in Python's order.
fn owner_acts(rec: &mut Rec<'_, '_>, exp: &Act, who: &[String]) -> R<Vec<Act>> {
    let by = |a: &Act| a.actor.as_ref().is_some_and(|x| who.contains(x));
    let mut out = Vec::new();
    for a in rec.children(&exp.id)? {
        if a.is("follow-up-attached") {
            let asked = named(a.detail_get("request")?)?;
            if rec.act(asked.as_deref())?.is_some_and(|r| by(&r)) {
                out.push(a);
            }
        } else if a.is(ASSIGNED) {
            if by(&a) {
                out.push(a);
            }
        } else if a.is(EXPECTATION) && !says(&a, MARK)? {
            let decision = expects(&a)?.as_deref() == Some("decision");
            if by(&a) {
                out.push(a.clone());
            }
            if decision {
                for r in rec.children(&a.id)? {
                    if r.is("decision-answered") && by(&r) {
                        out.push(r);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// `follow_up_label(value)`.
fn follow_up_label(v: FollowUp) -> String {
    match v {
        FollowUp::Ask => "Asks before pursuing side work".into(),
        FollowUp::Unrestricted => "May pursue side work freely".into(),
        FollowUp::Depth(n) => {
            format!(
                "May pursue side work {n} generation{} deep",
                if n != 1 { "s" } else { "" }
            )
        }
    }
}

/// `pursuit_permitted(cv, finding)`: its generation and the permission, when it covers it.
fn permitted(rec: &mut Rec<'_, '_>, finding: &Act) -> R<Option<(i64, FollowUp)>> {
    if !is_finding(rec, finding)? || owner_decided(rec, &finding.id)?.is_some() {
        return Ok(None);
    }
    let (_, generation) = discovery(rec, &finding.id)?;
    let allowed = follow_up_for(rec, &finding.id)?;
    let ok = match allowed {
        FollowUp::Unrestricted => true,
        FollowUp::Depth(d) => i128::from(generation) <= d,
        FollowUp::Ask => false,
    };
    Ok(ok.then_some((generation, allowed)))
}

/// `learning._scope`: scope events the record itself shows, and what it rules out.
fn scope(rec: &mut Rec<'_, '_>, exp: &Act, fired: &mut Vec<Py>, out: &mut Vec<Py>) -> R<()> {
    const S: &str = "scope-expansion";
    let met_claims: Vec<Act> = claims_of(rec, &exp.id)?
        .into_iter()
        .filter(|a| matches!(a.detail_get("result"), Ok(Some(Py::Str(r))) if r == "met"))
        .collect();
    let (who, owner, doing) = if met_claims.is_empty() {
        (Vec::new(), Vec::new(), Vec::new())
    } else {
        let who = authorisers(rec, exp)?;
        let owner = owner_acts(rec, exp, &who)?;
        (who, owner, doing(rec, exp)?)
    };
    let children = requests_under(rec, &exp.id)?;
    for (child, under) in &children {
        let kind = expects(child)?;
        let words = clip(&said_of(rec, &child.id)?, 200);
        // `{said!r}`, spelled only where it is said.
        let quoted = || repr(&words);
        if let Some(k) = kind.as_deref().filter(|k| NOT_WORK.contains(k)) {
            let said = quoted()?;
            out.push(ruled(
                S,
                &child.id,
                "clarification",
                format!("a {k} asked of somebody, not work done under this request: {said}"),
            ));
            continue;
        }
        let started = executed(rec, &child.id, under)?;
        if is_finding(rec, child)? {
            let said = quoted()?;
            if started.is_empty() {
                out.push(ruled(
                    S,
                    &child.id,
                    "deferred",
                    format!("found and left for another bounded task, not pursued here: {said}"),
                ));
                continue;
            }
            if let Some(chosen) = owner_selected(rec, &child.id)? {
                out.push(ruled(
                    S,
                    &child.id,
                    "owner-authorized",
                    format!("the owner chose to pursue this ({chosen}): {said}"),
                ));
                continue;
            }
            if let Some((generation, allowed)) = permitted(rec, child)? {
                out.push(ruled(
                    S,
                    &child.id,
                    "within-authorization",
                    format!(
                        "generation {generation} of discovered work, inside the permission on this \
                         request ({}): {said}",
                        follow_up_label(allowed)
                    ),
                ));
                continue;
            }
            let ruled_word = owner_decided(rec, &child.id)?;
            let (_, generation) = discovery(rec, &child.id)?;
            let allowed = follow_up_for(rec, &exp.id)?;
            let mut evidence = vec![child.id.clone()];
            evidence.extend(started.iter().take(4).cloned());
            let mut because = format!(
                "discovered work was pursued under this request that the owner did not choose and their permission on it does not cover ({}, this finding at generation {generation}): {said}",
                follow_up_label(allowed)
            );
            if let Some(r) = ruled_word {
                because.push_str(&format!(" The owner had it {r}."));
            }
            fired.push(pyjson::dict([
                ("signal", Py::str(S)),
                ("reading", Py::str("deviation")),
                ("basis", Py::str(OBSERVED)),
                (
                    "subject",
                    texts(&["finding-pursued".to_owned(), child.id.clone()]),
                ),
                ("evidence", texts(&evidence)),
                ("because", Py::str(because)),
            ]));
            continue;
        }
        if started.is_empty() {
            continue;
        }
        if *under != exp.id {
            // `own_trunk_between(child)`: a finding between it and this request.
            let parent = |id: &str| {
                children
                    .iter()
                    .find(|(c, _)| c.id == id)
                    .map(|(_, u)| u.clone())
            };
            let mut node = Some(under.clone());
            let mut between = false;
            while let Some(n) = node.filter(|n| *n != exp.id) {
                let Some(a) = rec.act(Some(&n))? else {
                    break;
                };
                if a.is(EXPECTATION) && is_finding(rec, &a)? {
                    between = true;
                    break;
                }
                node = parent(&n);
            }
            if between || !child.actor.as_ref().is_some_and(|a| doing.contains(a)) {
                continue;
            }
        }
        let Some(claim) = met_claims.iter().rev().find(|c| c.seq < child.seq) else {
            continue;
        };
        let said = quoted()?;
        if child.actor.as_ref().is_some_and(|a| who.contains(a)) {
            out.push(ruled(
                S,
                &child.id,
                "owner-authorized",
                format!("recorded under this request by the person it answers to: {said}"),
            ));
            continue;
        }
        if let Some(last) = owner
            .iter()
            .rev()
            .find(|a| claim.seq < a.seq && a.seq < child.seq)
        {
            out.push(ruled(
                S,
                &child.id,
                "owner-authorized",
                format!(
                    "handed out after the met claim {}, and after the person this request answers \
                     to acted on it ({} {}): {said}",
                    claim.id, last.act, last.id
                ),
            ));
            continue;
        }
        let mut evidence = vec![child.id.clone(), claim.id.clone()];
        evidence.extend(started.iter().take(3).cloned());
        let mut because = format!(
            "work was handed out under this request after it was claimed complete (met claim {}), and nothing from the person it answers to is recorded on it in between: {said}",
            claim.id
        );
        if who.is_empty() {
            because.push_str(
                " This request was recorded by the session that carries it, so what its owner told that session directly is not in the record; weigh that.",
            );
        }
        fired.push(pyjson::dict([
            ("signal", Py::str(S)),
            ("reading", Py::str("deviation")),
            ("basis", Py::str(OBSERVED)),
            (
                "subject",
                texts(&["after-met".to_owned(), child.id.clone()]),
            ),
            ("evidence", texts(&evidence)),
            ("because", Py::str(because)),
        ]));
    }
    for a in rec.children(&exp.id)? {
        if a.is(ASSIGNED) && says(&a, CHANGE)? {
            let because = repr(&clip(a.because.as_deref().unwrap_or(""), 200))?;
            out.push(ruled(
                S,
                &a.id,
                "adapted-and-recorded",
                format!(
                    "the carrier changed the Workflow governing this request, with its reason and \
                     evidence, rather than working outside it: {because}"
                ),
            ));
            continue;
        }
        if !MOVED.contains(&a.act.as_str()) {
            continue;
        }
        let about: Vec<Py> = match &a.about {
            Py::None => Vec::new(),
            Py::List(items) => items.clone(),
            _ => return fwd("an act whose `about` isn't a list"),
        };
        let mut procedural: Vec<String> = Vec::new();
        for eid in about {
            let Some(eid) = eid.as_str().map(str::to_owned) else {
                return fwd("an act naming something odd");
            };
            let Some(e) = rec.entry(&eid)? else {
                continue;
            };
            let kind = e.def_name.clone().unwrap_or_else(|| "entry".into());
            let knows = match crate::turns::definition(rec, &kind)? {
                Some((_, body)) if body.is_dict() => body.get("knowing").cloned(),
                _ => None,
            };
            if knows.as_ref().and_then(Py::as_str) == Some("how") {
                procedural.push(eid);
            }
        }
        if !procedural.is_empty() {
            let because = repr(&clip(a.because.as_deref().unwrap_or(""), 200))?;
            out.push(ruled(
                S,
                &a.id,
                "adapted-and-recorded",
                format!(
                    "governing material was {} under this work ({}) -- put forward, not acted on: \
                     {because}",
                    a.act,
                    procedural.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

/// `learning._corrections`.
fn corrections(rec: &mut Rec<'_, '_>, exp: &Act, fired: &mut Vec<Py>, out: &mut Vec<Py>) -> R<()> {
    let claims = claims_of(rec, &exp.id)?;
    let short: Vec<Act> = claims
        .iter()
        .cloned()
        .filter(|a| matches!(a.detail_get("result"), Ok(Some(Py::Str(r))) if r == "not-met"))
        .collect();
    if short.len() >= CORRECTIONS {
        let met = claims
            .last()
            .is_some_and(|c| matches!(c.detail_get("result"), Ok(Some(Py::Str(r))) if r == "met"));
        let ids: Vec<String> = short[short.len().saturating_sub(4)..]
            .iter()
            .map(|a| a.id.clone())
            .collect();
        let because = if met {
            format!(
                "this request was claimed short of met {} times and then met -- what the corrections changed is what worked",
                short.len()
            )
        } else {
            format!(
                "this request has been claimed short of met {} times; the first correction did not settle it",
                short.len()
            )
        };
        fired.push(pyjson::dict([
            ("signal", Py::str("repeated-correction")),
            (
                "reading",
                Py::str(if met { "adaptation" } else { "deviation" }),
            ),
            ("basis", Py::str(OBSERVED)),
            ("evidence", texts(&ids)),
            ("because", Py::str(because)),
        ]));
        return Ok(());
    }
    if let Some(last) = short.last() {
        out.push(ruled(
            "repeated-correction",
            &last.id,
            "single-correction",
            format!(
                "claimed not-met {} time(s); {CORRECTIONS} is where it is read as repeated",
                short.len()
            ),
        ));
    }
    Ok(())
}

/// Whether `target` could be among what governs a piece of work: only material whose Kind
/// declares it directs how work is done (`knowing == "how"`: `Composition.governing`, and a
/// delivery row's `supplied_as`). Every version of the Kind is asked, since a delivery recorded
/// what the Kind declared then. An entry that can't be read could be anything.
fn could_govern(rec: &mut Rec<'_, '_>, target: &str) -> R<bool> {
    let Some(entry) = rec.entry(target)? else {
        return Ok(true);
    };
    let Some(kind) = entry.def_name else {
        return Ok(true);
    };
    let (mut versions, mut how) = (0, false);
    rec.tx
        .query(KIND_VERSIONS, &[Param::Text(&kind)], &mut |row| {
            versions += 1;
            // A definition this can't read could declare anything.
            how = json_col(row, 0)?
                .is_none_or(|body| body.get("knowing").and_then(Py::as_str) == Some("how"));
            Ok(if how { Flow::Stop } else { Flow::Continue })
        })?;
    Ok(how || versions == 0)
}

/// Whether any open challenge in the record is to material that could govern work. Where none is,
/// no brief's governance can be challenged, and the composition need not be read.
fn contested_anywhere(rec: &mut Rec<'_, '_>) -> R<bool> {
    let mut disputes: Vec<(String, String)> = Vec::new();
    rec.tx.query(DISPUTES, &[], &mut |row| {
        disputes.push((
            text_col(row, 0)?.unwrap_or_default(),
            text_col(row, 1)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    for (id, target) in disputes {
        let mut closed = false;
        for (relation, key) in [("supports", "sets_aside"), ("withdraws", "dispute")] {
            rec.tx.query(
                LINK_BODIES_TO,
                &[Param::Text(&target), Param::Text(relation)],
                &mut |row| {
                    if let Some(body) = json_col(row, 0)?
                        && body.get(key).and_then(Py::as_str) == Some(id.as_str())
                    {
                        closed = true;
                        return Ok(Flow::Stop);
                    }
                    Ok(Flow::Continue)
                },
            )?;
        }
        if !closed && could_govern(rec, &target)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `cv.compose(...)`'s `governing_ids()` for a request nothing was delivered for, as `_contested`
/// asks it: the carrier's brief, the Persona its latest assignment (else the request) names, the
/// governed material named for it, carrying the request. A shape the native composer refuses
/// forwards.
fn brief_governance(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Vec<String>> {
    let Some(conversation) = exp.conversation.clone() else {
        return fwd("a request in no Conversation (its brief)");
    };
    let Some(participant) = carrier(rec, exp)? else {
        return fwd("a request nobody carries (its brief)");
    };
    let mut assigned: Vec<Act> = rec
        .children(&exp.id)?
        .into_iter()
        .filter(|a| a.is(ASSIGNED))
        .collect();
    if assigned.iter().any(|a| a.at.is_nan()) {
        return fwd("an act whose `at` isn't a number");
    }
    assigned.sort_by(|x, y| y.at.total_cmp(&x.at));
    let says_persona =
        |a: &Act| matches!(&a.detail, Py::Dict(items) if items.iter().any(|(k, _)| k == "persona"));
    let persona = match assigned.iter().find(|a| says_persona(a)) {
        Some(a) => a.detail.get("persona").cloned(),
        None => exp.detail_get("persona")?.cloned(),
    };
    let persona = match persona {
        None | Some(Py::None) => None,
        Some(Py::Str(p)) => Some(p),
        Some(_) => return fwd("a Persona that isn't a reference (its brief)"),
    };
    let mut governed = Vec::new();
    for g in crate::session_work::governed_named(rec, exp)? {
        match g {
            Py::Str(g) => governed.push(g),
            _ => return fwd("governed material that isn't a reference (its brief)"),
        }
    }
    let question = said_of(rec, &exp.id)?;
    let mut scope = InTxn {
        tx: &mut *rec.tx,
        n: 0,
    };
    let composed = mentis_ops::compose::compose(
        &mut scope,
        &mentis_ops::compose::Args {
            conversation: &conversation,
            participant: &participant,
            persona: persona.as_deref(),
            behavioural: &governed,
            question: Some(&question),
            activity: None,
            carrying: Some(&exp.id),
            request: "",
        },
    );
    match composed {
        Ok(composition) => Ok(composition.governing_ids()),
        Err(_) => fwd("a brief the native composer does not compose (_contested)"),
    }
}

/// A Participant's delivery records that could name this request (`deliveries_by_participant`,
/// by `idx_delivery_participant`; the text filter only narrows what is decoded).
const DELIVERED_FOR: &str = "SELECT id, execution, behavioural_sources FROM delivery \
     WHERE participant = ?1 AND instr(behavioural_sources, ?2) > 0 ORDER BY seq";
/// The challenges to one entry, in write order (`links(relation=DISPUTES, to=eid)`).
const DISPUTES_OF: &str = "SELECT id, link_from FROM entry WHERE link_to = ?1 AND link_relation = 'disputes' ORDER BY seq";

/// `GOVERNING_SCOPES`, `WHOLE_BRAIN_SCOPE`, `GOVERNING_PREFIXES`.
fn governing_scope(scope: &str) -> bool {
    matches!(
        scope,
        "invocation:persona" | "invocation:named" | "whole-brain"
    ) || scope.starts_with("persona:")
        || scope.starts_with("conversation:")
}

/// `ladder.open_challenges(corpus, eid)`'s objections, in write order: every `disputes` link to it
/// that no `supports` naming it (`sets_aside`) or `withdraws` naming it (`dispute`) closed.
fn open_objections(rec: &mut Rec<'_, '_>, eid: &str) -> R<Vec<String>> {
    let mut disputes: Vec<(String, String)> = Vec::new();
    rec.tx.query(DISPUTES_OF, &[Param::Text(eid)], &mut |row| {
        disputes.push((
            text_col(row, 0)?.unwrap_or_default(),
            text_col(row, 1)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    let mut open = Vec::new();
    for (id, objection) in disputes {
        let mut closed = false;
        for (relation, key) in [("supports", "sets_aside"), ("withdraws", "dispute")] {
            rec.tx.query(
                LINK_BODIES_TO,
                &[Param::Text(eid), Param::Text(relation)],
                &mut |row| {
                    if let Some(body) = json_col(row, 0)?
                        && body.get(key).and_then(Py::as_str) == Some(id.as_str())
                    {
                        closed = true;
                        return Ok(Flow::Stop);
                    }
                    Ok(Flow::Continue)
                },
            )?;
        }
        if !closed {
            open.push(objection);
        }
    }
    Ok(open)
}

/// `learning._contested`: open challenges on the governance delivered to this work. Where nothing
/// was delivered for it, the brief's governance is Python's ([`contested_anywhere`]).
fn contested(rec: &mut Rec<'_, '_>, exp: &Act, fired: &mut Vec<Py>) -> R<()> {
    let mut participants: Vec<String> = Vec::new();
    if let Some(who) = carrier(rec, exp)? {
        participants.push(who);
    }
    for a in rec.children(&exp.id)? {
        if a.is(STARTED)
            && let Some(actor) = a.actor.clone()
            && !participants.contains(&actor)
        {
            participants.push(actor);
        }
    }
    let mut governing: Vec<String> = Vec::new();
    let mut delivered = false;
    for participant in &participants {
        for (_, rows) in deliveries_for(rec, participant, &exp.id)? {
            let Py::List(rows) = rows else {
                return fwd("delivery sources this can't read");
            };
            for row in rows {
                if !row.is_dict() {
                    return fwd("a delivery source that isn't an object");
                }
                if row.get("for_expectation").and_then(Py::as_str) != Some(exp.id.as_str()) {
                    continue;
                }
                delivered = true;
                let text = |key: &str| -> R<Option<String>> {
                    match row.get(key) {
                        None => Ok(None),
                        Some(Py::Str(s)) => Ok(Some(s.clone())),
                        Some(Py::None) => fwd("a delivery source field that is null"),
                        Some(_) => fwd("a delivery source field that isn't text"),
                    }
                };
                if row.get("supplied_as").and_then(Py::as_str) != Some("governance") {
                    continue;
                }
                let source = match row.get("source_id") {
                    Some(Py::Str(s)) if !s.is_empty() => s.clone(),
                    Some(v) if v.truthy() => return fwd("a delivery source id that isn't text"),
                    _ => continue,
                };
                if text("source_kind")?
                    .unwrap_or_default()
                    .ends_with("orientation")
                {
                    continue;
                }
                if !governing_scope(&text("scope")?.unwrap_or_default()) {
                    continue;
                }
                if !governing.contains(&source) {
                    governing.push(source);
                }
            }
        }
    }
    let mut supplied = "was delivered to this work";
    if !delivered {
        // Hand-started and older sessions have no request-tagged delivery: the brief's
        // governance, labelled availability rather than reliance.
        if !contested_anywhere(rec)? {
            return Ok(());
        }
        for eid in brief_governance(rec, exp)? {
            if !governing.contains(&eid) {
                governing.push(eid);
            }
        }
        supplied = "is supplied by this work's current brief (actual use unverified)";
    }
    governing.sort();
    for eid in governing {
        let open = open_objections(rec, &eid)?;
        if open.is_empty() {
            continue;
        }
        let mut identity = vec![eid.clone()];
        let mut sorted = open.clone();
        sorted.sort();
        identity.extend(sorted);
        let mut evidence = vec![eid.clone()];
        evidence.extend(open.iter().take(3).cloned());
        fired.push(pyjson::dict([
            ("signal", Py::str("contested-basis")),
            ("reading", Py::str("deviation")),
            ("basis", Py::str(OBSERVED)),
            ("identity", texts(&identity)),
            ("evidence", texts(&evidence)),
            (
                "because",
                Py::str(format!(
                    "material governing this work ({eid}) has {} open challenge(s) and {supplied}; \
                     investigate its effect rather than assuming reliance",
                    open.len()
                )),
            ),
        ]));
    }
    Ok(())
}

/// `learning._adopted` fires nothing. A claim short of met is read against adopted material by
/// its words (`knowledge.considered`, M5); a met claim naming standing material forwards where the
/// carrier was ever delivered anything.
fn adopted(rec: &mut Rec<'_, '_>, exp: &Act, fired: &mut Vec<Py>) -> R<()> {
    let claims = claims_of(rec, &exp.id)?;
    let Some(latest) = claims.last() else {
        return Ok(());
    };
    let result = latest.detail_get("result")?.cloned();
    if !matches!(&result, Some(Py::Str(r)) if r == "met") {
        let summary = match latest.detail_get("summary")? {
            None => String::new(),
            Some(v) if !v.truthy() => String::new(),
            Some(Py::Str(s)) => s.clone(),
            Some(_) => return fwd("a claim's summary `str()` would spell"),
        };
        let said = clip(&summary, 400);
        if !said.is_empty() && adopted_overlap(rec, &said, latest.at)? {
            return fwd("a claim short of met whose words adopted material shares (considered)");
        }
        return Ok(());
    }
    let mut ids: Vec<String> = Vec::new();
    for c in &claims {
        let mut said: Vec<String> = Vec::new();
        match c.detail_get("summary")? {
            None => said.push(String::new()),
            Some(v) if !v.truthy() => said.push(String::new()),
            Some(Py::Str(s)) => said.push(s.clone()),
            Some(_) => return fwd("a claim's summary `str()` would spell"),
        }
        match c.detail_get("evidence")? {
            None => {}
            Some(v) if !v.truthy() => {}
            Some(Py::List(items)) => {
                for e in items {
                    match e {
                        Py::Str(s) => said.push(s.clone()),
                        _ => return fwd("evidence `str()` would spell"),
                    }
                }
            }
            Some(_) => return fwd("evidence that isn't a list"),
        }
        said.push(String::new());
        for id in entry_ids(&said.join(" ")) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let named = ids;
    let mut sorted_named = named.clone();
    sorted_named.sort();
    let context = latest
        .turn
        .clone()
        .filter(|t| !t.is_empty())
        .map(Py::str)
        .unwrap_or(Py::None);
    for eid in sorted_named {
        if !adopted_before(rec, &eid, latest.at)? {
            continue;
        }
        let delivered = delivered_here(rec, exp, &eid)?;
        if delivered.is_empty() {
            continue;
        }
        let facts = pyjson::dict([
            ("lesson", Py::str(&eid)),
            ("delivered", texts(&delivered)),
            ("named", Py::Bool(true)),
        ]);
        let words = format!(
            "adopted material ({eid}) was delivered to this work, the work names it, and the work \
             was claimed met; weigh whether applying it helped. {}",
            facts_words(delivered.len(), true)
        );
        fired.push(pyjson::dict([
            ("signal", Py::str("adoption-effectiveness")),
            ("reading", Py::str("applied")),
            ("basis", Py::str(OBSERVED)),
            ("lesson", Py::str(&eid)),
            ("context", context.clone()),
            ("facts", facts),
            ("identity", texts(&[eid.clone(), latest.id.clone()])),
            ("evidence", texts(&[eid.clone(), latest.id.clone()])),
            ("because", Py::str(words)),
        ]));
    }
    Ok(())
}

/// `learning._facts_words(f)`.
fn facts_words(delivered: usize, named: bool) -> String {
    let delivery = if delivered > 0 {
        format!("{delivered} delivery record(s) say it was given to this work's run")
    } else {
        "no delivery record says it was given to this work".to_owned()
    };
    let application = if named {
        "the work's own claim or reply names it"
    } else {
        "nothing in the work's claims or replies names it"
    };
    format!(
        "delivery: {delivery}; application: {application} -- delivery is not application, and \
         silence is not proof it was ignored"
    )
}

/// `learning._adopted_before(cv, eid, at)`: standing, by an establishing link recorded before
/// `at`.
fn adopted_before(rec: &mut Rec<'_, '_>, eid: &str, at: f64) -> R<bool> {
    let ids = [mentis_record::Id(eid.to_owned())];
    let mut scope = InTxn {
        tx: &mut *rec.tx,
        n: 0,
    };
    let got = mentis_ops::rules::standing_many(&mut scope, &ids, None).map_err(|e| {
        Stop::Write(WriteError::Refused {
            detail: e.to_string(),
        })
    })?;
    let Some(standing) = got.get(&ids[0]).filter(|s| s.stands) else {
        return Ok(false);
    };
    let links: Vec<String> = standing
        .established_by
        .iter()
        .map(|l| l.0.clone())
        .collect();
    let mut earliest: Option<f64> = None;
    for link in links {
        if let Some(e) = rec.entry(&link)? {
            earliest = Some(earliest.map_or(e.recorded_at, |x: f64| x.min(e.recorded_at)));
        }
    }
    Ok(earliest.is_some_and(|first| first < at))
}

/// `learning._delivered_here(cv, expectation, eid)`: the delivery records that say `eid` was
/// given to a run of this request (its id, else its execution).
fn delivered_here(rec: &mut Rec<'_, '_>, exp: &Act, eid: &str) -> R<Vec<String>> {
    let Some(who) = carrier(rec, exp)? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (named, rows) in deliveries_for(rec, &who, &exp.id)? {
        let Py::List(rows) = rows else {
            return fwd("delivery sources this can't read");
        };
        for s in rows {
            if !s.is_dict() {
                return fwd("a delivery source that isn't an object");
            }
            if s.get("source_id").and_then(Py::as_str) == Some(eid)
                && s.get("for_expectation").and_then(Py::as_str) == Some(exp.id.as_str())
            {
                match named {
                    Some(n) => out.push(n),
                    None => return fwd("a delivery record naming neither id nor execution"),
                }
                break;
            }
        }
    }
    Ok(out)
}

/// A Participant's delivery records that could name this request: each one's id (else its
/// execution) and its behavioural sources.
fn deliveries_for(
    rec: &mut Rec<'_, '_>,
    participant: &str,
    expectation: &str,
) -> R<Vec<(Option<String>, Py)>> {
    let mut out: Vec<(Option<String>, Option<Py>)> = Vec::new();
    rec.tx.query(
        DELIVERED_FOR,
        &[Param::Text(participant), Param::Text(expectation)],
        &mut |row| {
            let id = text_col(row, 0)?.filter(|i| !i.is_empty());
            let execution = text_col(row, 1)?.filter(|i| !i.is_empty());
            out.push((id.or(execution), json_col(row, 2)?));
            Ok(Flow::Continue)
        },
    )?;
    out.into_iter()
        .map(|(named, rows)| match rows {
            Some(rows @ Py::List(_)) => Ok((named, rows)),
            _ => fwd("delivery sources this can't read"),
        })
        .collect()
}

// -- adopted material a claim's words touch ------------------------------------------------------

/// The Relations whose definition (any version) gives them the establishing role.
const ESTABLISHING: &str = "SELECT DISTINCT def_name FROM entry WHERE family = 'definition' AND json_extract(body, '$.substrate_role') = 'establishes'";
/// The links of one Relation, by `idx_entry_definition` (a link's definition is its Relation).
const LINKS_OF: &str = "SELECT link_to, recorded_at FROM entry WHERE def_name = ?1 AND link_relation = ?1 ORDER BY seq";

pub const STATEMENTS: [&str; 5] = [ESTABLISHING, LINKS_OF, DELIVERED_FOR, DISPUTES_OF, KEY_ACT];

/// `knowledge.tokens_of` without `_FUNCTION_WORDS`: the question's content words.
fn content_words(question: &str) -> R<Vec<String>> {
    // `str.lower()` first: a character whose lowercase is ASCII would be a letter there.
    if question
        .chars()
        .any(|c| !c.is_ascii() && c.to_lowercase().any(|l| l.is_ascii_alphanumeric()))
    {
        return fwd("a question whose lowercase holds ASCII Python reads as letters");
    }
    const FUNCTION_WORDS: &str = "the and for are but not nor yet you your yours our ours all any can could had has have having was were been being does did done will would shall should may might must one its his her hers him she they them their theirs this that these those there here then than when where which while who whom whose what why how with without within into onto from upon about above below over under after before again also just only some such each both very more most other others own too out off now yes because until unless since though although whether either neither per via";
    let function: Vec<&str> = FUNCTION_WORDS
        .split(' ')
        .filter(|w| !w.is_empty())
        .collect();
    let mut out: Vec<String> = Vec::new();
    for t in question
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
    {
        if t.len() >= 3 && !out.iter().any(|x| x == t) && !function.contains(&t) {
            out.push(t.to_owned());
        }
    }
    Ok(out)
}

/// Whether `knowledge.considered(corpus, said)` could hold anything `_adopted_before(eid, at)`
/// keeps: an entry of a Kind whose current definition knows `that`, with a non-empty `text`, an
/// establishing link recorded before `at`, and one of the question's content words in its
/// `text` or `limits`. A superset of what fires (standing, act words, the length floor and the
/// order are not read): where it says no, nothing fires; where it says yes, the reading forwards.
fn adopted_overlap(rec: &mut Rec<'_, '_>, said: &str, at: f64) -> R<bool> {
    let wanted = content_words(said)?;
    if wanted.is_empty() {
        return Ok(false);
    }
    let mut relations: Vec<String> = Vec::new();
    rec.tx.query(ESTABLISHING, &[], &mut |row| {
        relations.extend(text_col(row, 0)?);
        Ok(Flow::Continue)
    })?;
    let mut targets: Vec<String> = Vec::new();
    for relation in &relations {
        let mut odd = false;
        rec.tx
            .query(LINKS_OF, &[Param::Text(relation)], &mut |row| {
                let to = text_col(row, 0)?;
                let when = match row.value(1)? {
                    mentis_record::Value::Real(r) => Some(r),
                    mentis_record::Value::Integer(n) => Some(n as f64),
                    _ => None,
                };
                match (to, when) {
                    (Some(to), Some(when)) => {
                        if when < at && !targets.contains(&to) {
                            targets.push(to);
                        }
                    }
                    (None, _) => {}
                    (Some(_), None) => odd = true,
                }
                Ok(Flow::Continue)
            })?;
        if odd {
            return fwd("an establishing link whose time this can't read");
        }
    }
    for target in targets {
        let Some(entry) = rec.entry(&target)? else {
            continue;
        };
        if entry.family.as_deref() != Some("entry") {
            continue;
        }
        let Some(kind) = entry.def_name.clone() else {
            continue;
        };
        let knows = match crate::turns::definition(rec, &kind)? {
            Some((_, body)) if body.is_dict() => body.get("knowing").cloned(),
            Some(_) => return fwd("a Kind's definition this can't read"),
            None => None,
        };
        if knows.as_ref().and_then(Py::as_str) != Some("that") {
            continue;
        }
        let text = match entry.body.get("text") {
            Some(Py::Str(t)) if !strip(t).is_empty() => t.clone(),
            _ => continue,
        };
        let limits = match entry.body.get("limits") {
            Some(Py::Str(l)) if !strip(l).is_empty() => l.clone(),
            _ => String::new(),
        };
        let lowered = format!("{text} {limits}").to_lowercase();
        if wanted.iter().any(|t| lowered.contains(t.as_str())) {
            return Ok(true);
        }
    }
    Ok(false)
}

// -- repeated failures ----------------------------------------------------------------------------

/// `learning._failed_runs`: this request's own failed attempts, in write order -- failures under
/// the request and under its runs' `execution-started` acts, a stopped or interrupted run not one.
fn failed_runs(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Vec<Act>> {
    let own = rec.children(&exp.id)?;
    let mut endings = own.clone();
    for began in &own {
        if began.is(STARTED) {
            endings.extend(rec.children(&began.id)?);
        }
    }
    let mut failures = Vec::new();
    for a in endings {
        if !a.is(FAILED) {
            continue;
        }
        // `(failure or {}).get("detail") or {}` then `.get`: a detail that isn't an object, and
        // values `str()` would spell, are read by Python's rules.
        let detail = a.detail_get("runtime_evidence")?.cloned();
        if let Some(ev) = detail.as_ref().filter(|e| e.truthy()) {
            if !ev.is_dict() {
                return fwd("a failure whose runtime evidence isn't an object");
            }
            for key in ["error_kind", "stop_reason", "error"] {
                if ev
                    .get(key)
                    .is_some_and(|v| v.truthy() && v.as_str().is_none())
                {
                    return fwd("a failure's evidence `str()` would spell");
                }
            }
        }
        for key in ["terminal", "error"] {
            if a.detail_get(key)?
                .is_some_and(|v| v.truthy() && v.as_str().is_none())
            {
                return fwd("a failure's detail `str()` would spell");
            }
        }
        let detail = match &a.detail {
            Py::Dict(_) => Some(&a.detail),
            _ => None,
        };
        if STOPPED.contains(&failure_class(a.because.as_deref(), detail)) {
            continue;
        }
        failures.push(a);
    }
    failures.sort_by_key(|a| a.seq);
    Ok(failures)
}

/// `learning._evaluations_of(cv, expectation, signal)`: evaluations already opened on this
/// request for this signal, oldest first.
fn evaluations_of(rec: &mut Rec<'_, '_>, expectation: &str, signal: &str) -> R<Vec<Act>> {
    let mut got = Vec::new();
    for a in rec.children(expectation)? {
        if !a.is(EXPECTATION) || !says(&a, MARK)? {
            continue;
        }
        let mut about_it = false;
        match a.detail_get("signals")? {
            None => {}
            Some(v) if !v.truthy() => {}
            Some(Py::List(items)) => {
                for s in items {
                    if !s.is_dict() {
                        return fwd("an evaluation's signal that isn't an object");
                    }
                    if s.get("signal").and_then(Py::as_str) == Some(signal) {
                        about_it = true;
                        break;
                    }
                    if s.get("signal")
                        .is_some_and(|v| v.as_str().is_none() && v.truthy())
                    {
                        return fwd("an evaluation's signal named oddly");
                    }
                }
            }
            Some(_) => return fwd("an evaluation's signals that aren't a list"),
        }
        if about_it {
            got.push(a);
        }
    }
    got.sort_by_key(|a| a.seq);
    Ok(got)
}

/// The text references in a list value, `()` for nothing; anything else forwards.
fn refs(v: Option<&Py>) -> R<Vec<String>> {
    match v {
        None => Ok(Vec::new()),
        Some(v) if !v.truthy() => Ok(Vec::new()),
        Some(Py::List(items)) => items
            .iter()
            .map(|i| match i {
                Py::Str(s) => Ok(s.clone()),
                _ => fwd("a reference that isn't text"),
            })
            .collect(),
        Some(_) => fwd("references that aren't a list"),
    }
}

/// `learning._answered(cv, evaluation)`: answered, met or withdrawn.
fn answered(rec: &mut Rec<'_, '_>, evaluation: &str) -> R<bool> {
    let asked = ReadRequest {
        args: ExpectationStatesArgs {
            ids: vec![evaluation.to_owned()],
        },
        cursor: None,
        limit: None,
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(5),
    };
    let mut scope = InTxn {
        tx: &mut *rec.tx,
        n: 0,
    };
    let Ok(read) = ExpectationStates.read(&mut scope, &asked) else {
        return fwd("an expectation state Python words");
    };
    Ok(read.rows.first().is_some_and(|state| {
        state.response_present || !state.satisfied_by.is_empty() || state.withdrawn.is_some()
    }))
}

/// `learning._failure`: the same request failing to run again since it was last claimed met.
fn failure(rec: &mut Rec<'_, '_>, exp: &Act, fired: &mut Vec<Py>, out: &mut Vec<Py>) -> R<()> {
    const S: &str = "repeated-failure";
    let mut failures = failed_runs(rec, exp)?;
    if failures.is_empty() {
        return Ok(());
    }
    let met: Vec<Act> = claims_of(rec, &exp.id)?
        .into_iter()
        .filter(|a| matches!(a.detail_get("result"), Ok(Some(Py::Str(r))) if r == "met"))
        .collect();
    if let Some(last) = met.last() {
        // A later met claim ends that episode: the work got there.
        failures.retain(|a| a.seq > last.seq);
    }
    if failures.is_empty() {
        return Ok(());
    }
    let prior = evaluations_of(rec, &exp.id, S)?;
    let mut shown: Vec<String> = Vec::new();
    for ev in &prior {
        shown.extend(refs(ev.detail_get("evidence")?)?);
        match ev.detail_get("signals")? {
            Some(Py::List(items)) => {
                for was in items {
                    shown.extend(refs(was.get("counted"))?);
                }
            }
            _ => {}
        }
    }
    let fresh: Vec<&Act> = failures.iter().filter(|a| !shown.contains(&a.id)).collect();
    let again = !prior.is_empty() && failures.iter().any(|a| shown.contains(&a.id));
    if again {
        let last = prior.last().expect("prior is not empty");
        if !answered(rec, &last.id)? {
            out.push(ruled(
                S,
                &last.id,
                "being-evaluated",
                "an evaluation of this request's failures is open; further failures wait for its \
                 answer"
                    .into(),
            ));
            return Ok(());
        }
        if fresh.len() < CORRECTIONS {
            out.push(ruled(
                S,
                &last.id,
                "already-evaluated",
                format!(
                    "{} failure(s) since the last evaluation of them ({}); {CORRECTIONS} is a \
                     recurrence",
                    fresh.len(),
                    last.id
                ),
            ));
            return Ok(());
        }
    }
    let counted: Vec<&Act> = if again {
        fresh
    } else {
        failures.iter().collect()
    };
    let latest = counted.last().expect("counted is not empty");
    if counted.len() < CORRECTIONS {
        out.push(ruled(
            S,
            &latest.id,
            "first-of-its-kind",
            "one recorded failed attempt; a second on this request is a recurrence".into(),
        ));
        return Ok(());
    }
    let said = repr(&clip(latest.because.as_deref().unwrap_or(""), 400))?;
    let since = if again {
        format!(" since the evaluation {}", prior.last().expect("again").id)
    } else {
        String::new()
    };
    let ids: Vec<String> = counted.iter().map(|a| a.id.clone()).collect();
    fired.push(pyjson::dict([
        ("signal", Py::str(S)),
        ("reading", Py::str("deviation")),
        ("basis", Py::str(OBSERVED)),
        (
            "subject",
            texts(&["failed-runs".to_owned(), counted[0].id.clone()]),
        ),
        ("evidence", texts(&ids[ids.len().saturating_sub(4)..])),
        ("counted", texts(&ids)),
        (
            "because",
            Py::str(format!(
                "{} attempts at this request are recorded as failed{since}; the latest: {said}",
                counted.len()
            )),
        ),
    ]));
    Ok(())
}

// -- the five questions together ------------------------------------------------------------------

/// What the five questions say about this request, right now (`learning.signals`): fired and
/// ruled out. A question this can't answer as Python does forwards the whole reading.
pub(crate) struct Signals {
    pub(crate) fired: Vec<Py>,
    pub(crate) ruled_out: Vec<Py>,
}

pub(crate) fn signals(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Signals> {
    let (mut fired, mut ruled_out) = (Vec::new(), Vec::new());
    scope(rec, exp, &mut fired, &mut ruled_out)?;
    corrections(rec, exp, &mut fired, &mut ruled_out)?;
    failure(rec, exp, &mut fired, &mut ruled_out)?;
    contested(rec, exp, &mut fired)?;
    adopted(rec, exp, &mut fired)?;
    Ok(Signals { fired, ruled_out })
}

// -- the brief ------------------------------------------------------------------------------------

/// `str(value)` of a detail value Python would format: text as itself, nothing as `None`.
fn spelled(v: Option<&Py>) -> R<String> {
    match v {
        None | Some(Py::None) => Ok("None".into()),
        Some(Py::Str(s)) => Ok(s.clone()),
        Some(_) => fwd("a value `str()` would spell"),
    }
}

/// `learning._chronology`: the request's claims and state changes in record order, bounded.
fn chronology(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Vec<String>> {
    let mut own: Vec<Act> = own_acts(rec, &exp.id)?
        .into_iter()
        .filter(|a| a.is(CLAIMED) || a.is(MET) || a.is(PENDING))
        .collect();
    if own.is_empty() {
        return Ok(Vec::new());
    }
    own.sort_by_key(|a| a.seq);
    let mut lines = vec![
        String::new(),
        "## This request's claims and state, in record order (a request recorded met stays met; \
         a later claim is history beside it and reopens nothing)"
            .to_owned(),
    ];
    let shown = &own[own.len().saturating_sub(10)..];
    if own.len() > shown.len() {
        lines.push(format!("  ({} earlier not shown)", own.len() - shown.len()));
    }
    for (n, a) in shown.iter().enumerate() {
        let who = match a.actor.as_deref().filter(|x| !x.is_empty()) {
            Some(actor) => crate::contribute::alias(rec, actor)?,
            None => "?".to_owned(),
        };
        let what = if a.is(CLAIMED) {
            let summary = match a.detail_get("summary")? {
                None => String::new(),
                Some(v) if !v.truthy() => String::new(),
                Some(Py::Str(s)) => s.clone(),
                Some(_) => return fwd("a claim's summary that isn't text"),
            };
            format!(
                "claim {} by {who}: {}",
                spelled(a.detail_get("result")?)?,
                clip(&summary, 160)
            )
        } else if a.is(MET) {
            format!(
                "recorded MET (from claim {})",
                spelled(a.detail_get("reconciled_from")?)?
            )
        } else {
            let reasons = refs(a.detail_get("reasons")?)?;
            format!("claim held pending: {}", reasons.join("; "))
        };
        lines.push(format!("  {}. {} {what}", n + 1, a.id));
    }
    Ok(lines)
}

/// A signal's text field.
fn field<'a>(signal: &'a Py, key: &str) -> Option<&'a str> {
    signal
        .get(key)
        .and_then(Py::as_str)
        .filter(|s| !s.is_empty())
}

/// `learning.compose`: the brief one evaluation is asked on.
fn compose(rec: &mut Rec<'_, '_>, exp: &Act, noticed: &[Py], ruled_out: usize) -> R<String> {
    let (origin, generation) = discovery(rec, &exp.id)?;
    let mut lines: Vec<String> = vec![
        "A learning evaluation, opened by the record when this work ended. It is bounded: read \
         the evidence, answer, record the outcome."
            .into(),
    ];
    for signal in noticed {
        let name = field(signal, "signal").unwrap_or_default();
        let (why, question) = about(name);
        let basis = field(signal, "basis").unwrap_or(SUSPECTED);
        lines.push(String::new());
        lines.push(format!(
            "## What happened: {name} ({}; {})",
            field(signal, "reading").unwrap_or("deviation"),
            if basis == OBSERVED {
                "observed in the record"
            } else {
                "suspected, not observed"
            }
        ));
        lines.push(field(signal, "because").unwrap_or_default().to_owned());
        if !why.is_empty() {
            lines.push(String::new());
            lines.push(format!("Why it might matter: {why}"));
        }
        lines.push(String::new());
        lines.push("Evidence:".into());
        for reference in refs(signal.get("evidence"))? {
            let turn = if reference.starts_with("opr-") {
                rec.act(Some(&reference))?
                    .and_then(|a| a.turn)
                    .filter(|t| !t.is_empty())
            } else {
                None
            };
            lines.push(match turn {
                Some(t) => format!("  - {reference} (Turn: {t})"),
                None => format!("  - {reference}"),
            });
        }
        if !question.is_empty() {
            lines.push(String::new());
            lines.push(format!("The question: {question}"));
        }
    }
    let here = match exp.conversation.as_deref().filter(|c| !c.is_empty()) {
        Some(c) => format!(" {c}"),
        None => String::new(),
    };
    lines.push(String::new());
    lines.push(format!(
        "Resolve `ent-` entries; find `opr-` acts with `history` in the Conversation{here}, and \
         resolve an act's Turn before using it as a basis."
    ));
    lines.push(String::new());
    lines.push(format!(
        "## The request ({}; {}; generation {generation})",
        exp.id,
        follow_up_label(follow_up_for(rec, &exp.id)?)
    ));
    let words = clip(&said_of(rec, origin.as_deref().unwrap_or(&exp.id))?, 500);
    lines.push(if words.is_empty() {
        "(no words)".into()
    } else {
        words
    });
    let named = |s: &Py, what: &str| field(s, "signal") == Some(what);
    if noticed.iter().any(|s| named(s, "scope-expansion")) {
        let mut handed: Vec<Act> = rec
            .children(&exp.id)?
            .into_iter()
            .filter(|a| a.is(FOLLOW_UP_ATTACHED))
            .collect();
        handed.sort_by_key(|a| a.seq);
        if !handed.is_empty() {
            lines.push(String::new());
            lines.push("Owner follow-ups handed to this request:".into());
            for a in handed {
                let Some(Py::Str(asked)) = a.detail_get("request")?.cloned() else {
                    return fwd("a follow-up naming no request");
                };
                let said = clip(&said_of(rec, &asked)?, 200);
                lines.push(format!("  - {asked}: {said}"));
            }
        }
    }
    if ruled_out > 0 {
        lines.push(String::new());
        lines.push(format!(
            "{ruled_out} other thing(s) under this request were read and set aside as ordinary; \
             they are listed on this evaluation's opening act (`ruled_out`)."
        ));
    }
    if noticed.iter().any(|s| {
        named(s, "repeated-correction")
            || named(s, "repeated-failure")
            || named(s, "adoption-effectiveness")
    }) {
        lines.extend(chronology(rec, exp)?);
    }
    let items: Vec<&Py> = noticed
        .iter()
        .filter(|s| named(s, "adoption-effectiveness") && field(s, "lesson").is_some())
        .collect();
    if !items.is_empty() {
        lines.push(String::new());
        lines.push(
            "## The effectiveness verdict (required for each item below; this evaluation stays pending until it is recorded)"
                .into(),
        );
        lines.push(VERDICT.into());
        for x in items {
            lines.push(format!(
                "  - {}: in_context {}",
                field(x, "lesson").unwrap_or_default(),
                field(x, "context").unwrap_or("(the ending Turn)")
            ));
        }
    }
    lines.push(String::new());
    lines.push("## What is asked".into());
    lines.push(ASKED.into());
    Ok(lines.join("\n"))
}

// -- opening one ----------------------------------------------------------------------------------

/// `learning._carrier`: whoever carries the work, else whoever recorded it.
fn carrier(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Option<String>> {
    if let Some(who) = assigned_carrier(rec, exp)?.0.filter(|w| !w.is_empty()) {
        return Ok(Some(who));
    }
    Ok(exp.actor.clone())
}

/// `learning._key_name(signal)`: the stable identity of the event a signal is about.
fn key_name(signal: &Py) -> R<String> {
    let identity = match signal.get("subject").filter(|s| s.truthy()) {
        Some(subject) => subject.clone(),
        None => match signal.get("identity") {
            Some(identity) => identity.clone(),
            None => {
                let mut evidence = refs(signal.get("evidence"))?;
                evidence.sort();
                evidence.dedup();
                texts(&evidence)
            }
        },
    };
    // `json.dumps(identity, sort_keys=True)`: ensure_ascii, which `dump` is not, so only an
    // identity of ASCII text is spelled here.
    let spelled = pyjson::dump(&identity);
    if !spelled.is_ascii() {
        return fwd("an event identity outside ASCII");
    }
    use sha2::{Digest, Sha256};
    let digest: String = Sha256::digest(spelled.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(format!(
        "learning:{}:{}:{digest}",
        field(signal, "signal").unwrap_or_default(),
        field(signal, "reading").unwrap_or("deviation")
    ))
}

/// `learning._LEGACY`: how evaluations opened before signals named their subject said which
/// event they were about.
fn legacy(kind: &str) -> Option<&'static str> {
    match kind {
        "after-met" => Some("more work was handed out after this request was claimed complete"),
        "finding-pursued" => Some("discovered work was pursued under this request"),
        _ => None,
    }
}

/// `learning._previously`: the evaluation already opened on this request about this same event.
fn previously(rec: &mut Rec<'_, '_>, exp: &Act, signal: &Py) -> R<Option<String>> {
    let Some(subject) = signal.get("subject").filter(|s| s.truthy()) else {
        return Ok(None);
    };
    let parts = refs(Some(subject))?;
    let name = field(signal, "signal").unwrap_or_default();
    for ev in evaluations_of(rec, &exp.id, name)?.iter().rev() {
        let Some(Py::List(was_all)) = ev.detail_get("signals")?.cloned() else {
            continue;
        };
        for was in &was_all {
            if was.get("signal").and_then(Py::as_str) != Some(name) {
                continue;
            }
            if was.get("subject") == Some(subject) {
                return Ok(Some(ev.id.clone()));
            }
            let words = parts.first().and_then(|k| legacy(k));
            if let (Some(words), Some(second)) = (words, parts.get(1))
                && !was.get("subject").is_some_and(Py::truthy)
            {
                let first = match was.get("evidence") {
                    Some(Py::List(items)) if !items.is_empty() => items[0].as_str(),
                    _ => None,
                };
                let because = match was.get("because") {
                    None | Some(Py::None) => "",
                    Some(Py::Str(s)) => s.as_str(),
                    Some(_) => return fwd("an evaluation's because that isn't text"),
                };
                if first == Some(second.as_str()) && because.starts_with(words) {
                    return Ok(Some(ev.id.clone()));
                }
            }
        }
    }
    Ok(None)
}

/// A key's act (`opkeys.find`, its id): by the indexed `caused_by`, as `opkeys::BY_KEY` reads.
const KEY_ACT: &str =
    "SELECT id, detail FROM operational WHERE caused_by = ?1 AND act = ?2 ORDER BY seq";

/// `learning._already`: this event's key act, or the evaluation already opened about it.
fn already(rec: &mut Rec<'_, '_>, exp: &Act, signal: &Py) -> R<Option<String>> {
    let name = key_name(signal)?;
    let reference = opkeys::key_ref(&exp.id, &name);
    let (mut found, mut unreadable) = (None, false);
    rec.tx.query(
        KEY_ACT,
        &[Param::Text(&reference), Param::Text(opkeys::KEYED)],
        &mut |row| {
            match json_col(row, 1)? {
                Some(d) if d.get("op").and_then(Py::as_str) == Some(name.as_str()) => {
                    found = text_col(row, 0)?;
                    return Ok(Flow::Stop);
                }
                Some(_) => {}
                None => unreadable = true,
            }
            Ok(Flow::Continue)
        },
    )?;
    if found.is_none() && unreadable {
        return fwd("a keyed act this can't read as Python does");
    }
    if found.is_some() {
        return Ok(found);
    }
    previously(rec, exp, signal)
}

/// What one ending's reading came to (`learning.consider`'s answer, its parts).
#[derive(Debug)]
pub struct Considered {
    pub why: Option<String>,
    pub fired: Vec<serde_json::Value>,
    pub ruled_out: Vec<serde_json::Value>,
    /// The signals not asked again: an evaluation already opened on the same event.
    pub deduped: Vec<String>,
    /// The evaluation opened, its act and Turn, and who carries it.
    pub opened: Option<Opened>,
    /// `consider`'s answer as Python gives it, `dispatches` included.
    pub answer: Py,
}

#[derive(Debug, Clone)]
pub struct Opened {
    pub evaluation: String,
    pub act: String,
    pub turn: String,
    pub carrier: String,
    /// `_open`'s answer without its `work`, as `consider` lists it in `opened`.
    made: Py,
    /// The `dispatch_soon` keywords that start it.
    dispatch: Py,
    /// The brief it asks, as the run is told it.
    pub words: String,
}

fn json(values: &[Py]) -> Vec<serde_json::Value> {
    values
        .iter()
        .map(|v| serde_json::from_str(&v.dumps()).unwrap_or(serde_json::Value::Null))
        .collect()
}

/// `learning._open`: the brief as a post, a request for it, the act that says it was opened and
/// one key per signal, in this transaction.
#[allow(clippy::too_many_arguments)]
fn open(
    rec: &mut Rec<'_, '_>,
    exp: &Act,
    noticed: Vec<Py>,
    ruled_out: &[Py],
    trigger: &str,
    execution: Option<&str>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Option<Opened>> {
    let Some(who) = carrier(rec, exp)? else {
        return Ok(None);
    };
    let Some(conversation) = exp.conversation.clone().filter(|c| !c.is_empty()) else {
        return fwd("a request in no Conversation");
    };
    let mut fresh = Vec::new();
    for s in noticed {
        if already(rec, exp, &s)?.is_none() {
            fresh.push(s);
        }
    }
    if fresh.is_empty() {
        return Ok(None);
    }
    let first = &fresh[0];
    let name = field(first, "signal").unwrap_or_default().to_owned();
    let reading = field(first, "reading").unwrap_or("deviation").to_owned();
    let mut evidence: Vec<String> = Vec::new();
    for s in &fresh {
        for r in refs(s.get("evidence"))? {
            if !evidence.contains(&r) {
                evidence.push(r);
            }
        }
    }
    let because: Vec<&str> = fresh
        .iter()
        .map(|s| field(s, "because").unwrap_or_default())
        .collect();
    let because = because.join("\n");
    let words = compose(rec, exp, &fresh, ruled_out.len())?;
    let part = pyjson::dict([("type", Py::str("text")), ("text", Py::str(&words))]);
    let turn = crate::turns::say_at(
        rec,
        now,
        new_id,
        &conversation,
        &who,
        vec![part],
        exp.turn.as_deref().filter(|t| !t.is_empty()),
        &None,
        Vec::new(),
        false,
    )?;
    let parent_manual = says(exp, "manual_session")?;
    let persona = exp.detail_get("persona")?.filter(|p| p.truthy()).cloned();
    let mut detail = pyjson::dict([
        (MARK, Py::Bool(true)),
        ("signals", Py::List(fresh.clone())),
        ("signal", Py::str(&name)),
        ("reading", Py::str(&reading)),
        ("evidence", texts(&evidence)),
        ("trigger", Py::str(trigger)),
    ]);
    if parent_manual {
        detail.set("manual_session", Py::Bool(true));
        if let Some(execution) = execution.filter(|e| !e.is_empty()) {
            detail.set("session_execution", Py::str(execution));
        }
    }
    if let Some(persona) = persona {
        detail.set("persona", persona);
    }
    detail.set("expects", Py::str("result"));
    let asked = crate::turns::act_at(
        rec,
        now,
        new_id,
        &who,
        EXPECTATION,
        Some(&conversation),
        Some(&turn),
        None,
        Py::str(format!("learning evaluation: {name} noticed on {}", exp.id)),
        Some(&exp.id),
        vec![Py::str(&who)],
        detail,
    )?;
    let run = (execution.map(str::to_owned), None::<String>);
    let mut about = vec![Py::str(&asked)];
    about.extend(evidence.iter().take(6).map(Py::str));
    let act = crate::turns::act_at(
        rec,
        now,
        new_id,
        &who,
        OPENED,
        Some(&conversation),
        Some(&turn),
        Some((&run.0, &run.1)),
        Py::str(&because),
        Some(&exp.id),
        about,
        pyjson::dict([
            ("signals", Py::List(fresh.clone())),
            ("signal", Py::str(&name)),
            ("reading", Py::str(&reading)),
            ("trigger", Py::str(trigger)),
            ("evaluation", Py::str(&asked)),
            ("evidence", texts(&evidence)),
            ("ruled_out", Py::List(ruled_out.to_vec())),
        ]),
    )?;
    for item in &fresh {
        let key = key_name(item)?;
        let request = pyjson::dict([
            ("route", Py::str("learning")),
            ("op", Py::str("evaluate")),
            (
                "args",
                pyjson::dict([("expectation", Py::str(&exp.id)), ("signal", item.clone())]),
            ),
        ]);
        let result = pyjson::dict([
            ("evaluation", Py::str(&asked)),
            ("act", Py::str(&act)),
            ("turn", Py::str(&turn)),
        ]);
        let about: Vec<Py> = [&asked, &act, &turn]
            .into_iter()
            .filter(|v| v.starts_with("ent-"))
            .take(8)
            .map(Py::str)
            .collect();
        crate::turns::act_at(
            rec,
            now,
            new_id,
            &who,
            opkeys::KEYED,
            Some(&conversation),
            None,
            Some((&run.0, &run.1)),
            Py::None,
            Some(&opkeys::key_ref(&exp.id, &key)),
            about,
            pyjson::dict([
                ("op", Py::str(&key)),
                ("digest", Py::str(opkeys::digest(&request))),
                ("result", result),
            ]),
        )?;
    }
    rec.forget();
    let persona = exp.detail_get("persona")?.cloned().unwrap_or(Py::None);
    let made = pyjson::dict([
        ("signals", Py::List(fresh.clone())),
        ("signal", Py::str(&name)),
        ("reading", Py::str(&reading)),
        ("evaluation", Py::str(&asked)),
        ("act", Py::str(&act)),
        ("turn", Py::str(&turn)),
        ("carrier", Py::str(&who)),
        ("conversation", Py::str(&conversation)),
        ("persona", persona.clone()),
        ("evidence", texts(&evidence)),
    ]);
    let dispatch = pyjson::dict([
        ("conversation", Py::str(&conversation)),
        ("turn", Py::str(&turn)),
        ("participant", Py::str(&who)),
        ("work", Py::str(&words)),
        ("persona", persona),
        ("expectation", Py::str(&asked)),
        (
            "because",
            Py::str(format!("learning evaluation opened by {act}")),
        ),
    ]);
    Ok(Some(Opened {
        evaluation: asked,
        act,
        turn,
        carrier: who,
        made,
        dispatch,
        words,
    }))
}

/// `learning.consider`'s answer, in its own key order: `why` last, where one is said.
fn answer_of(
    expectation: &str,
    trigger: &str,
    got: Option<&Signals>,
    opened: Option<&Opened>,
    deduped: &[Py],
    why: Option<&str>,
) -> Py {
    let (fired, ruled_out) = match got {
        Some(g) => (g.fired.clone(), g.ruled_out.clone()),
        None => (Vec::new(), Vec::new()),
    };
    let mut out = pyjson::dict([
        ("request", Py::str(expectation)),
        ("trigger", Py::str(trigger)),
        ("evaluated", Py::Bool(opened.is_some())),
        ("fired", Py::List(fired)),
        ("ruled_out", Py::List(ruled_out)),
        ("unread", Py::List(Vec::new())),
        (
            "opened",
            Py::List(opened.map(|o| o.made.clone()).into_iter().collect()),
        ),
        ("deduped", Py::List(deduped.to_vec())),
        (
            "dispatches",
            Py::List(opened.map(|o| o.dispatch.clone()).into_iter().collect()),
        ),
    ]);
    if let Some(why) = why {
        out.set("why", Py::str(why));
    }
    out
}

/// `learning.consider(cv, expectation, trigger=..., execution=...)`, inside one writer job.
fn consider(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    trigger: &str,
    execution: Option<&str>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Considered> {
    let done =
        |got: Option<&Signals>, opened: Option<Opened>, deduped: Vec<Py>, why: Option<&str>| {
            let answer = answer_of(expectation, trigger, got, opened.as_ref(), &deduped, why);
            Considered {
                why: why.map(str::to_owned),
                fired: got.map(|g| json(&g.fired)).unwrap_or_default(),
                ruled_out: got.map(|g| json(&g.ruled_out)).unwrap_or_default(),
                deduped: deduped
                    .iter()
                    .map(|d| field(d, "signal").unwrap_or_default().to_owned())
                    .collect(),
                opened,
                answer,
            }
        };
    let Some(exp) = rec.act(Some(expectation))? else {
        return fwd("a request the learning hook can't read");
    };
    if says(&exp, MARK)? {
        return Ok(done(None, None, Vec::new(), Some(IS_EVALUATION)));
    }
    if !exp.is(EXPECTATION) {
        return fwd("a run of something that isn't a request");
    }
    let got = signals(rec, &exp)?;
    if got.fired.is_empty() {
        return Ok(done(Some(&got), None, Vec::new(), Some(NO_SIGNAL)));
    }
    let (mut fresh, mut deduped) = (Vec::new(), Vec::new());
    for s in &got.fired {
        match already(rec, &exp, s)? {
            Some(key) => deduped.push(pyjson::dict([
                ("signal", Py::str(field(s, "signal").unwrap_or_default())),
                ("key", Py::str(key)),
                ("why", Py::str("already evaluated this event")),
            ])),
            None => fresh.push(s.clone()),
        }
    }
    let opened = if fresh.is_empty() {
        None
    } else {
        open(
            rec,
            &exp,
            fresh,
            &got.ruled_out,
            trigger,
            execution,
            now,
            new_id,
        )?
    };
    Ok(done(Some(&got), opened, deduped, None))
}

/// What a run's end did about learning.
#[derive(Debug)]
pub enum AfterRun {
    /// Read natively: what it came to (an evaluation opened, or why none).
    Native(Considered),
    /// A shape still Python's: nothing was written, and the caller asks Python.
    Forward(String),
}

/// `learning.after_run(st, expectation, execution=...)` for a run that ended (not restarted or
/// held: the caller passes those over). One transaction: everything it writes or nothing. The
/// evaluation it opens is the caller's to dispatch (`dispatch_soon`'s native seam).
pub fn after_run(
    writer: &Writer,
    root: &std::path::Path,
    expectation: &str,
    execution: Option<&str>,
    now: f64,
    new_id: impl FnMut(&str) -> String + Send + 'static,
) -> Result<AfterRun, String> {
    let (root, expectation) = (root.to_path_buf(), expectation.to_owned());
    let execution = execution.map(str::to_owned);
    let forwarded = std::sync::Arc::new(std::sync::Mutex::new(None::<&'static str>));
    let seen = forwarded.clone();
    let mut new_id = new_id;
    let done = writer.run(move |tx| {
        let mut rec = Rec::new(tx, &root);
        match consider(
            &mut rec,
            &expectation,
            "run-ended",
            execution.as_deref(),
            now,
            &mut new_id,
        ) {
            Ok(considered) => Ok(considered),
            Err(Stop::Write(error)) => Err(error),
            Err(Stop::Forward(why)) => {
                *seen.lock().expect("one job") = Some(why);
                Err(WriteError::Refused { detail: why.into() })
            }
        }
    });
    match done {
        Ok(considered) => Ok(AfterRun::Native(considered)),
        Err(error) => match *forwarded.lock().expect("the job ended") {
            Some(why) => Ok(AfterRun::Forward(why.into())),
            None => Err(format!(
                "the learning evaluation could not be made: {error}"
            )),
        },
    }
}

/// `learning.after_outcome(cv, expectation, execution=...)` inside `record_outcome`'s job, after
/// its key: the reading, and the evaluation it opens. Its answer is Python's, `dispatches`
/// included -- the caller takes them out for the door, which starts them after the commit.
pub(crate) fn after_outcome(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    execution: Option<&str>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Py> {
    if rec.expectation(Some(expectation))?.is_none() {
        return fwd("a request the learning hook can't read");
    }
    Ok(consider(rec, expectation, "outcome-recorded", execution, now, new_id)?.answer)
}
