//! What the owner's choice on a question does beyond closing it (`posting.post`): the choice for
//! each finding a reconsideration offered, recorded once and what they chose to pursue carried and
//! started (`operational.reconsideration_choices`, `resolve_reconsideration_decision`,
//! `posting.pursue_chosen`), and the answer to a recovery question about runs that ended with
//! nothing reported (`dispatch.retry_if_chosen`). A choice that isn't one the decision offered, or
//! one made otherwise already, refuses the whole post.

use mentis_record::pyjson::{Py, dict};
use mentis_record::write::ActRecord;

use crate::agent_post::World;
use crate::agent_post_intake::{self as intake, Designated};
use crate::artifacts::{Act, R, Rec, fwd};
use crate::mars::handoff::CallerSaid;
use crate::message_context::same;
use crate::session_work::assigned_carrier;

const EXPECTATION: &str = "expectation-recorded";
const MET: &str = "expectation-met";
const OFFERED: &str = "reconsideration-offered";
const PURSUED: &str = "work-pursued";
const DISMISSED: &str = "work-dismissed";
const ASSIGNED: &str = "expectation-assigned";
const REASSIGNED: &str = "work-reassigned";
const RETRIED: &str = "work-retried";
const PARKED: &str = "work-parked";
const EMPTY_RUN: &str = "empty-run";
const CHOICES: [&str; 3] = ["pursue", "defer", "dismiss"];

/// What the owner chose for each finding, checked against the decision that offered them.
pub(crate) struct Chosen {
    decision: Act,
    findings: Vec<String>,
    /// `(finding, choice)` in the order the decision offered them.
    selections: Vec<(String, String)>,
}

/// A recorded reconsideration, and what the owner chose to pursue.
pub(crate) struct Resolved {
    /// `_resolved(...)`: the answer's `reconsidered`.
    pub(crate) answer: Py,
    pub(crate) pursued: Vec<String>,
    pub(crate) repeat: bool,
}

fn worded(items: Vec<(&'static str, Py)>) -> Py {
    Py::Dict(
        items
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn error(words: &str) -> Py {
    worded(vec![("error", Py::str(words))])
}

fn selections_dict(selections: &[(String, String)]) -> Py {
    Py::Dict(
        selections
            .iter()
            .map(|(finding, choice)| (finding.clone(), Py::str(choice)))
            .collect(),
    )
}

/// `reconsideration_choices(cv, decision_exp, actor=..., chose=...)`. `Err` is Python's refusal
/// body. Reads only.
pub(crate) fn choices(
    rec: &mut Rec<'_, '_>,
    decision: &str,
    actor: &str,
    chose: &Py,
) -> R<Result<Chosen, Py>> {
    let exp = rec.act(Some(decision))?.filter(|a| a.is(EXPECTATION));
    let meta = match &exp {
        Some(exp) => exp.detail_get("reconsideration")?.cloned(),
        None => None,
    };
    let offered = match &exp {
        Some(exp) => {
            let mut offered = false;
            for offer in rec.children(&exp.id)? {
                if offer.is(OFFERED)
                    && offer
                        .detail_get("decision_expectation")?
                        .and_then(Py::as_str)
                        == Some(decision)
                {
                    offered = true;
                }
            }
            offered
        }
        None => false,
    };
    let (Some(exp), Some(meta), true) = (exp, meta.filter(Py::truthy), offered) else {
        return Ok(Err(worded(vec![
            (
                "error",
                Py::str("that is not a reconsideration decision Mentis offered"),
            ),
            ("expectation", Py::str(decision)),
        ])));
    };
    let owner = match exp.about_first()? {
        None | Some(Py::None) => None,
        Some(Py::Str(owner)) => Some(owner.clone()),
        Some(_) => return fwd("a decision asked of something that isn't a reference"),
    };
    if actor.is_empty() || owner.as_deref() != Some(actor) {
        return Ok(Err(worded(vec![
            (
                "error",
                Py::str("only the person this decision was asked of can make it"),
            ),
            ("expectation", Py::str(decision)),
            ("asked_of", Py::opt_str(owner.as_deref())),
        ])));
    }
    let Some(Py::List(items)) = meta.get("findings") else {
        return fwd("a reconsideration without a list of findings");
    };
    let mut findings = Vec::with_capacity(items.len());
    for item in items {
        let Some(finding) = item.as_str() else {
            return fwd("a finding that isn't a reference");
        };
        findings.push(finding.to_owned());
    }
    let options = match exp.detail_get("options")? {
        Some(Py::List(options)) => options.clone(),
        Some(v) if v.truthy() => return fwd("options Python reads its own way"),
        _ => Vec::new(),
    };
    let index = match chose.get("option") {
        Some(Py::Int(digits)) => digits.parse::<usize>().ok().filter(|i| *i < options.len()),
        _ => None,
    };
    let Some(index) = index else {
        return Ok(Err(error("that is not one of the options offered")));
    };
    let option = &options[index];
    if !option.is_dict() {
        return fwd("an option that isn't an object");
    }
    let given = if option.get("per_finding").is_some_and(Py::truthy) {
        chose.get("selections").cloned()
    } else {
        let given = option.get("selections").cloned().unwrap_or(Py::None);
        if let Some(said) = chose.get("selections")
            && *said != Py::None
            && !same(said, &given)
        {
            return Ok(Err(error("that option already says what it selects")));
        }
        Some(given)
    };
    let Some(Py::Dict(given)) = given else {
        return Ok(Err(error("deciding each finding names a choice for each")));
    };
    let stray: Vec<Py> = given
        .iter()
        .filter(|(finding, _)| !findings.contains(finding))
        .map(|(finding, _)| Py::str(finding))
        .collect();
    if !stray.is_empty() {
        return Ok(Err(worded(vec![
            ("error", Py::str("this decision did not offer those")),
            ("named", Py::List(stray)),
            ("offered", Py::List(findings.iter().map(Py::str).collect())),
        ])));
    }
    let wrong: Vec<(String, Py)> = given
        .iter()
        .filter(|(_, choice)| !choice.as_str().is_some_and(|c| CHOICES.contains(&c)))
        .cloned()
        .collect();
    if !wrong.is_empty() {
        return Ok(Err(worded(vec![
            (
                "error",
                Py::str("each finding is one of ['pursue', 'defer', 'dismiss']"),
            ),
            ("named", Py::Dict(wrong)),
        ])));
    }
    let selections = findings
        .iter()
        .map(|finding| {
            let choice = given
                .iter()
                .find(|(named, _)| named == finding)
                .and_then(|(_, choice)| choice.as_str())
                .unwrap_or("defer");
            (finding.clone(), choice.to_owned())
        })
        .collect();
    Ok(Ok(Chosen {
        decision: exp,
        findings,
        selections,
    }))
}

#[allow(clippy::too_many_arguments, reason = "the act's own columns")]
fn record(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    actor: &str,
    what: &str,
    on: &Act,
    caused_by: &str,
    about: Vec<Py>,
    because: String,
    detail: Py,
) -> R<String> {
    let id = (world.new_id)("opr");
    rec.tx.append_act(&ActRecord {
        id: id.clone(),
        at: world.now,
        actor: actor.into(),
        act: what.into(),
        conversation: on.conversation.clone(),
        turn: on.turn.clone(),
        because: Some(because),
        caused_by: Some(caused_by.into()),
        about: Some(Py::List(about)),
        detail: Some(detail),
        ..ActRecord::default()
    })?;
    Ok(id)
}

fn resolved(chosen: &Chosen, met: &str, repeat: bool) -> Resolved {
    let picked = |choice: &str| -> Vec<String> {
        chosen
            .selections
            .iter()
            .filter(|(_, one)| one == choice)
            .map(|(finding, _)| finding.clone())
            .collect()
    };
    let listed = |findings: &[String]| Py::List(findings.iter().map(Py::str).collect());
    let pursued = picked("pursue");
    let answer = dict([
        ("ok", Py::Bool(true)),
        ("decision", Py::str(&chosen.decision.id)),
        ("resolution", Py::str(met)),
        ("selections", selections_dict(&chosen.selections)),
        ("repeat", Py::Bool(repeat)),
        ("pursued", listed(&pursued)),
        ("deferred", listed(&picked("defer"))),
        ("dismissed", listed(&picked("dismiss"))),
    ]);
    Resolved {
        answer,
        pursued,
        repeat,
    }
}

/// `resolve_reconsideration_decision`: one `work-pursued` / `work-dismissed` per finding so chosen
/// and the decision's `expectation-met` carrying every selection, once. A retry is answered with
/// the first result and writes nothing; `Err` is Python's refusal body.
pub(crate) fn resolve(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    chosen: &Chosen,
    actor: &str,
    turn: &str,
) -> R<Result<Resolved, Py>> {
    rec.forget();
    let decision = chosen.decision.id.clone();
    let under = rec.children(&decision)?;
    let theirs = |a: &Act| a.is(MET) && a.actor.as_deref() == Some(actor);
    for a in &under {
        if theirs(a) && a.detail_get("withdrawn")?.is_some_and(Py::truthy) {
            return Ok(Err(worded(vec![
                ("error", Py::str("this decision was withdrawn")),
                ("expectation", Py::str(&decision)),
                ("withdrawn", Py::str(&a.id)),
            ])));
        }
    }
    for a in &under {
        if theirs(a)
            && let Some(decided) = a.detail_get("selections")?
        {
            if !same(decided, &selections_dict(&chosen.selections)) {
                return Ok(Err(worded(vec![
                    ("error", Py::str("this decision was already made otherwise")),
                    ("expectation", Py::str(&decision)),
                    ("decided", decided.clone()),
                ])));
            }
            return Ok(Ok(resolved(chosen, &a.id, true)));
        }
    }
    // One effect per finding, whichever decision asked about it.
    let mut before: Vec<(String, Py)> = Vec::new();
    for (finding, choice) in &chosen.selections {
        if choice == "defer" {
            continue;
        }
        let mut last = None;
        for a in rec.children(finding)? {
            if a.is(PURSUED) || a.is(DISMISSED) {
                last = Some(dict([
                    ("act", Py::str(&a.act)),
                    (
                        "decision",
                        a.detail_get("decision")?.cloned().unwrap_or(Py::None),
                    ),
                ]));
            }
        }
        if let Some(last) = last
            && !before.iter().any(|(held, _)| held == finding)
        {
            before.push((finding.clone(), last));
        }
    }
    if !before.is_empty() {
        return Ok(Err(worded(vec![
            (
                "error",
                Py::str("another decision already chose what to do with these findings"),
            ),
            ("expectation", Py::str(&decision)),
            ("decided", Py::Dict(before)),
        ])));
    }
    let originating = chosen
        .decision
        .detail_get("reconsideration")?
        .and_then(|meta| meta.get("originating_turn"))
        .cloned();
    let Some(originating) = originating else {
        return fwd("a reconsideration without the Turn it came from");
    };
    // A finding offered twice is one key of the selections.
    let mut written: Vec<&str> = Vec::new();
    for (finding, choice) in &chosen.selections {
        if choice == "defer" || written.contains(&finding.as_str()) {
            continue;
        }
        written.push(finding);
        let what = if choice == "pursue" {
            PURSUED
        } else {
            DISMISSED
        };
        record(
            rec,
            world,
            actor,
            what,
            &chosen.decision,
            finding,
            vec![Py::str(finding)],
            format!("the owner chose to {choice} it"),
            dict([
                ("decision", Py::str(&decision)),
                ("originating_turn", originating.clone()),
            ]),
        )?;
    }
    debug_assert_eq!(chosen.findings.len(), chosen.selections.len());
    let met = record(
        rec,
        world,
        actor,
        MET,
        &chosen.decision,
        &decision,
        vec![Py::str(turn)],
        "the owner chose what to do with each finding".into(),
        dict([("selections", selections_dict(&chosen.selections))]),
    )?;
    // A claim of met this decision was holding is reconciled again.
    rec.forget();
    crate::agent_post_reply::reconcile_answered(
        rec,
        Some(decision.clone()),
        None,
        world.now,
        &mut *world.new_id,
    )?;
    Ok(Ok(resolved(chosen, &met, false)))
}

/// What pursuing came to: `reconsidered.started`, and the dispatches to hand off once this is
/// durable.
pub(crate) struct Pursued {
    pub(crate) started: Vec<Py>,
    pub(crate) dispatch: Vec<(String, CallerSaid)>,
}

/// `pursue_chosen`: each finding the owner chose to pursue is assigned, where it stands, to the
/// carrier designated for requests addressed to nobody, and started. One somebody already carries
/// is left; with nobody designated it stays chosen and unassigned.
pub(crate) fn pursue(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    findings: &[String],
    by: &str,
    decision: &str,
) -> R<Pursued> {
    let mut started = Vec::new();
    let mut dispatch = Vec::new();
    rec.forget();
    let designated = intake::designated(rec)?;
    for finding in findings {
        rec.forget();
        let Some(exp) = rec.act(Some(finding))?.filter(|a| a.is(EXPECTATION)) else {
            return fwd("a pursued finding that isn't a request");
        };
        if assigned_carrier(rec, &exp)?.0.is_some() {
            continue;
        }
        let (designation, carrier, persona) = match &designated {
            Designated::Nobody { detail, .. } => {
                started.push(dict([
                    ("expectation", Py::str(finding)),
                    ("assigned", Py::Bool(false)),
                    ("why_not", Py::str(detail)),
                ]));
                continue;
            }
            Designated::Carries {
                designation,
                participant,
                persona,
            } => (designation, participant, persona),
        };
        let (Some(conversation), Some(_)) = (exp.conversation.as_deref(), exp.turn.as_deref())
        else {
            return fwd("a pursued finding recorded nowhere");
        };
        if !intake::takes_part(rec, carrier, conversation)? {
            rec.tx.ensure_writable(&[conversation])?;
            crate::agent_post::link(
                rec,
                world,
                carrier,
                conversation,
                "participates-in",
                "takes part",
                by,
                None,
            )?;
        }
        record(
            rec,
            world,
            by,
            ASSIGNED,
            &exp,
            finding,
            vec![Py::str(carrier)],
            "the owner chose to pursue this finding".into(),
            dict([
                ("designation", Py::str(designation)),
                ("persona", Py::str(persona)),
                ("chosen_in", Py::str(decision)),
            ]),
        )?;
        rec.forget();
        let work = crate::reconsider::words_of(rec, &exp)?;
        dispatch.push((
            finding.clone(),
            CallerSaid {
                because: Some("the owner chose to pursue this finding".into()),
                work: Some(work.unwrap_or_else(|| "the finding this Turn records".into())),
                question: None,
                deadline_s: None,
            },
        ));
        started.push(dict([
            ("expectation", Py::str(finding)),
            ("assigned", Py::Bool(true)),
            ("carrier", Py::str(carrier)),
        ]));
    }
    Ok(Pursued { started, dispatch })
}

/// `retry_if_chosen`: the owner's answer to an empty-run question starts the same request again
/// (option 0, `work-retried`) or records it parked (any other, `work-parked`). Any other question,
/// an answer by anybody but the person asked, or a question already acted on starts nothing.
/// `Err`: what `MC.accepted(cv, child)` raises other than `Refused` (a Magnet definition Python
/// calls unreadable, ...); it leaves the post's transaction, so nothing of the post stands.
pub(crate) fn retry(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    chose: &Py,
    by: &str,
    turn: &str,
) -> R<Result<Option<(String, CallerSaid)>, crate::message_context::Raised>> {
    if chose.get("withdraw").is_some_and(Py::truthy) {
        return Ok(Ok(None));
    }
    let Some(option) = chose.get("option").filter(|o| **o != Py::None) else {
        return Ok(Ok(None));
    };
    rec.forget();
    let named = chose.get("expectation").and_then(Py::as_str);
    let Some(asked) = rec.act(named)? else {
        return Ok(Ok(None));
    };
    if asked.detail_get("recovery")?.and_then(Py::as_str) != Some(EMPTY_RUN) {
        return Ok(Ok(None));
    }
    if crate::resumption::question_state(rec, &asked.id)?
        .of
        .as_deref()
        != Some(by)
    {
        return Ok(Ok(None));
    }
    let child = asked
        .detail_get("retry_of")?
        .and_then(Py::as_str)
        .map(str::to_owned);
    let Some(exp) = rec.act(child.as_deref())? else {
        return Ok(Ok(None));
    };
    let child = exp.id.clone();
    let under = rec.children(&child)?;
    for a in &under {
        if (a.is(RETRIED) || a.is(PARKED))
            && a.detail_get("asked")?.and_then(Py::as_str) == Some(asked.id.as_str())
        {
            return Ok(Ok(None));
        }
    }
    if *option != Py::int(0) {
        record(
            rec,
            world,
            by,
            PARKED,
            &exp,
            &child,
            vec![Py::str(&child)],
            "the owner chose to park it after its runs ended with nothing reported".into(),
            dict([("asked", Py::str(&asked.id)), ("reply", Py::str(turn))]),
        )?;
        return Ok(Ok(None));
    }
    // `MC.accepted(cv, child)` audits its refusal, and `except Refused: return []`: nothing starts.
    let accepted = match crate::message_context::accepted_or_raised(rec, Some(&child), None)? {
        Ok(accepted) => accepted,
        Err(raised) => return Ok(Err(raised)),
    };
    if let crate::message_context::Accepted::Refused(refused) = accepted {
        crate::turns::act_at(
            rec,
            world.now,
            &mut *world.new_id,
            &refused.actor,
            crate::message_context::AUDIT,
            refused.conversation.as_deref(),
            Some(&refused.turn),
            None,
            Py::str(&refused.error),
            Some(&child),
            Vec::new(),
            refused.detail.clone(),
        )?;
        return Ok(Ok(None));
    }
    let assigned = assigned_carrier(rec, &exp)?.0;
    let carrier = match asked.detail_get("carrier")? {
        Some(Py::Str(carrier)) if !carrier.is_empty() => {
            // The dispatch takes the carrier from the record.
            if assigned.as_deref() != Some(carrier.as_str()) {
                return fwd("a retry by a carrier the request no longer names");
            }
            Some(carrier.clone())
        }
        _ => assigned,
    };
    if carrier.filter(|c| !c.is_empty()).is_none() {
        return Ok(Ok(None));
    }
    // `recorded_requires` and `execution_scope(...)["constraints"]`.
    let mut requires: Vec<Py> = Vec::new();
    let mut needs = |value: Option<&Py>| -> R<()> {
        match value {
            None => {}
            Some(v) if !v.truthy() => {}
            Some(Py::List(items)) => {
                for item in items {
                    match item {
                        Py::Str(s) if !s.is_empty() => {
                            if !requires.contains(item) {
                                requires.push(item.clone());
                            }
                        }
                        v if !v.truthy() => {}
                        _ => return fwd("a requirement that isn't text"),
                    }
                }
            }
            Some(_) => return fwd("requirements that aren't a list"),
        }
        Ok(())
    };
    needs(exp.detail_get("requires")?)?;
    for a in &under {
        if a.is(REASSIGNED) {
            needs(a.detail_get("to_requires")?)?;
        }
    }
    let mut picked = None;
    for a in &under {
        if a.is(ASSIGNED) && a.detail_get("picked_up_under")?.is_some_and(Py::truthy) {
            picked = a.detail_get("constraints")?.cloned();
        }
    }
    let constraints = match picked.filter(Py::truthy) {
        Some(constraints) => Some(constraints),
        None => exp.detail_get("constraints")?.cloned().filter(Py::truthy),
    };
    if constraints.as_ref().is_some_and(|c| !c.is_dict()) {
        return fwd("constraints that aren't an object");
    }
    let said = |key: &str| {
        constraints
            .as_ref()
            .and_then(|c| c.get(key))
            .cloned()
            .unwrap_or(Py::None)
    };
    let act = record(
        rec,
        world,
        by,
        RETRIED,
        &exp,
        &child,
        vec![Py::str(&child)],
        "the owner chose to retry it after its runs ended with nothing reported".into(),
        dict([
            ("asked", Py::str(&asked.id)),
            ("reply", Py::str(turn)),
            ("to_requires", Py::List(requires)),
            ("model", said("model")),
            ("effort", said("effort")),
        ]),
    )?;
    let words = match exp.turn.as_deref() {
        Some(asked_on) => match rec.entry(asked_on)? {
            Some(entry) => crate::message_context::flow_words(entry.body.get("parts"))?,
            None => String::new(),
        },
        // `read([None])` finds nothing: no words.
        None => String::new(),
    };
    Ok(Ok(Some((
        child,
        CallerSaid {
            because: Some(format!("retried by the owner's choice {}", asked.id)),
            work: Some(format!(
                "The owner chose to retry this work ({act}) after its runs ended with nothing \
                 reported. Do the work as asked, and end your run with a written report.\n\n{words}"
            )),
            // Matched against the request's words, not the retry's preamble.
            question: Some(words).filter(|words| !words.is_empty()),
            deadline_s: None,
        },
    ))))
}
