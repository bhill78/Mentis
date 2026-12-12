//! Part (c) of native coordination: the bounded Work liveness supervisor (owner direction
//! 2026-12-03 15:00, which authorized it as designed in the lane's `DESIGN-c-d.md`; bounds in
//! `docs/background-work.md`).
//!
//! One PASS reads the record for work that has stopped moving with nobody asked, and for each
//! either continues it once, where the record already says it may go on without a decision, or
//! puts one question to whoever can decide -- the Work's coordinator before the owner. It decides
//! nothing itself and never reasons about the work.
//!
//! What starts a pass: the server starting to serve a Brain (once, after held starts are released
//! and delegations recovered), then one pass every [`PASS_EVERY_S`] on one thread that ends with
//! the process; or the owner (`POST /api/supervision`, one pass now). The owner turns it off and
//! on with the same route (`supervision-set`); off, a pass reads that one act and nothing else.
//!
//! Per pass: every run this process says it still holds is checked by its indexed start id, then
//! the newest [`READ_MOST`] requests recorded in the last [`WINDOW_S`] are read. At most
//! [`ACT_MOST`] acts are taken in all, at most one per request. A request is a candidate only when
//! it is not met, withdrawn, owner-stopped, suspended on a dependency (that is released by the
//! dependency's own record) or waiting on a question, and one of:
//! - its run is ABANDONED: the record says it is going, but no run of it is held by this process
//!   and it started before this process did, so the process that held it has ended;
//! - its last run ended `interrupted`, or failed on capacity, more than [`QUIET_S`] ago, with
//!   nothing recorded since;
//! - it was resumed more than [`QUIET_S`] ago and no run of it started since.
//!
//! What it may do: record the abandoned run's end (`delivery-failed`, `terminal: interrupted`), and
//! continue the work through the one native dispatch door, at most [`RELAUNCH_ATTEMPTS`] times per
//! request over all passes and server starts (counted from the record: `work-supervised` acts).
//! After that, or when it may not continue, one question per stall: a request of the coordinator
//! (an agent's is dispatched; a person's is in what they carry, Needs You) or else the owner.
//!
//! Work somebody already went on with is not continued again (`succession`): when a later
//! continuation took it over the pass records that it left it (`left`), and while one that may be
//! doing it is still going it waits. When such a continuation ended and the record does not say
//! whether it did this work, the pass asks rather than run the work twice. A pass first lapses the
//! system's own earlier questions whose premise has ended; that closes no work and spends none of
//! its acts.
//!
//! What it may not: decide scope, change a Workflow, grants or coordination, override an
//! owner's Stop, touch met, withdrawn, suspended or asking work, or act outside the window.

use std::collections::HashMap;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::Writer;
use mentis_record::Flow;

use crate::artifacts::{Act, R, Rec};
use crate::succession::Succession;
use crate::turns::act_at;

pub const PASS_EVERY_S: f64 = 900.0;
pub const WINDOW_S: f64 = 72.0 * 3600.0;
pub const READ_MOST: usize = 200;
pub const ACT_MOST: usize = 5;
pub const QUIET_S: f64 = 1800.0;
/// A process-owned run with no runtime event for this long is stale. It is reported and cancelled
/// instead of being counted as live forever (a stale run once held a production drain open).
pub const HELD_STALE_S: f64 = 1800.0;
/// Learning evaluations are small, bounded readings. An idle one must not linger as running work.
pub const LEARNING_STALE_S: f64 = 300.0;
pub const RELAUNCH_ATTEMPTS: usize = 2;
/// Candidates read per writer transaction, so a pass never holds the writer long.
const CHUNK: usize = 20;

pub const SUPERVISED: &str = "work-supervised";
pub const SETTING: &str = "supervision-set";
const SYSTEM: &str = "mentis";
const STARTED: &str = "execution-started";
const FAILED: &str = "delivery-failed";
const RESUMED: &str = "work-resumed";
const CONTINUED: &str = crate::dependency::CONTINUED;
const RUN_ENDS: [&str; 3] = ["result-returned", FAILED, "result-recovered"];

/// The newest requests, by the act index (`idx_operational_act`), at most [`READ_MOST`].
pub const RECENT: &str = "SELECT id, at FROM operational WHERE act = 'expectation-recorded' \
     ORDER BY seq DESC LIMIT 200";
/// The newest words on supervision; the owner's newest of them counts (only the owner route writes
/// it; an act by anyone else is passed over).
pub const SETTING_NOW: &str = "SELECT detail, actor FROM operational WHERE act = 'supervision-set' \
     ORDER BY seq DESC LIMIT 20";
pub const STATEMENTS: [&str; 2] = [RECENT, SETTING_NOW];

/// What one pass did, for the door to start once it is durable.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pass {
    pub enabled: bool,
    pub read: usize,
    /// Acts written (ends recorded, continuations, questions), at most [`ACT_MOST`] decisions.
    pub acted: usize,
    /// (request, its `work-resumed` to consume if any, why): continue it.
    pub relaunch: Vec<(String, Option<String>, String)>,
    /// (request, why): a question put to an agent coordinator, to dispatch.
    pub dispatch: Vec<(String, String)>,
    /// Process-owned run starts whose runtime feed went stale. The caller cancels them only after
    /// the Activity / Needs You record above has committed.
    pub cancel: Vec<String>,
    /// The system's own open questions closed because what they asked about is no longer so.
    pub lapsed: usize,
}

/// What the front knows about one run this process still owns.
#[derive(Clone, Debug, PartialEq)]
pub struct HeldRun {
    /// The durable `execution-started` act id.
    pub start: String,
    /// Its latest runtime event, or the run's open time until the first event arrives.
    pub last_event_at: f64,
}

/// Whether the owner has turned supervision off.
fn enabled(tx: &mut mentis_record::write::Txn<'_>) -> Result<bool, mentis_record::write::WriteError> {
    let mut said: Vec<(Option<Py>, String)> = Vec::new();
    tx.query(SETTING_NOW, &[], &mut |row| {
        let detail = row.value(0)?.text().and_then(pyjson::loads);
        let actor = row.value(1)?.text().unwrap_or_default().to_owned();
        said.push((detail, actor));
        Ok(Flow::Continue)
    })?;
    if said.is_empty() {
        return Ok(true);
    }
    let mut rec = Rec::new(tx, std::path::Path::new(""));
    let owner = crate::turns::owner(&mut rec).map_err(stop)?.unwrap_or_default();
    Ok(said
        .into_iter()
        .find(|(_, actor)| !owner.is_empty() && *actor == owner)
        .is_none_or(|(detail, _)| {
            detail
                .as_ref()
                .and_then(|d| d.get("enabled"))
                .is_none_or(|v| !matches!(v, Py::Bool(false)))
        }))
}

/// Whether a pass is due: never sooner than [`PASS_EVERY_S`] after the previous one.
pub fn due(last: Option<f64>, now: f64) -> bool {
    last.is_none_or(|last| now - last >= PASS_EVERY_S)
}

enum Stall {
    /// The abandoned run's start.
    Abandoned(Act),
    /// The end it stopped at.
    Ended(Act),
    /// The resumption nobody started.
    Unstarted(Act),
    /// The bounded continuation (`work-continued`) nobody started.
    Continuation(Act),
    /// A credential failure cannot be repaired by silently retrying the same runtime.
    NeedsAttention(Act),
    /// The process still owns the run, but its runtime has emitted no event within its bound.
    StaleRun(Act),
}

impl Stall {
    /// The act the stall is read from: one decision per basis, ever.
    fn basis(&self) -> &str {
        match self {
            Stall::Abandoned(a) | Stall::Ended(a) | Stall::Unstarted(a) | Stall::Continuation(a)
            | Stall::NeedsAttention(a) | Stall::StaleRun(a) => &a.id,
        }
    }
}

fn says(a: &Act, key: &str) -> Option<String> {
    a.detail_get(key).ok().flatten().and_then(Py::as_str).map(str::to_owned)
}

/// Whether a failed end is one the record lets go on without a decision: interrupted, or capacity.
pub(crate) fn continuable(end: &Act) -> bool {
    let terminal = says(end, "terminal").unwrap_or_default();
    let kind = end
        .detail_get("error")
        .ok()
        .flatten()
        .and_then(|e| e.get("kind"))
        .and_then(Py::as_str)
        .unwrap_or_default()
        .to_owned();
    terminal == "interrupted"
        || matches!(kind.as_str(), "interrupted" | "rate_limited" | "quota" | "capacity")
}

fn needs_attention(end: &Act) -> bool {
    let kind = end
        .detail_get("error")
        .ok()
        .flatten()
        .and_then(|error| error.get("kind"))
        .and_then(Py::as_str)
        .unwrap_or_default();
    let evidence_kind = end
        .detail_get("runtime_evidence")
        .ok()
        .flatten()
        .and_then(|evidence| evidence.get("error_kind"))
        .and_then(Py::as_str)
        .unwrap_or_default();
    matches!(kind, "auth_required" | "authentication" | "credential")
        || evidence_kind == "auth_required"
}

fn stall_of(
    rec: &mut Rec<'_, '_>,
    request: &Act,
    held: &HashMap<String, f64>,
    process_started: f64,
    now: f64,
) -> R<Option<Stall>> {
    if matches!(
        request.detail_get("expects")?.and_then(Py::as_str),
        Some("decision" | "input")
    ) {
        return Ok(None);
    }
    let own = rec.children(&request.id)?;
    // Process ownership is inspected before the durable Work state. A runtime can remain held
    // after its request has recorded a claim or otherwise stopped looking live; that is precisely
    // the stale registry entry that must not hold Activity or a deployment drain forever.
    for start in own.iter().filter(|a| a.is(STARTED)) {
        let Some(last_event_at) = held.get(&start.id) else { continue };
        let stale_after = if request.detail_get(crate::learning::MARK)?.is_some_and(Py::truthy) {
            LEARNING_STALE_S
        } else {
            HELD_STALE_S
        };
        if now - last_event_at >= stale_after {
            return Ok(Some(Stall::StaleRun(start.clone())));
        }
        return Ok(None);
    }
    let standing = crate::resumption::standing_of_work(rec, &request.id)?;
    if standing.met || standing.withdrawn {
        return Ok(None);
    }
    if crate::session_work::parked_over(rec, &request.id)?.is_some() {
        return Ok(None);
    }
    if !crate::resumption::outstanding(rec, &request.id)?.is_empty() {
        return Ok(None);
    }
    let (decisions, inputs) = crate::resumption::open_asks(rec, &request.id)?;
    if !decisions.is_empty() || !inputs.is_empty() {
        return Ok(None);
    }
    if standing.live {
        // Going, by the record: abandoned only if this process does not hold it and it began
        // before this process did.
        // A run's end is recorded under its start: the request's whole own record says which
        // runs no end has closed (its direct children alone would call every run going).
        let whole = crate::outcomes::own_acts(rec, &request.id)?;
        let live = crate::resumption::live_runs(&whole);
        for start in own.iter().filter(|a| a.is(STARTED)) {
            let Some(exe) = &start.execution else { continue };
            if !live.contains(exe) {
                continue;
            }
            if start.at >= process_started {
                return Ok(None);
            }
            return Ok(Some(Stall::Abandoned(start.clone())));
        }
        return Ok(None);
    }
    // Quiet: nothing at all recorded on it (this pass's own acts included) within QUIET_S.
    let Some(latest) = own.iter().max_by_key(|a| a.seq) else {
        return Ok(None);
    };
    if now - latest.at < QUIET_S {
        return Ok(None);
    }
    // What it stopped at: the newest act other than this pass's own (a relaunch whose start was
    // lost leaves the stall it acted on newest, and that is passed over as acted on already).
    let Some(newest) = own.iter().filter(|a| !a.is(SUPERVISED)).max_by_key(|a| a.seq).cloned() else {
        return Ok(None);
    };
    if newest.is(RESUMED) {
        return Ok(Some(Stall::Unstarted(newest)));
    }
    if newest.is(CONTINUED) {
        // A bounded continuation whose start was lost (the server restarted during its pause):
        // stalled once its pause and the quiet time have both passed.
        let pause = match newest.detail_get("pause_s")? {
            Some(Py::Float(f)) => *f,
            Some(Py::Int(n)) => n.parse::<f64>().unwrap_or(0.0),
            _ => 0.0,
        };
        if now - newest.at < pause.max(0.0) + QUIET_S {
            return Ok(None);
        }
        return Ok(Some(Stall::Continuation(newest)));
    }
    // The newest end of its newest run.
    let Some(last) = own.iter().filter(|a| a.is(STARTED)).max_by_key(|a| a.seq) else {
        return Ok(None);
    };
    let ends: Vec<Act> = rec
        .children(&last.id)?
        .into_iter()
        .filter(|a| RUN_ENDS.iter().any(|e| a.is(e)))
        .collect();
    let Some(end) = ends.into_iter().max_by_key(|a| a.seq) else {
        return Ok(None);
    };
    // Nothing recorded on the request since that end.
    if own.iter().any(|a| a.seq > end.seq && !a.is(SUPERVISED)) {
        return Ok(None);
    }
    if end.is(FAILED) {
        if needs_attention(&end) {
            return Ok(Some(Stall::NeedsAttention(end)));
        }
        if continuable(&end) {
            return Ok(Some(Stall::Ended(end)));
        }
    }
    Ok(None)
}

/// Lapse the system's own questions whose premise has ended (`succession::settle`), among the work
/// it most recently asked about.
fn settle(
    writer: &Writer,
    root: &std::path::Path,
    now: f64,
    new_id: &(dyn Fn(&str) -> String + Sync),
) -> Result<usize, String> {
    let said = |error: mentis_record::write::WriteError| {
        format!("the supervision pass could not read its questions: {error}")
    };
    let asked = writer.run(crate::succession::asked_about).map_err(said)?;
    let mut lapsed = 0;
    for chunk in asked.chunks(CHUNK) {
        let (chunk, root) = (chunk.to_vec(), root.to_path_buf());
        // A few per piece of work at most: one per stall, suspension or ended contract.
        let mut minted: Vec<String> = (0..CHUNK * 8).map(|_| new_id("opr")).collect();
        lapsed += writer
            .run(move |tx| {
                let mut rec = Rec::new(tx, &root);
                let mut done = 0;
                for work in chunk {
                    if minted.len() < CHUNK {
                        break;
                    }
                    done += crate::succession::settle_readable(&mut rec, &work, now, &mut |_| {
                        minted.pop().unwrap_or_default()
                    })
                    .map_err(stop)?;
                }
                Ok(done)
            })
            .map_err(said)?;
    }
    Ok(lapsed)
}

/// Inspect process-owned runs independently of the ordinary recent-request scan. The input is
/// already bounded by this process's active-run registry; each lookup uses the record's unique id
/// index (start, then its request). This is what prevents an old held run from escaping merely
/// because its request is older than the time window or displaced by newer requests.
fn stale_held(
    writer: &Writer,
    root: &std::path::Path,
    now: f64,
    held: &[HeldRun],
    budget: usize,
    new_id: &(dyn Fn(&str) -> String + Sync),
) -> Result<Pass, String> {
    if held.is_empty() || budget == 0 {
        return Ok(Pass::default());
    }
    // No Work kind can be stale sooner than this, so avoid record reads for fresh runs.
    let candidates: Vec<HeldRun> = held
        .iter()
        .filter(|run| now - run.last_event_at >= LEARNING_STALE_S)
        .cloned()
        .collect();
    if candidates.is_empty() {
        return Ok(Pass::default());
    }
    let root = root.to_path_buf();
    let mut minted: Vec<String> = (0..budget * 8).map(|_| new_id("opr")).collect();
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            let mut take = move |_: &str| minted.pop().unwrap_or_default();
            let mut part = Pass::default();
            let mut decided = 0usize;
            for held in candidates {
                if decided >= budget {
                    break;
                }
                let Some(start) = rec.act(Some(&held.start)).map_err(stop)? else {
                    continue;
                };
                if !start.is(STARTED) {
                    continue;
                }
                let Some(request) = rec.expectation(start.caused_by.as_deref()).map_err(stop)? else {
                    continue;
                };
                let stale_after = if request
                    .detail_get(crate::learning::MARK)
                    .map_err(stop)?
                    .is_some_and(Py::truthy)
                {
                    LEARNING_STALE_S
                } else {
                    HELD_STALE_S
                };
                if now - held.last_event_at < stale_after {
                    continue;
                }
                if acted_on(&mut rec, &request.id, &start.id).map_err(stop)? {
                    // Its durable Activity / Needs You record already precedes cancellation. Ask
                    // the process registry to cancel it again if it still claims to hold the run.
                    part.cancel.push(start.id);
                    continue;
                }
                decided += 1;
                act_on(
                    &mut rec,
                    &request,
                    Stall::StaleRun(start),
                    now,
                    now,
                    &mut take,
                    &mut part,
                )
                .map_err(stop)?;
            }
            part.read = decided;
            Ok(part)
        })
        .map_err(|error| format!("the supervision pass could not inspect held runs: {error}"))
}

/// One pass. `held`: the run (`execution-started`) ids this process holds; `process_started`: when
/// this process began. Blocking; one writer transaction per [`CHUNK`] candidates.
pub fn pass(
    writer: &Writer,
    root: &std::path::Path,
    now: f64,
    process_started: f64,
    held: &[HeldRun],
    new_id: &(dyn Fn(&str) -> String + Sync),
) -> Result<Pass, String> {
    let mut out = Pass::default();
    let read = writer
        .run(move |tx| {
            if !enabled(tx)? {
                return Ok(None);
            }
            let mut ids = Vec::new();
            tx.query(RECENT, &[], &mut |row| {
                let at = match row.value(1)? {
                    mentis_record::Value::Real(at) => at,
                    mentis_record::Value::Integer(at) => at as f64,
                    _ => 0.0,
                };
                if at >= now - WINDOW_S {
                    ids.push(row.value(0)?.text().unwrap_or_default().to_owned());
                }
                Ok(Flow::Continue)
            })?;
            Ok(Some(ids))
        })
        .map_err(|error| format!("the supervision pass could not read the record: {error}"))?;
    let Some(ids) = read else {
        return Ok(out);
    };
    out.enabled = true;
    out.read = ids.len().min(READ_MOST);
    out.lapsed = settle(writer, root, now, new_id)?;
    let mut decided = 0usize;
    for chunk in held.chunks(CHUNK) {
        if decided >= ACT_MOST {
            break;
        }
        let held_part = stale_held(writer, root, now, chunk, ACT_MOST - decided, new_id)?;
        decided += held_part.read;
        out.acted += held_part.acted;
        out.relaunch.extend(held_part.relaunch);
        out.dispatch.extend(held_part.dispatch);
        out.cancel.extend(held_part.cancel);
    }
    let held: HashMap<String, f64> = held
        .iter()
        .map(|run| (run.start.clone(), run.last_event_at))
        .collect();
    for chunk in ids.chunks(CHUNK) {
        if decided >= ACT_MOST {
            break;
        }
        let (chunk, held, root) = (chunk.to_vec(), held.clone(), root.to_path_buf());
        let budget = ACT_MOST - decided;
        let ids_for = |prefix: &str| new_id(prefix);
        let mut minted: Vec<String> = (0..budget * 8).map(|_| ids_for("opr")).collect();
        let done = writer
            .run(move |tx| {
                let mut rec = Rec::new(tx, &root);
                let mut take = move |_: &str| minted.pop().unwrap_or_default();
                let mut part = Pass::default();
                let mut decided = 0usize;
                for id in chunk {
                    if decided >= budget {
                        break;
                    }
                    let Some(request) = rec.expectation(Some(&id)).map_err(stop)? else {
                        continue;
                    };
                    let Some(stall) = stall_of(&mut rec, &request, &held, process_started, now)
                        .map_err(stop)?
                    else {
                        continue;
                    };
                    // A stall acted on already (a question stays open until answered) is passed
                    // over without counting against the pass's bound.
                    if acted_on(&mut rec, &request.id, stall.basis()).map_err(stop)? {
                        continue;
                    }
                    if act_on(&mut rec, &request, stall, now, process_started, &mut take, &mut part).map_err(stop)? {
                        decided += 1;
                    }
                }
                part.read = decided;
                Ok(part)
            })
            .map_err(|error| format!("the supervision pass could not act: {error}"))?;
        decided += done.read;
        out.acted += done.acted;
        out.relaunch.extend(done.relaunch);
        out.dispatch.extend(done.dispatch);
        out.cancel.extend(done.cancel);
    }
    Ok(out)
}

fn stop(stop: crate::artifacts::Stop) -> mentis_record::write::WriteError {
    match stop {
        crate::artifacts::Stop::Write(error) => error,
        crate::artifacts::Stop::Forward(detail) => mentis_record::write::WriteError::Refused {
            detail: format!("supervision could not read {detail}"),
        },
    }
}

fn record(
    rec: &mut Rec<'_, '_>,
    request: &Act,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    action: &str,
    basis: &str,
    because: String,
    extra: Vec<(&str, Py)>,
) -> R<String> {
    let mut detail = vec![
        ("action".to_owned(), Py::str(action)),
        ("basis".to_owned(), Py::str(basis)),
        ("supervisor".to_owned(), Py::Bool(true)),
    ];
    detail.extend(extra.into_iter().map(|(k, v)| (k.to_owned(), v)));
    act_at(
        rec,
        now,
        new_id,
        SYSTEM,
        SUPERVISED,
        request.conversation.as_deref(),
        request.turn.as_deref(),
        None,
        Py::str(because),
        Some(&request.id),
        vec![Py::str(basis)],
        Py::Dict(detail),
    )
}

/// Whether this pass already acted on the stall read from `basis`.
fn acted_on(rec: &mut Rec<'_, '_>, request: &str, basis: &str) -> R<bool> {
    Ok(rec
        .children(request)?
        .iter()
        .any(|a| a.is(SUPERVISED) && says(a, "basis").as_deref() == Some(basis)))
}

/// Act on one stall. `false` when nothing was recorded: work that may be going on elsewhere is
/// read again by the next pass.
#[allow(clippy::too_many_arguments)]
fn act_on(
    rec: &mut Rec<'_, '_>,
    request: &Act,
    stall: Stall,
    now: f64,
    process_started: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    out: &mut Pass,
) -> R<bool> {
    let acted_before = out.acted;
    // When the work stopped: what continued it counts only from there on.
    let stopped = match &stall {
        // Its run ended with the server that held it, before this one began.
        Stall::Abandoned(_) => Some(process_started),
        Stall::Ended(a) | Stall::Unstarted(a) | Stall::Continuation(a)
        | Stall::NeedsAttention(a) => crate::succession::stopped_at(a),
        // This process still holds the run: it is reported whoever else is working.
        Stall::StaleRun(_) => None,
    };
    // The end this pass records for an abandoned run: what the next pass reads the stall from.
    let mut ended_here = None;
    let own = rec.children(&request.id)?;
    let supervised: Vec<&Act> = own.iter().filter(|a| a.is(SUPERVISED)).collect();
    let relaunched = supervised
        .iter()
        .filter(|a| says(a, "action").as_deref() == Some("relaunch"))
        .count();
    let (basis, what, resumed_from, ask_now) = match &stall {
        Stall::Abandoned(start) => {
            // WHETHER ITS PROMPT WAS SENT (A-1): only a `prompt-sent` receipt says so; without
            // one, a run that started may or may not have been handed its prompt.
            let sent = if rec
                .children(&start.id)?
                .iter()
                .any(|a| a.is(crate::mars::observe::PROMPT_SENT))
            {
                "sent"
            } else {
                "uncertain"
            };
            // Its end, recorded once: the process that held it has ended.
            ended_here = Some(act_at(
                rec,
                now,
                new_id,
                SYSTEM,
                FAILED,
                start.conversation.as_deref(),
                start.turn.as_deref(),
                Some((&start.execution, &start.runtime)),
                Py::str("abandoned: the server process that held this run ended before it did"),
                Some(&start.id),
                Vec::new(),
                pyjson::dict([
                    ("terminal", Py::str("interrupted")),
                    ("supervisor", Py::Bool(true)),
                    ("sent", Py::str(sent)),
                    (crate::succession::STOPPED_BEFORE, Py::Float(process_started)),
                    ("retrieval", crate::retrieval::lost()),
                    (
                        "causes",
                        crate::dependency::causes("environment", SYSTEM, &[&start.id]),
                    ),
                ]),
            )?);
            out.acted += 1;
            (start.id.clone(), "its run was abandoned", None, false)
        }
        Stall::Ended(end) => (end.id.clone(), "its last run was interrupted", None, false),
        Stall::Unstarted(resumed) => (
            resumed.id.clone(),
            "it was resumed and no run of it started",
            Some(resumed.id.clone()),
            false,
        ),
        Stall::Continuation(continued) => (
            continued.id.clone(),
            "its bounded continuation was recorded and no run of it started",
            None,
            false,
        ),
        Stall::NeedsAttention(end) => (
            end.id.clone(),
            "its run could not authenticate and cannot continue until its credential is repaired or another placement is chosen",
            None,
            true,
        ),
        Stall::StaleRun(start) => {
            out.cancel.push(start.id.clone());
            (start.id.clone(), "its runtime emitted no event within the stale-run bound", None, true)
        }
    };
    let succession = match stopped {
        // A line this cannot read says nothing: the work is recovered as if nobody went on with it.
        Some(stopped) => match crate::succession::succession(rec, request, stopped, now) {
            Err(crate::artifacts::Stop::Forward(_)) => Succession::None,
            read => read?,
        },
        None => Succession::None,
    };
    let elsewhere = match succession {
        Succession::TakenOver(by) => {
            record(
                rec,
                request,
                now,
                new_id,
                "left",
                ended_here.as_deref().unwrap_or(&basis),
                format!("liveness pass: {what}; not continued again, because the work was continued at {by}"),
                vec![("continued_by", Py::str(&by))],
            )?;
            out.acted += 1;
            return Ok(true);
        }
        // Read again by the next pass, while the work is still among those a pass reads: then
        // somebody is asked rather than the work forgotten.
        Succession::Running(by) | Succession::Moving(by) => {
            if now - request.at < WINDOW_S - 2.0 * PASS_EVERY_S {
                return Ok(out.acted > acted_before);
            }
            Some(by)
        }
        Succession::Unclear(by) => Some(by),
        Succession::None => None,
    };
    // A Work this server is draining for would only be held; the dispatch door decides that.
    if !ask_now && elsewhere.is_none() && relaunched < RELAUNCH_ATTEMPTS {
        record(
            rec,
            request,
            now,
            new_id,
            "relaunch",
            &basis,
            format!("liveness pass: continued because {what}"),
            vec![("attempt", Py::int(relaunched + 1))],
        )?;
        out.acted += 1;
        out.relaunch.push((
            request.id.clone(),
            resumed_from,
            format!("liveness pass: continued because {what} ({basis})"),
        ));
        return Ok(true);
    }
    // Continuing is spent: somebody decides. The coordinator before the owner.
    let trunk = crate::dependency::trunk_of(rec, &request.id)?;
    let coordinator = match &trunk {
        Some(t) => crate::coordination::current(rec, &t.id)?.map(|c| c.participant),
        None => None,
    };
    let Some(to) = coordinator.or(crate::turns::owner(rec)?.filter(|o| !o.is_empty())) else {
        return Ok(out.acted > acted_before);
    };
    let words = match &elsewhere {
        Some(by) => format!(
            "{} has stopped moving: {what} ({basis}). The work was continued since at {by}, and \
             the record does not say whether this part was done there, so the liveness pass did \
             not run it again. Decide what happens next: continue it, or stop it if it \
             is no longer needed.",
            request.id
        ),
        None => format!(
            "{} has stopped moving: {what} ({basis}). It was continued {relaunched} time(s) by the \
             liveness pass, which continues nothing more. Decide what happens next: continue it, \
             change it, or stop it.",
            request.id
        ),
    };
    let asked = crate::dependency::ask_about(
        rec,
        now,
        new_id,
        request,
        &to,
        &words,
        "work stopped moving and the liveness pass may not continue it",
        pyjson::dict([
            ("stalled", Py::str(&request.id)),
            ("basis", Py::str(&basis)),
            (crate::succession::STOPPED_AT, Py::Float(stopped.unwrap_or(now))),
        ]),
    )?;
    record(
        rec,
        request,
        now,
        new_id,
        "asked",
        &basis,
        format!("liveness pass: {what}; asked {to}"),
        vec![
            ("to", Py::str(&to)),
            (
                "request",
                Py::opt_str(asked.as_ref().map(|(r, _)| r.as_str())),
            ),
        ],
    )?;
    out.acted += 1;
    if let Some((request_id, true)) = asked {
        out.dispatch.push((request_id, format!("liveness question about {}", request.id)));
    }
    Ok(true)
}

/// `POST /api/supervision` `{enabled?, because}`: the owner turns supervision on or off
/// (`supervision-set`), or, with no `enabled`, asks for one pass now (the caller runs it).
pub fn owner_set(
    writer: &Writer,
    body: &serde_json::Value,
    at: f64,
    id: String,
) -> Result<Result<serde_json::Value, (u16, serde_json::Value)>, String> {
    use serde_json::{Value, json};
    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return Ok(Ok(json!({"ok": true, "pass": "asked"})));
    };
    let because = body
        .get("because")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    if because.is_empty() {
        return Ok(Err((400, json!({"error": "say why (`because`)", "kind": "arguments"}))));
    }
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, std::path::Path::new(""));
            let Some(owner) = crate::turns::owner(&mut rec)
                .map_err(stop)?
                .filter(|o| !o.is_empty())
            else {
                return Ok(Err((409, json!({"error": "this Brain has no owner yet", "kind": "owner"}))));
            };
            let detail = pyjson::dict([("enabled", Py::Bool(enabled))]);
            rec.tx.append_act(&mentis_record::write::ActRecord {
                id: id.clone(),
                at,
                actor: owner,
                act: SETTING.into(),
                because: Some(because),
                detail: Some(detail),
                ..mentis_record::write::ActRecord::default()
            })?;
            Ok(Ok(json!({"ok": true, "act": id, "enabled": enabled})))
        })
        .map_err(|error| format!("the supervision setting was not recorded: {error}"))
}

/// The statement plans the door checks (`door_query_plans`).
pub fn statements() -> &'static [&'static str] {
    &STATEMENTS
}
