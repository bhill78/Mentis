//! Concrete production owner for the immediate native run-end boundary.
//!
//! A deliberate `respond` Turn wins. Otherwise a supplied non-empty native answer is posted by
//! the fallback transaction before the one end act is built. Failures never manufacture an
//! answer, but retain an already-committed deliberate answer on their evidence.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_ops::window::Window;
use mentis_record::Flow;
use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Appended, Writer};

use super::NativeOutcome;
use super::coordinator::EndBuilder;
use super::evidence::{Boundary, EndIdentity};
use super::reply::{NativeReply, ReplyIds};

const PENDING_PASS_LIMIT: usize = 100;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReconciledPending {
    /// The `expectation-met` acts written.
    pub met: Vec<String>,
    pub updated: Vec<String>,
    /// The requests those acts recorded met, in the same order: what waits on each is asked
    /// whether it resumes (`resumption::after_change`), because no run ended to ask it.
    pub met_requests: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Answered {
    turn: String,
    owner: &'static str,
    unclaimed: Option<Py>,
}

pub fn end_builder(
    writer: Writer,
    start: &ActRecord,
    continuity: Option<super::continuity::Decision>,
) -> Result<EndBuilder, String> {
    end_builder_after(writer, start, continuity, Vec::new(), None)
}

/// [`end_builder`], with the steps the dispatch timed after the start's instant
/// (`timing.steps`: composition and the payload) for the end act's `timing`, and the server's
/// Window, whose render engine checks the reply this boundary writes (`run_reply::check`; the
/// production owner always gives it).
pub fn end_builder_after(
    writer: Writer,
    start: &ActRecord,
    continuity: Option<super::continuity::Decision>,
    after_start_steps: Vec<(String, mentis_record::pyjson::Py)>,
    window: Option<Arc<Window>>,
) -> Result<EndBuilder, String> {
    let start = start.clone();
    let base_identity = EndIdentity::from_start(&start)?.with_after_start_steps(after_start_steps);
    Ok(Box::new(move |outcome| {
        // The outcome is back (`timing.ended`); the end act's own instant is taken after it.
        let ended = now();
        let boundary = Boundary {
            id: fresh("opr"),
            at: super::later(ended),
        };
        let answered = answer_for(&writer, &start)?;
        // A DECISION FORM THIS RUN ASKED WITH NO `on` GOES ON ITS ANSWER POST (P7), however the
        // run ended after answering.
        let unattached = answered.as_ref().and_then(|answered| {
            super::run_reply::attach_forms(&writer, &start, &answered.turn, now, fresh)
        });
        let identity = base_identity
            .clone()
            .with_ended_at(ended)
            .with_returned_artifacts(returned_artifacts_for(&writer, &start)?)
            .with_respond_unclaimed(
                answered
                    .as_ref()
                    .and_then(|answered| answered.unclaimed.clone()),
            );
        // NO REPLY IS POSTED for a run that did not report: it is not an answer.
        if !super::evidence::reported_done(outcome) {
            return match answered {
                Some(answered) => identity
                    .failed_answered(
                        after_writes(boundary),
                        answered.turn,
                        answered.owner,
                        outcome,
                        continuity.as_ref(),
                    )
                    .map(|end| with_unattached(end, unattached)),
                None => identity.failed(boundary, outcome, continuity.as_ref()),
            };
        }
        if let Some(answered) = answered {
            return identity
                .returned(
                    after_writes(boundary),
                    answered.turn,
                    answered.owner,
                    outcome,
                    continuity.as_ref(),
                )
                .map(|end| with_unattached(end, unattached));
        }
        let text = collected_text(outcome);
        let inspected = super::outcome::inspect(&text);
        let mut reply_text = inspected.text.clone();
        let mut appended = None;
        if let Some(claim) = inspected.claim.as_ref() {
            // `completion.with_rendering`: the run's text first, rstripped, then the claim's line.
            // Where the run's own words end is measured, not guessed (`said_span`).
            let run_said = if reply_text.trim().is_empty() {
                String::new()
            } else {
                reply_text.trim_end().to_owned()
            };
            // The claim's line names the participant by its alias (`cv.alias(participant)`).
            let who = alias_of(&writer, &start.actor)?;
            reply_text = if run_said.is_empty() {
                claim.rendered(&who)
            } else {
                format!("{run_said}\n\n{}", claim.rendered(&who))
            };
            appended = Some(super::reply::Appended {
                start: run_said.chars().count(),
                end: reply_text.chars().count(),
            });
        }
        if reply_text.trim().is_empty() {
            return identity.failed(boundary, outcome, continuity.as_ref());
        }
        let reply = NativeReply {
            writer: writer.clone(),
            start: start.clone(),
            ids: ReplyIds {
                turn: fresh("ent"),
                in_conversation: fresh("lnk"),
                replies_to: fresh("lnk"),
                said: fresh("opr"),
            },
            at: boundary.at,
            text: reply_text.clone(),
            written_by: wrote_it(&start),
            appended,
        }
        .commit()?;
        // WHAT IN IT WILL NOT RENDER, and the choice written in it asked: of the Turn just
        // written, before the act that records how the run ended.
        let rendering = window.as_ref().map(|window| {
            super::run_reply::check(&writer, window, &start, &reply.turn, &reply_text, now, fresh)
        });
        let unattached = super::run_reply::attach_forms(&writer, &start, &reply.turn, now, fresh);
        let mut returned = identity.returned(
            after_writes(boundary),
            reply.turn,
            "dispatch-completion",
            outcome,
            continuity.as_ref(),
        )?;
        if let Some(unclaimed) = inspected.unclaimed {
            returned
                .detail
                .as_mut()
                .expect("returned evidence has detail")
                .set(
                    "outcome_unclaimed",
                    pyjson::dict([
                        ("kind", Py::str(unclaimed.kind)),
                        ("why", Py::str(unclaimed.why)),
                    ]),
                );
        }
        if let Some(rendering) = rendering {
            returned
                .detail
                .as_mut()
                .expect("returned evidence has detail")
                .set("rendering", rendering);
        }
        Ok(with_unattached(returned, unattached))
    }))
}

/// The end act's instant, taken after whatever was written before it.
fn after_writes(mut boundary: Boundary) -> Boundary {
    boundary.at = super::later(boundary.at);
    boundary
}

/// `retained.update(_attach_answer_forms(..))`: a form that could not be put on the answer post
/// is said on the end act.
fn with_unattached(mut end: ActRecord, unattached: Option<Py>) -> ActRecord {
    if let (Some(unattached), Some(detail)) = (unattached, end.detail.as_mut()) {
        detail.set("pending_forms_unattached", unattached);
    }
    end
}

/// Commit the fallback answer's claim and immediate reconciliation after the exact run end. The
/// claim is never inferred from the end: only the checked terminal outcome block creates it.
pub fn claim_after_end(
    writer: &Writer,
    start: &ActRecord,
    end: &Appended,
) -> Result<Option<Appended>, String> {
    let run = start.id.clone();
    let end_id = end.id.clone();
    let actor = start.actor.clone();
    let conversation = start.conversation.clone().unwrap_or_default();
    let execution = start.execution.clone().unwrap_or_default();
    let runtime = start.runtime.clone().unwrap_or_default();
    let expectation = start.caused_by.clone().unwrap_or_default();
    writer
        .run(move |tx| {
            let mut raw = None;
            tx.query(
                "SELECT detail FROM operational WHERE id = ?1 AND act = 'result-returned' \
                 AND caused_by = ?2 AND execution = ?3 LIMIT 1",
                &[
                    mentis_record::Param::Text(&end_id),
                    mentis_record::Param::Text(&run),
                    mentis_record::Param::Text(&execution),
                ],
                &mut |row| {
                    let detail = row.value(0)?.text().and_then(mentis_record::pyjson::loads);
                    if detail
                        .as_ref()
                        .and_then(|detail| detail.get("response_owner"))
                        .and_then(Py::as_str)
                        == Some("dispatch-completion")
                    {
                        raw = detail
                            .as_ref()
                            .and_then(|detail| detail.get("collected_text"))
                            .and_then(Py::as_str)
                            .map(str::to_owned);
                    }
                    Ok(Flow::Stop)
                },
            )?;
            let Some(claim) = raw
                .as_deref()
                .and_then(|text| super::outcome::inspect(text).claim)
            else {
                return Ok(None);
            };
            let root = std::path::Path::new("");
            let mut rec = crate::artifacts::Rec::new(tx, root);
            let Some(exp) = rec.expectation(Some(&expectation)).map_err(write_stop)? else {
                return Err(mentis_record::write::WriteError::Refused {
                    detail: "the native claim's request is absent".into(),
                });
            };
            let Some(end) = rec.act(Some(&end_id)).map_err(write_stop)? else {
                return Err(mentis_record::write::WriteError::Refused {
                    detail: "the native claim's run end is absent".into(),
                });
            };
            if crate::outcomes::own_acts(&mut rec, &expectation)
                .map_err(write_stop)?
                .iter()
                .any(|act| {
                    act.is("outcome-claimed")
                        && act.execution.as_deref() == Some(&execution)
                        && act
                            .detail_get("reply_turn")
                            .ok()
                            .flatten()
                            .and_then(Py::as_str)
                            == end.turn.as_deref()
                })
            {
                return Ok(None);
            }
            let turn = end.turn.clone().unwrap_or_default();
            let now = now();
            let mut detail = claim.detail();
            let mut new_id = fresh;
            if let Some(approval) = claim.approval.as_ref() {
                let asking = crate::decisions::Asking {
                    request: &expectation,
                    actor: &actor,
                    execution: Some(&execution),
                    runtime: Some(&runtime),
                    reply_turn: Some(&turn),
                };
                let unclaimed = |why: &str, problems: Py| {
                    pyjson::dict([
                        ("kind", Py::str("bad-approval")),
                        ("why", Py::str(why)),
                        ("problems", problems),
                    ])
                };
                match crate::decisions::bind_approval(
                    &mut rec,
                    approval,
                    &asking,
                    now,
                    &mut new_id,
                ) {
                    Ok(Ok(bound)) => bound.keep(&mut detail),
                    Ok(Err(invalid)) => detail.set(
                        "outcome_unclaimed",
                        unclaimed(&invalid.why, invalid.problems),
                    ),
                    Err(crate::artifacts::Stop::Forward(why)) => detail.set(
                        "outcome_unclaimed",
                        unclaimed(why, Py::List(Vec::new())),
                    ),
                    Err(crate::artifacts::Stop::Write(error)) => return Err(error),
                }
                rec.forget();
            }
            if claim.result == "partly" {
                let continuation = continuation(&mut rec, &exp, claim.owner_wait.as_deref())
                    .map_err(write_stop)?;
                let recorded = continuation.get("recorded").is_some_and(Py::truthy);
                detail.set("continuation", continuation);
                detail.set("no_continuation", Py::Bool(!recorded));
            }
            detail.set("claimed_by", Py::str(&execution));
            detail.set("runtime", Py::str(&runtime));
            detail.set("participant", Py::str(&actor));
            detail.set("via", Py::str("reply"));
            detail.set("reply_turn", Py::str(&turn));
            let claim_id = fresh("opr");
            let appended = rec.tx.append_act(&ActRecord {
                id: claim_id.clone(),
                at: now,
                actor: actor.clone(),
                act: "outcome-claimed".into(),
                conversation: Some(conversation.clone()),
                turn: Some(turn.clone()),
                execution: Some(execution.clone()),
                runtime: Some(runtime.clone()),
                caused_by: Some(expectation.clone()),
                about: Some(Py::List(vec![Py::str(&expectation)])),
                because: Some(if claim.summary.is_empty() {
                    format!("claimed {}", claim.result)
                } else {
                    claim.summary.chars().take(400).collect()
                }),
                detail: Some(detail),
            })?;
            rec.forget();
            if claim.result == "met" {
                let already_met = crate::outcomes::own_acts(&mut rec, &expectation)
                    .map_err(write_stop)?
                    .iter()
                    .any(|act| act.is("expectation-met"));
                let claim_act = rec
                    .act(Some(&claim_id))
                    .map_err(write_stop)?
                    .expect("the claim was just appended");
                let (reasons, notes) =
                    crate::outcomes::native_reasons(&mut rec, &exp, &claim_act, &end)
                        .map_err(write_stop)?;
                if already_met {
                    return Ok(Some(appended));
                }
                if reasons.is_empty() {
                    rec.tx.append_act(&ActRecord {
                        id: fresh("opr"),
                        at: now,
                        actor,
                        act: "expectation-met".into(),
                        conversation: Some(conversation),
                        turn: Some(turn.clone()),
                        execution: Some(execution.clone()),
                        runtime: Some(runtime),
                        caused_by: Some(expectation),
                        about: Some(Py::List(vec![Py::str(&turn)])),
                        because: Some(if claim.summary.is_empty() {
                            "claimed met and reconciled".into()
                        } else {
                            claim.summary.chars().take(400).collect()
                        }),
                        detail: Some(met_detail(
                            Py::str(&execution),
                            &claim_id,
                            "reply",
                            result_kind_of(&claim_act).map_err(write_stop)?,
                            &notes,
                        )),
                    })?;
                } else {
                    rec.tx.append_act(&ActRecord {
                        id: fresh("opr"),
                        at: now,
                        actor: "mentis".into(),
                        act: crate::outcomes::PENDING.into(),
                        conversation: Some(conversation),
                        turn: Some(turn),
                        caused_by: Some(expectation.clone()),
                        about: Some(Py::List(vec![Py::str(expectation), Py::str(&claim_id)])),
                        because: Some(format!("claimed met; pending: {}", reasons[0])),
                        detail: Some(pyjson::dict([
                            ("claim", Py::str(claim_id)),
                            ("reasons", Py::List(reasons.iter().map(Py::str).collect())),
                            ("notes", Py::List(notes.iter().map(Py::str).collect())),
                        ])),
                        ..ActRecord::default()
                    })?;
                }
            }
            Ok(Some(appended))
        })
        .map_err(|error| format!("the native outcome claim was not committed: {error}"))
}

/// `completion.reconcile_held_by(cleared)`, asked when the run of `cleared` has ended: a claim of
/// met it was holding pending -- of the work it was asked or delegated under, and of every work
/// that declared it waits on it -- is reconciled again, before resumption is asked, so work met
/// now is not run again. Each candidate in its own transaction: one this does not read writes
/// nothing of itself and holds up no other. Answers what was left unread.
pub fn reconcile_held_by(writer: &Writer, cleared: &str) -> Result<Vec<String>, String> {
    reconcile_held_by_with(writer, cleared, &mut now, &mut fresh)
}

/// [`reconcile_held_by`] with the caller's clock and fresh ids, as the oracle pins them.
pub fn reconcile_held_by_with(
    writer: &Writer,
    cleared: &str,
    clock: &mut dyn FnMut() -> f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> Result<Vec<String>, String> {
    if cleared.is_empty() {
        return Ok(Vec::new());
    }
    let asked = cleared.to_owned();
    let targets = writer
        .run(move |tx| {
            let root = std::path::Path::new("");
            let mut rec = crate::artifacts::Rec::new(tx, root);
            let mut targets = Vec::new();
            if let Some(act) = rec.act(Some(&asked)).map_err(write_stop)? {
                targets.extend(
                    crate::outcomes::enclosing_work(&mut rec, &act).map_err(write_stop)?,
                );
            }
            // Who awaits it, where that can be read: what encloses it is reconciled anyway.
            if let Ok(waiting) = crate::agent_post_reply::awaited_by(&mut rec, &asked) {
                targets.extend(waiting);
            }
            let mut once: Vec<String> = Vec::new();
            for target in targets {
                if !once.contains(&target) {
                    once.push(target);
                }
            }
            Ok(once)
        })
        .map_err(|error| format!("what the run's end was holding was not read: {error}"))?;
    let mut unread = Vec::new();
    for target in targets {
        // Ids and the clock are drawn before the job, which owns what it uses: a
        // reconciliation writes at most one act.
        let id = new_id("opr");
        let at = clock();
        let held = target.clone();
        let done = writer.run(move |tx| {
            let root = std::path::Path::new("");
            let mut rec = crate::artifacts::Rec::new(tx, root);
            let mut next = |_: &str| id.clone();
            crate::review_writes::reconcile_held(&mut rec, &held, at, &mut next)
                .map_err(write_stop)
        });
        if let Err(error) = done {
            unread.push(format!("{target}: {error}"));
        }
    }
    Ok(unread)
}

/// The claim a native run made through `respond`, reconciled now that the run has ended, however
/// it ended (`dispatch._reconcile_at_end`). A shape the reconciliation does not read writes
/// nothing and is reported.
pub fn reconcile_at_end(writer: &Writer, start: &ActRecord) -> Result<(), String> {
    let expectation = start.caused_by.clone().unwrap_or_default();
    let execution = start.execution.clone().unwrap_or_default();
    if expectation.is_empty() || execution.is_empty() {
        return Ok(());
    }
    reconcile_at_end_with(writer, expectation, execution, now(), fresh)
}

/// [`reconcile_at_end`] with the caller's clock and fresh ids, as the oracle pins them.
pub fn reconcile_at_end_with(
    writer: &Writer,
    expectation: String,
    execution: String,
    at: f64,
    mut new_id: impl FnMut(&str) -> String + Send + 'static,
) -> Result<(), String> {
    writer
        .run(move |tx| {
            let root = std::path::Path::new("");
            let mut rec = crate::artifacts::Rec::new(tx, root);
            crate::review_writes::reconcile_at_end(
                &mut rec,
                &expectation,
                &execution,
                at,
                &mut new_id,
            )
            .map_err(write_stop)
        })
        .map_err(|error| format!("the run's claim was not reconciled at its end: {error}"))
}

/// Re-evaluate native pending claims after record facts change. Candidates are read newest-first in
/// bounded pages, without letting a page of already-settled or unchanged claims starve older work.
/// The claim, request, exact run and end are all reopened inside the writer transaction; a review
/// verdict or owner answer cannot race between the decision and its durable consequence.
pub fn reconcile_pending(writer: &Writer) -> Result<ReconciledPending, String> {
    writer
        .run(move |tx| {
            let mut candidates = Vec::new();
            let mut before = i64::MAX;
            loop {
                let mut page = 0usize;
                let mut oldest = before;
                tx.query(
                    "SELECT seq, caused_by, detail FROM operational \
                     WHERE act = 'outcome-pending' AND seq < ?1 \
                     ORDER BY seq DESC LIMIT 100",
                    &[mentis_record::Param::Integer(before)],
                    &mut |row| {
                        let seq = row.value(0)?.integer().unwrap_or(0);
                        oldest = oldest.min(seq);
                        page += 1;
                        let expectation = row.value(1)?.text().map(str::to_owned);
                        let claim = row
                            .value(2)?
                            .text()
                            .and_then(pyjson::loads)
                            .as_ref()
                            .and_then(|detail| detail.get("claim"))
                            .and_then(Py::as_str)
                            .map(str::to_owned);
                        if let (Some(expectation), Some(claim)) = (expectation, claim)
                            && !candidates.iter().any(|(held_exp, held_claim)| {
                                held_exp == &expectation && held_claim == &claim
                            })
                        {
                            candidates.push((expectation, claim));
                        }
                        Ok(Flow::Continue)
                    },
                )?;
                if page < PENDING_PASS_LIMIT || oldest >= before {
                    break;
                }
                before = oldest;
            }
            let root = std::path::Path::new("");
            let mut rec = crate::artifacts::Rec::new(tx, root);
            let mut result = ReconciledPending::default();
            for (expectation, claim_id) in candidates {
                let Some(exp) = rec.expectation(Some(&expectation)).map_err(write_stop)? else {
                    continue;
                };
                let own = crate::outcomes::own_acts(&mut rec, &expectation).map_err(write_stop)?;
                // Only the expectation's newest claim, still pending and not resumed since: a
                // resumed run decides for itself (`completion.pending_claim`).
                let Some(claim) = crate::review_writes::pending_claim(&own, &expectation)
                    .map_err(write_stop)?
                    .filter(|newest| newest.id == claim_id)
                    .cloned()
                else {
                    continue;
                };
                let Some(end) =
                    crate::review_writes::run_end(&mut rec, &own, &claim).map_err(write_stop)?
                else {
                    continue;
                };
                if end
                    .detail_get("response_owner")
                    .map_err(write_stop)?
                    .and_then(Py::as_str)
                    != Some("dispatch-completion")
                {
                    continue;
                }
                let (reasons, notes) =
                    crate::outcomes::native_reasons(&mut rec, &exp, &claim, &end)
                        .map_err(write_stop)?;
                if reasons.is_empty() {
                    let id = fresh("opr");
                    rec.tx.append_act(&ActRecord {
                        id: id.clone(),
                        at: now(),
                        actor: claim.actor.clone().unwrap_or_else(|| "mentis".into()),
                        act: "expectation-met".into(),
                        conversation: claim.conversation.clone(),
                        turn: claim
                            .detail_get("reply_turn")
                            .map_err(write_stop)?
                            .and_then(Py::as_str)
                            .map(str::to_owned),
                        execution: claim.execution.clone(),
                        runtime: claim.runtime.clone(),
                        caused_by: Some(expectation.clone()),
                        about: Some(Py::List(vec![Py::str(&claim_id)])),
                        because: Some(
                            claim
                                .because
                                .clone()
                                .unwrap_or_else(|| "claimed met and reconciled".into())
                                .chars()
                                .take(400)
                                .collect(),
                        ),
                        detail: Some(met_detail(
                            Py::opt_str(claim.execution.as_deref()),
                            &claim_id,
                            "pending-reconciliation",
                            result_kind_of(&claim).map_err(write_stop)?,
                            &notes,
                        )),
                    })?;
                    result.met.push(id);
                    result.met_requests.push(expectation.clone());
                    rec.forget();
                    continue;
                }
                let latest = own
                    .iter()
                    .filter(|act| {
                        act.is("outcome-pending")
                            && act.detail_get("claim").ok().flatten().and_then(Py::as_str)
                                == Some(&claim_id)
                    })
                    .max_by_key(|act| act.seq);
                let unchanged = latest
                    .and_then(|act| act.detail_get("reasons").ok().flatten())
                    .is_some_and(|held| {
                        held == &Py::List(reasons.iter().map(Py::str).collect::<Vec<_>>())
                    });
                if unchanged {
                    continue;
                }
                let id = fresh("opr");
                rec.tx.append_act(&ActRecord {
                    id: id.clone(),
                    at: now(),
                    actor: "mentis".into(),
                    act: crate::outcomes::PENDING.into(),
                    conversation: claim.conversation.clone(),
                    turn: claim
                        .detail_get("reply_turn")
                        .map_err(write_stop)?
                        .and_then(Py::as_str)
                        .map(str::to_owned),
                    caused_by: Some(expectation),
                    about: Some(Py::List(vec![Py::str(&claim_id)])),
                    because: Some(format!("claimed met; pending: {}", reasons[0])),
                    detail: Some(pyjson::dict([
                        ("claim", Py::str(claim_id)),
                        ("reasons", Py::List(reasons.iter().map(Py::str).collect())),
                        ("notes", Py::List(notes.iter().map(Py::str).collect())),
                    ])),
                    ..ActRecord::default()
                })?;
                result.updated.push(id);
                rec.forget();
            }
            Ok(result)
        })
        .map_err(|error| format!("native pending completion reconciliation failed: {error}"))
}

/// `completion.pending_claim`: the id of `expectation`'s claim of met that reconciliation still
/// holds pending (its newest claim, not met since, not resumed since), else `None`. The reading
/// every native reconciliation path applies before it writes.
pub fn pending_claim(writer: &Writer, expectation: &str) -> Result<Option<String>, String> {
    let expectation = expectation.to_owned();
    writer
        .run(move |tx| {
            let mut rec = crate::artifacts::Rec::new(tx, std::path::Path::new(""));
            let own = crate::outcomes::own_acts(&mut rec, &expectation).map_err(write_stop)?;
            Ok(crate::review_writes::pending_claim(&own, &expectation)
                .map_err(write_stop)?
                .map(|claim| claim.id.clone()))
        })
        .map_err(|error| format!("the pending claim was not read: {error}"))
}

fn write_stop(stop: crate::artifacts::Stop) -> mentis_record::write::WriteError {
    match stop {
        crate::artifacts::Stop::Write(error) => error,
        crate::artifacts::Stop::Forward(detail) => mentis_record::write::WriteError::Refused {
            detail: format!("native completion could not read {detail}"),
        },
    }
}

fn continuation(
    rec: &mut crate::artifacts::Rec<'_, '_>,
    exp: &crate::artifacts::Act,
    owner_wait: Option<&str>,
) -> crate::artifacts::R<Py> {
    let mut sources = Vec::new();
    let own = crate::outcomes::own_acts(rec, &exp.id)?;
    let resumed_at = own
        .iter()
        .filter(|act| act.is("work-resumed"))
        .map(|act| act.seq)
        .max()
        .unwrap_or(-1);
    let mut handed_reports = Vec::new();
    for resumed in own.iter().filter(|act| act.is("work-resumed")) {
        if let Some(Py::List(reports)) = resumed.detail_get("detached_reports")? {
            for report in reports {
                if let Some(id) = report
                    .get("report")
                    .and_then(|report| report.get("id"))
                    .and_then(Py::as_str)
                {
                    handed_reports.push(id.to_owned());
                }
            }
        }
    }
    for child in rec.children(&exp.id)? {
        if child.is("expectation-recorded") {
            let kind = child.detail_get("expects")?.and_then(Py::as_str);
            if matches!(kind, Some("decision" | "input")) && !completion_answered(rec, &child.id)? {
                sources.push(pyjson::dict([
                    ("kind", Py::str(kind.unwrap())),
                    ("ref", Py::str(&child.id)),
                ]));
            } else if child.detail_get("returns_to")?.is_some_and(Py::truthy) {
                let (state, ended_at) = completion_child_state(rec, &child.id)?;
                if matches!(state.as_str(), "running" | "not-ended")
                    || (state == "returned"
                        && child
                            .detail_get("resume_on_return")?
                            .is_some_and(Py::truthy)
                        && ended_at > resumed_at)
                {
                    sources.push(pyjson::dict([
                        ("kind", Py::str("child")),
                        ("ref", Py::str(&child.id)),
                    ]));
                }
            }
        } else if child.is("work-awaited")
            && let Some(work) = child.about_first()?.and_then(Py::as_str)
            && matches!(
                completion_child_state(rec, work)?.0.as_str(),
                "running" | "not-ended"
            )
        {
            sources.push(pyjson::dict([
                ("kind", Py::str("work")),
                ("ref", Py::str(work)),
            ]));
        } else if child.is("detached-armed") {
            let operation = child
                .detail_get("operation")?
                .and_then(Py::as_str)
                .unwrap_or(&child.id);
            let report = own
                .iter()
                .rev()
                .find(|act| {
                    act.is("detached-reported")
                        && act
                            .detail_get("operation")
                            .ok()
                            .flatten()
                            .and_then(Py::as_str)
                            == Some(operation)
                })
                .map(|act| act.id.clone());
            if report
                .as_ref()
                .is_none_or(|report| !handed_reports.contains(report))
            {
                sources.push(pyjson::dict([
                    ("kind", Py::str("detached")),
                    ("ref", Py::str(operation)),
                ]));
            }
        }
    }
    if let Some(action) = owner_wait.filter(|action| !action.is_empty()) {
        sources.push(pyjson::dict([
            ("kind", Py::str("owner-wait")),
            ("action", Py::str(action)),
            ("automatic", Py::Bool(false)),
        ]));
    }
    Ok(pyjson::dict([
        ("recorded", Py::Bool(!sources.is_empty())),
        ("sources", Py::List(sources)),
    ]))
}

fn completion_answered(
    rec: &mut crate::artifacts::Rec<'_, '_>,
    expectation: &str,
) -> crate::artifacts::R<bool> {
    Ok(crate::outcomes::own_acts(rec, expectation)?
        .iter()
        .any(|act| {
            matches!(
                act.act.as_str(),
                "decision-answered"
                    | "input-provided"
                    | "expectation-met"
                    | "expectation-withdrawn"
            )
        }))
}

fn completion_child_state(
    rec: &mut crate::artifacts::Rec<'_, '_>,
    expectation: &str,
) -> crate::artifacts::R<(String, i64)> {
    let own = crate::outcomes::own_acts(rec, expectation)?;
    let latest_start = own
        .iter()
        .filter(|act| act.is("execution-started"))
        .map(|act| act.seq)
        .max();
    let latest_end = own
        .iter()
        .filter(|act| {
            matches!(
                act.act.as_str(),
                "result-returned" | "result-recovered" | "delivery-failed"
            )
        })
        .max_by_key(|act| act.seq);
    Ok(match (latest_start, latest_end) {
        (Some(start), Some(end)) if end.seq >= start => (
            if end.is("result-returned") {
                "returned"
            } else if end.is("result-recovered") {
                "recovered"
            } else {
                "failed"
            }
            .into(),
            end.seq,
        ),
        (Some(_), _) => ("running".into(), -1),
        (None, _) => ("not-ended".into(), -1),
    })
}

fn answer_for(writer: &Writer, start: &ActRecord) -> Result<Option<Answered>, String> {
    let run = start.id.clone();
    let execution = start.execution.clone().unwrap_or_default();
    let request = start.caused_by.clone().unwrap_or_default();
    let request_turn = start.turn.clone().unwrap_or_default();
    writer
        .run(move |tx| {
            let mut answer = None;
            tx.query(
                "SELECT a.turn, a.detail FROM operational a JOIN operational s ON s.id = ?1 \
                 WHERE s.act = 'execution-started' AND a.seq > s.seq \
                 AND a.act = 'turn-said' AND a.execution = ?2 AND a.caused_by = ?3 \
                 AND json_extract(a.detail, '$.run') = ?1 \
                 AND json_extract(a.detail, '$.answers_request') = ?3 \
                 AND json_extract(a.detail, '$.answers_turn') = ?4 \
                 ORDER BY a.seq LIMIT 1",
                &[
                    mentis_record::Param::Text(&run),
                    mentis_record::Param::Text(&execution),
                    mentis_record::Param::Text(&request),
                    mentis_record::Param::Text(&request_turn),
                ],
                &mut |row| {
                    let unclaimed = row
                        .value(1)?
                        .text()
                        .and_then(pyjson::loads)
                        .as_ref()
                        .and_then(|detail| detail.get("outcome_unclaimed"))
                        .filter(|value| matches!(value, Py::Dict(_)))
                        .cloned();
                    answer = row
                        .value(0)?
                        .text()
                        .filter(|turn| !turn.is_empty())
                        .map(|turn| Answered {
                            turn: turn.to_owned(),
                            owner: "respond",
                            unclaimed,
                        });
                    Ok(Flow::Stop)
                },
            )?;
            Ok(answer)
        })
        .map_err(|error| format!("the native answer owner could not be read: {error}"))
}

fn returned_artifacts_for(writer: &Writer, start: &ActRecord) -> Result<Vec<String>, String> {
    let run = start.id.clone();
    let execution = start.execution.clone().unwrap_or_default();
    let request = start.caused_by.clone().unwrap_or_default();
    writer
        .run(move |tx| {
            let mut returned = Vec::new();
            tx.query(
                "SELECT a.about FROM operational a JOIN operational s ON s.id = ?1 \
                 WHERE s.act = 'execution-started' AND a.seq > s.seq \
                 AND a.act = 'artifact-returned' AND a.execution = ?2 AND a.caused_by = ?3 \
                 ORDER BY a.seq",
                &[
                    mentis_record::Param::Text(&run),
                    mentis_record::Param::Text(&execution),
                    mentis_record::Param::Text(&request),
                ],
                &mut |row| {
                    if let Some(Py::List(items)) = row.value(0)?.text().and_then(pyjson::loads)
                        && let Some(first) = items.first().and_then(Py::as_str)
                        && !first.is_empty()
                    {
                        returned.push(first.to_owned());
                    }
                    Ok(Flow::Continue)
                },
            )?;
            Ok(returned)
        })
        .map_err(|error| format!("the native returned artifacts could not be read: {error}"))
}

fn collected_text(outcome: &NativeOutcome) -> String {
    super::evidence::collected_text(outcome)
}

/// What typed the reply, as Python's `_wrote_it(instance)` says it: the runtime that ran and the
/// first eight characters of the instance's session reference where the instance held one when
/// the reply was written, else of its instance id. A native instance is always fresh (it holds
/// no earlier session when its reply is written), so that is its execution id.
fn wrote_it(start: &ActRecord) -> String {
    let runtime = start.runtime.as_deref().unwrap_or("runtime");
    let tail: String = start
        .execution
        .as_deref()
        .unwrap_or_default()
        .chars()
        .take(8)
        .collect();
    format!("{runtime}/{tail}")
}

fn alias_of(writer: &Writer, participant: &str) -> Result<String, String> {
    let participant = participant.to_owned();
    writer
        .run(move |tx| {
            let mut rec = crate::artifacts::Rec::new(tx, std::path::Path::new(""));
            crate::contribute::alias(&mut rec, &participant).map_err(write_stop)
        })
        .map_err(|error| format!("the participant's alias could not be read: {error}"))
}

fn fresh(prefix: &str) -> String {
    let uuid =
        crate::session_grant::uuid4().unwrap_or_else(|_| format!("{:032x}", now().to_bits()));
    format!("{prefix}-{}", uuid.replace('-', ""))
}

/// `expectation-met` as `operational.completion.reconcile` writes it: `result_kind` always (what
/// the claim's operation said, else null) and `notes` only when there are any.
fn met_detail(claimed_by: Py, claim: &str, via: &str, result_kind: Py, notes: &[String]) -> Py {
    let mut detail = pyjson::dict([
        ("claimed_by", claimed_by),
        ("reconciled_from", Py::str(claim)),
        ("reconciled_by", Py::str("mentis")),
        ("via", Py::str(via)),
        ("result_kind", result_kind),
    ]);
    if !notes.is_empty() {
        detail.set("notes", Py::List(notes.iter().map(Py::str).collect()));
    }
    detail
}

fn result_kind_of(claim: &crate::artifacts::Act) -> crate::artifacts::R<Py> {
    Ok(claim
        .detail_get("result_kind")?
        .cloned()
        .unwrap_or(Py::None))
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}
