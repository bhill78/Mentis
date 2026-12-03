//! The agent review-evidence write (`record_verdict`) on the M2 writer.
//!
//! The grant supplies the reviewer, execution, runtime, carried request and Conversation.  The
//! caller supplies only the verdict evidence.  The operation runs under `turns::job`, so authority
//! is checked at the worker door and the verdict plus its operation key commit in one transaction.

use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Act, Grant, R, Rec, py_repr, py_str, spelled_arg};
use crate::leases::{Answer, plain_refusal};
use crate::turns::{World, act, act_at};

const CAPABILITIES: [&str; 18] = [
    "build_ui",
    "call_mentis_tools",
    "deliver_at_start",
    "deliver_to_live",
    "discover",
    "drive_browser",
    "invoke_headless",
    "isolate_from_machine_config",
    "list_models",
    "observe_actual_effort",
    "observe_actual_model",
    "observe_capacity",
    "reach_local_models",
    "request_effort",
    "request_model",
    "resume",
    "session_identity",
    "write_unattended",
];

fn strip(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

fn lacks(args: &Py) -> R<Result<Vec<String>, Answer>> {
    let Some(given) = args.get("lacks") else {
        return Ok(Ok(Vec::new()));
    };
    if !given.truthy() {
        return Ok(Ok(Vec::new()));
    }
    let values: Vec<Py> = match given {
        Py::List(items) => items.clone(),
        // Python iterates a string one character at a time here.  Keep that odd compatibility
        // shape because it is cheap and makes the differential boundary exact.
        Py::Str(text) => text.chars().map(|c| Py::str(c.to_string())).collect(),
        // Iterating a dict yields its keys, in insertion order.
        Py::Dict(items) => items.iter().map(|(key, _)| Py::str(key)).collect(),
        _ => return crate::artifacts::fwd("`lacks` Python iterates in a shape Rust doesn't hold"),
    };
    let mut out = Vec::new();
    for value in values {
        let word = strip(&py_str(&value)?).to_owned();
        if !word.is_empty() && !out.contains(&word) {
            out.push(word);
        }
    }
    let unknown: Vec<String> = out
        .iter()
        .filter(|word| !CAPABILITIES.contains(&word.as_str()))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        let shown = py_repr(&Py::List(unknown.iter().map(Py::str).collect()))?;
        let known = py_repr(&Py::List(
            CAPABILITIES.iter().map(|name| Py::str(*name)).collect(),
        ))?;
        return Ok(Err(plain_refusal(format!(
            "{shown} name no capability any runtime can declare. Known: {known}"
        ))));
    }
    Ok(Ok(out))
}

fn one_line(value: Option<&Py>) -> R<String> {
    let text = match value {
        None | Some(Py::None) => String::new(),
        Some(value) if !value.truthy() => String::new(),
        Some(value) => py_str(value)?,
    };
    Ok(text
        .split(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(400)
        .collect())
}

/// The newest end of the run that made `claim` (its start before the claim, by execution).
pub(crate) fn run_end(rec: &mut Rec<'_, '_>, own: &[Act], claim: &Act) -> R<Option<Act>> {
    let Some(execution) = claim.execution.as_deref() else {
        return Ok(None);
    };
    let Some(start) = own
        .iter()
        .filter(|act| {
            act.is("execution-started")
                && act.execution.as_deref() == Some(execution)
                && act.seq < claim.seq
        })
        .max_by_key(|act| act.seq)
    else {
        return Ok(None);
    };
    Ok(rec
        .children(&start.id)?
        .into_iter()
        .filter(|act| {
            matches!(
                act.act.as_str(),
                "result-returned" | "result-recovered" | "delivery-failed"
            )
        })
        .max_by_key(|act| act.seq))
}

/// `completion.pending_claim`: the newest claim about `expectation` (of its own acts, `own`) when
/// it is a claim of met that reconciliation left pending, and nothing has moved the work on since
/// -- no `work-resumed` after it: a resumed run decides for itself. `None` when the work is met,
/// when its newest claim is not of met or was never held pending, or when it was resumed after.
/// The one reading of "a claim still pending" for every native reconciliation path.
pub(crate) fn pending_claim<'a>(own: &'a [Act], expectation: &str) -> R<Option<&'a Act>> {
    if own.iter().any(|act| act.is("expectation-met")) {
        return Ok(None);
    }
    let Some(claim) = own
        .iter()
        .filter(|act| act.is("outcome-claimed") && act.caused_by.as_deref() == Some(expectation))
        .max_by_key(|act| act.seq)
    else {
        return Ok(None);
    };
    if claim.detail_get("result")?.and_then(Py::as_str) != Some("met") {
        return Ok(None);
    }
    let held = own.iter().any(|act| {
        act.is("outcome-pending")
            && act.detail_get("claim").ok().flatten().and_then(Py::as_str) == Some(&claim.id)
    });
    if !held || own.iter().any(|act| act.is("work-resumed") && act.seq > claim.seq) {
        return Ok(None);
    }
    Ok(Some(claim))
}

/// `completion.reconcile_if_pending` for a path that cleared something the work waited on (an
/// owner's reply to a question it asked). A pending claim whose run recorded no end is Python's:
/// its rules also say the run has not ended, which the verdict path below never needs to.
pub(crate) fn reconcile_held(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<()> {
    let own = crate::outcomes::own_acts(rec, expectation)?;
    let Some(claim) = pending_claim(&own, expectation)? else {
        return Ok(());
    };
    if run_end(rec, &own, claim)?.is_none() {
        return crate::artifacts::fwd("a pending claim whose run recorded no end");
    }
    reconcile_if_pending(rec, expectation, &mut Clock { now, new_id })
}

/// What a reconciliation writes with: the clock and fresh ids.
struct Clock<'a> {
    now: f64,
    new_id: &'a mut dyn FnMut(&str) -> String,
}

/// `completion.reconcile_if_pending`, for one work item a pass verdict can clear.  The candidate
/// is scoped by `caused_by`; no unrelated history is read.  IDs and time come from this worker
/// call's world so differential tests and the operation key cover every write.
fn reconcile_if_pending(rec: &mut Rec<'_, '_>, expectation: &str, clock: &mut Clock<'_>) -> R<()> {
    let own = crate::outcomes::own_acts(rec, expectation)?;
    let Some(claim) = pending_claim(&own, expectation)?.cloned() else {
        return Ok(());
    };
    reconcile_met(rec, expectation, &own, &claim, clock)
}

/// `dispatch._reconcile_at_end`: a run has ended, so the newest claim about its request is
/// reconciled when that execution made it (a `respond` claim held because the run was still
/// going). Python asks this however the run ended: a failure keeps the claim pending, said why.
/// Only ever asked after the run's end is recorded; with none, nothing is written.
pub(crate) fn reconcile_at_end(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    execution: &str,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<()> {
    let own = crate::outcomes::own_acts(rec, expectation)?;
    let Some(claim) = own
        .iter()
        .filter(|act| act.is("outcome-claimed") && act.caused_by.as_deref() == Some(expectation))
        .max_by_key(|act| act.seq)
        .cloned()
    else {
        return Ok(());
    };
    if claim.execution.as_deref() != Some(execution)
        || claim.detail_get("result")?.and_then(Py::as_str) != Some("met")
        || own.iter().any(|act| act.is("expectation-met"))
    {
        return Ok(());
    }
    reconcile_met(rec, expectation, &own, &claim, &mut Clock { now, new_id })
}

/// `completion._reconcile_met` of a claim of met nothing has met yet: met where no rule holds it,
/// else pending, written only when the reasons differ from the last said.
fn reconcile_met(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    own: &[Act],
    claim: &Act,
    clock: &mut Clock<'_>,
) -> R<()> {
    let pending: Vec<&Act> = own
        .iter()
        .filter(|act| {
            act.is("outcome-pending")
                && act.detail_get("claim").ok().flatten().and_then(Py::as_str) == Some(&claim.id)
        })
        .collect();
    let Some(end) = run_end(rec, own, claim)? else {
        return Ok(());
    };
    let Some(exp) = rec.expectation(Some(expectation))? else {
        return Ok(());
    };
    let (reasons, notes) = crate::outcomes::native_reasons(rec, &exp, claim, &end)?;
    if reasons.is_empty() {
        let reply = claim
            .detail_get("reply_turn")?
            .and_then(Py::as_str)
            .map(str::to_owned);
        let results: Vec<String> = match claim.detail_get("results")? {
            None | Some(Py::None) => Vec::new(),
            Some(Py::List(items)) => items
                .iter()
                .filter_map(|item| {
                    item.as_str()
                        .filter(|item| !item.is_empty())
                        .map(str::to_owned)
                })
                .collect(),
            Some(_) => return crate::artifacts::fwd("a claim's results that aren't a list"),
        };
        let mut about: Vec<Py> = reply.iter().map(Py::str).collect();
        about.extend(results.iter().map(Py::str));
        if about.is_empty() {
            about.push(Py::str(&claim.id));
        }
        let mut detail = pyjson::dict([
            (
                "claimed_by",
                claim.detail_get("claimed_by")?.cloned().unwrap_or(Py::None),
            ),
            ("reconciled_from", Py::str(&claim.id)),
            ("reconciled_by", Py::str("mentis")),
            ("via", claim.detail_get("via")?.cloned().unwrap_or(Py::None)),
            (
                "result_kind",
                claim
                    .detail_get("result_kind")?
                    .cloned()
                    .unwrap_or(Py::None),
            ),
        ]);
        if !notes.is_empty() {
            detail.set("notes", Py::List(notes.iter().map(Py::str).collect()));
        }
        let because = {
            let from_detail = claim
                .detail_get("because")?
                .filter(|value| value.truthy())
                .or(claim.detail_get("summary")?.filter(|value| value.truthy()));
            let said = one_line(from_detail)?;
            if said.is_empty() {
                "claimed met and reconciled".to_owned()
            } else {
                said
            }
        };
        act_at(
            rec,
            clock.now,
            &mut *clock.new_id,
            claim.actor.as_deref().unwrap_or_default(),
            "expectation-met",
            claim.conversation.as_deref(),
            reply.as_deref(),
            Some((&claim.execution, &claim.runtime)),
            Py::str(because),
            Some(expectation),
            about,
            detail,
        )?;
        return Ok(());
    }
    if let Some(last) = pending.into_iter().max_by_key(|act| act.seq)
        && last.detail_get("reasons")? == Some(&Py::List(reasons.iter().map(Py::str).collect()))
    {
        return Ok(());
    }
    let mut detail = pyjson::dict([
        ("claim", Py::str(&claim.id)),
        ("reasons", Py::List(reasons.iter().map(Py::str).collect())),
    ]);
    if !notes.is_empty() {
        detail.set("notes", Py::List(notes.iter().map(Py::str).collect()));
    }
    act_at(
        rec,
        clock.now,
        &mut *clock.new_id,
        "mentis",
        "outcome-pending",
        claim.conversation.as_deref(),
        claim.detail_get("reply_turn")?.and_then(Py::as_str),
        None,
        Py::str(format!("claimed met; pending: {}", reasons[0])),
        Some(expectation),
        vec![Py::str(expectation), Py::str(&claim.id)],
        detail,
    )?;
    Ok(())
}

pub(crate) fn record_verdict(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let Some(parent) = grant
        .expectation
        .as_deref()
        .filter(|value| !value.is_empty())
    else {
        return Ok(plain_refusal(
            "this execution carries no expectation, so there is no review to record a verdict on"
                .into(),
        ));
    };
    let verdict = spelled_arg(args, "verdict")?.to_lowercase();
    if !matches!(verdict.as_str(), "pass" | "block" | "incomplete") {
        return Ok(plain_refusal("verdict is pass, block or incomplete".into()));
    }
    let summary = spelled_arg(args, "summary")?;
    if summary.is_empty() {
        return Ok(plain_refusal(
            "say in `summary` what the verdict rests on".into(),
        ));
    }
    let lacks = match lacks(args)? {
        Ok(lacks) => lacks,
        Err(refused) => return Ok(refused),
    };
    if !lacks.is_empty() && verdict != "incomplete" {
        return Ok(plain_refusal(
            "`lacks` goes with an incomplete verdict only".into(),
        ));
    }
    let commit = spelled_arg(args, "commit")?;
    let commit = if commit.is_empty() {
        Py::None
    } else {
        Py::str(&commit)
    };
    let actor = grant.participant.as_deref().unwrap_or_default();
    let causes = match mentis_ops::evidence::validated_causes(args.get("causes"), actor) {
        Ok(causes) => causes,
        Err(why) => return Ok(plain_refusal(why)),
    };
    let run = (&grant.execution, &grant.runtime);
    let because: String = summary.chars().take(400).collect();
    // Work reviewed by this request.  Read before appending, then forget the record memo before
    // reconciliation so the verdict just written is visible to `native_review_passed`.
    let review = rec.expectation(Some(parent))?;
    let is_review = if verdict == "pass" {
        match review.as_ref() {
            Some(review) => crate::outcomes::native_review_request(rec, review)?,
            None => false,
        }
    } else {
        false
    };
    let targets = if is_review {
        let review = review.as_ref().expect("checked");
        let mut targets = Vec::new();
        if let Some(target) = crate::outcomes::enclosing_work(rec, review)? {
            targets.push(target);
        }
        if let Some(target) = review
            .detail_get("repository")?
            .and_then(|repo| repo.get("review_of"))
            .and_then(Py::as_str)
            .filter(|target| !target.is_empty())
            .map(str::to_owned)
            && !targets.contains(&target)
        {
            targets.push(target);
        }
        targets
    } else {
        Vec::new()
    };
    let verdict_act = act(
        rec,
        world,
        actor,
        "review-verdict",
        grant.conversation.as_deref(),
        None,
        Some(run),
        Py::str(because),
        Some(parent),
        vec![Py::str(parent)],
        pyjson::dict([
            ("verdict", Py::str(&verdict)),
            ("commit", commit),
            ("lacks", Py::List(lacks.iter().map(Py::str).collect())),
            ("summary", Py::str(&summary)),
            ("runtime", Py::opt_str(grant.runtime.as_deref())),
            ("causes", causes),
        ]),
    )?;
    if !targets.is_empty() {
        rec.forget();
        for target in targets {
            let mut clock = Clock {
                now: world.now,
                new_id: &mut *world.new_id,
            };
            reconcile_if_pending(rec, &target, &mut clock)?;
            rec.forget();
        }
    }
    let note = if lacks.is_empty() {
        "recorded".to_owned()
    } else {
        format!(
            "recorded. When this run ends the review is sent once to a runtime that declares {}, if there is one",
            lacks.join(", ")
        )
    };
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("act", Py::str(verdict_act)),
            ("verdict", Py::str(verdict)),
            ("lacks", Py::List(lacks.iter().map(Py::str).collect())),
            ("note", Py::str(note)),
        ]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_are_the_agent_vocabulary() {
        assert_eq!(CAPABILITIES.len(), 18);
        assert!(CAPABILITIES.windows(2).all(|pair| pair[0] < pair[1]));
    }
}
