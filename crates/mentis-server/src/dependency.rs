//! Dependency-aware coordination on the record Mentis already keeps (owner direction 2026-12-03
//! 14:35 and 15:00): work that cannot go on because of an unresolved dependency is SUSPENDED on it,
//! RELEASED by an event on the dependency's own record, and the problem is ROUTED to the Work's
//! coordinator before it reaches the owner. No separate dependency subsystem: a dependency is the
//! `work-awaited` act `await_work` already writes, release is the one resumption claim
//! (`resumption::claim`, asked at a run's end and by `resumption::after_change`), and the
//! coordinator is the one `coordination` records.
//!
//! What this module adds, each a recorded act and nothing that runs on its own:
//! - `coordinate_work` (agent op; the owner's `POST /api/work/<request>/coordinate`), actions:
//!   - `affected`: read what depends on a request -- work that declared it waits on it and work
//!     raised under it -- each with where it stands (met, live, suspended, withdrawn);
//!   - `hold`: suspend a request on a dependency (a `work-awaited` act), and ask its live runs to
//!     stop (`execution-stop-asked`; the door cancels them once the act is durable). `context`
//!     says whether the work's execution context is still valid (`valid`: it RESUMES its session
//!     when released) or `invalidated` (it is released into a FRESH session composed from the
//!     record as it then is: `mars::continuity`);
//!   - `restart`: start a request again now in a fresh session (`work-restarted`), its history,
//!     partial work and resource use kept in the record;
//!   - `bound` / `unbound`: the bounded continuation contract of part (d) (`assignment-bounded`).
//! - [`route_suspension`], asked at a run's end: work that newly suspended on a dependency is put
//!   to its coordinator, once per declared wait (`dependency-routed`).
//! - [`continue_bounded`], asked at a run's end: part (d), one continuation per run end within the
//!   contract's bound, or one `assignment-ended` act and one question to the coordinator.
//!
//! Who may: the owner; the Work's coordinator (from a run holding `coordinate`, with `coordinate`
//! in force on the Work's trunk); and, for `hold` and `affected` only, a run carrying the request
//! itself. Every refusal says who may. Causes are recorded in the outcomecause shape
//! (`detail.causes`: `[{kind, certainty, recorded_by, evidence}]`): a dependency is a
//! `coordination` cause, never a model's failure.

use std::collections::HashSet;

use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Act, Grant, R, Rec, fwd, repr};
use crate::leases::{Answer, is_py_space, plain_refusal, structured};
use crate::turns::{World, act_at, admitted, who};

pub const ROUTED: &str = "dependency-routed";
pub const BOUNDED: &str = "assignment-bounded";
pub const UNBOUNDED: &str = "assignment-unbounded";
pub const CONTINUED: &str = "work-continued";
pub const BOUND_ENDED: &str = "assignment-ended";
const AWAITED: &str = "work-awaited";
const RESTARTED: &str = "work-restarted";
const STOP_ASKED: &str = "execution-stop-asked";
const STARTED: &str = "execution-started";
const RESUMED: &str = "work-resumed";
const FAILED: &str = "delivery-failed";
const MET: &str = "expectation-met";
const SYSTEM: &str = "mentis";
const BECAUSE_MOST: usize = 2000;

/// Part (d)'s ceilings (owner-authorized bounds, `docs/background-work.md`).
pub const DEADLINE_MOST_S: f64 = 72.0 * 3600.0;
pub const RUNS_MOST: i64 = 20;
pub const PAUSE_LEAST_S: f64 = 60.0;

/// Every statement this module adds to the door's own (`door_query_plans`): none; it reads by
/// point reads and one request's own acts (`Rec::children`), and the reference index through
/// `resumption`.
pub const STATEMENTS: [&str; 0] = [];

/// Causes in the outcomecause shape (`detail.causes`: `[{kind, certainty, recorded_by,
/// evidence}]`, `certainty` finding|hypothesis, `evidence` ONE record id): one finding of `kind`
/// per evidence record, so `evidence.causes_on` keeps every one of them.
pub(crate) fn causes(kind: &str, recorded_by: &str, evidence: &[&str]) -> Py {
    let mut seen: HashSet<&str> = HashSet::new();
    Py::List(
        evidence
            .iter()
            .copied()
            .filter(|e| !e.is_empty() && seen.insert(e))
            .map(|e| {
                pyjson::dict([
                    ("kind", Py::str(kind)),
                    ("certainty", Py::str("finding")),
                    ("recorded_by", Py::str(recorded_by)),
                    ("evidence", Py::str(e)),
                ])
            })
            .collect(),
    )
}

/// A dependency's cause: `coordination`, a finding (never a model's failure).
pub(crate) fn coordination_cause(recorded_by: &str, evidence: &[&str]) -> Py {
    causes("coordination", recorded_by, evidence)
}

/// The Work a request belongs to: up through the requests it was raised under (`coordination`'s
/// lineage rule: work delegated under another is coordinated with it).
pub(crate) fn trunk_of(rec: &mut Rec<'_, '_>, id: &str) -> R<Option<Act>> {
    let Some(mut at) = rec.expectation(Some(id))? else {
        return Ok(None);
    };
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(at.id.clone());
    loop {
        let parent = at.caused_by.clone().filter(|p| !p.is_empty());
        let Some(parent) = parent else {
            return Ok(Some(at));
        };
        if !seen.insert(parent.clone()) {
            return Ok(Some(at));
        }
        match rec.expectation(Some(&parent))? {
            Some(up) => at = up,
            None => return Ok(Some(at)),
        }
    }
}

/// The `execution-started` acts of a request whose run no end has closed. A run's end is recorded
/// under its start, so the request's whole own record is read (`outcomes::own_acts`), not only its
/// direct children.
fn live_starts(rec: &mut Rec<'_, '_>, request: &str) -> R<Vec<String>> {
    let own = crate::outcomes::own_acts(rec, request)?;
    let live = crate::resumption::live_runs(&own);
    Ok(own
        .iter()
        .filter(|a| a.is(STARTED) && a.execution.as_ref().is_some_and(|e| live.contains(e)))
        .map(|a| a.id.clone())
        .collect())
}

/// A `work-resumed` written since the request's newest start: it is about to run.
fn resumption_pending(own: &[Act]) -> bool {
    let last_start = own.iter().filter(|a| a.is(STARTED) || a.is(FAILED)).map(|a| a.seq).max();
    own.iter()
        .any(|a| a.is(RESUMED) && last_start.is_none_or(|s| a.seq > s))
}

fn standing_py(rec: &mut Rec<'_, '_>, id: &str) -> R<Py> {
    let standing = crate::resumption::standing_of_work(rec, id)?;
    let waits = crate::resumption::outstanding(rec, id)?;
    let parked = crate::session_work::parked_over(rec, id)?.is_some();
    let state = if standing.withdrawn {
        "withdrawn"
    } else if standing.met {
        "met"
    } else if parked {
        "owner-stopped"
    } else if standing.live {
        "live"
    } else if !waits.is_empty() {
        "suspended"
    } else {
        "open"
    };
    Ok(pyjson::dict([
        ("expectation", Py::str(id)),
        ("state", Py::str(state)),
        ("waits_on", Py::List(waits.iter().map(Py::str).collect())),
    ]))
}

/// Who is asking.
pub(crate) enum By<'a> {
    Owner(&'a str),
    Run {
        actor: &'a str,
        /// The run holds `coordinate` on the request it carries.
        coordinates: bool,
        carries: Option<&'a str>,
        execution: &'a Option<String>,
        runtime: &'a Option<String>,
    },
}

impl By<'_> {
    fn actor(&self) -> &str {
        match self {
            By::Owner(owner) => owner,
            By::Run { actor, .. } => actor,
        }
    }
    fn run(&self) -> Option<(&Option<String>, &Option<String>)> {
        match self {
            By::Owner(_) => None,
            By::Run {
                execution, runtime, ..
            } => Some((*execution, *runtime)),
        }
    }
}

const WHO_MAY: &str = "the owner; the coordinator of the Work this request belongs to, from a run \
     holding `coordinate` where that Work's authority holds it; for `hold` and `affected`, also a \
     run carrying the request itself";

/// What standing the asker has over `request`: `Ok(role)` or the refusal's words.
fn standing_over(
    rec: &mut Rec<'_, '_>,
    by: &By<'_>,
    request: &str,
    own_allowed: bool,
) -> R<Result<&'static str, String>> {
    let (actor, coordinates, carries) = match by {
        By::Owner(_) => return Ok(Ok("owner")),
        By::Run {
            actor,
            coordinates,
            carries,
            ..
        } => (*actor, *coordinates, *carries),
    };
    if own_allowed && carries == Some(request) {
        // Its carrier, from a run carrying it (as `coordination` names a first coordinator).
        if let Some(exp) = rec.expectation(Some(request))?
            && crate::session_work::assigned_carrier(rec, &exp)?.0.as_deref() == Some(actor)
        {
            return Ok(Ok("carrier"));
        }
    }
    let Some(trunk) = trunk_of(rec, request)? else {
        return Ok(Err(format!("{} is not a request in this record", repr(request)?)));
    };
    let coordinator = crate::coordination::current(rec, &trunk.id)?;
    if coordinator.as_ref().map(|c| c.participant.as_str()) != Some(actor) {
        return Ok(Err(match coordinator {
            Some(c) => format!(
                "{} coordinates the Work {request} belongs to ({}); this run's participant does not",
                c.participant, trunk.id
            ),
            None => format!(
                "nobody coordinates the Work {request} belongs to ({}) yet; its carrier may take it up with transfer_coordination",
                trunk.id
            ),
        }));
    }
    if !coordinates {
        return Ok(Err(
            "coordinating other work is organising, and this run's grant records no organising \
             authority (coordinate)"
                .into(),
        ));
    }
    if !crate::turns::authority_in_force(rec, &trunk.id)?
        .iter()
        .any(|op| op == "coordinate")
    {
        return Ok(Err(format!(
            "the authority in force on {} holds no organising authority (coordinate)",
            trunk.id
        )));
    }
    Ok(Ok("coordinator"))
}

/// Why a hold of `request` on `on` may not be recorded (`await_work`'s checks, for any request).
fn hold_refusal(rec: &mut Rec<'_, '_>, request: &Act, on: &str) -> R<Option<String>> {
    let quoted = repr(on)?;
    if on == request.id {
        return Ok(Some("work cannot wait on itself".into()));
    }
    let Some(target) = rec.expectation(Some(on))? else {
        return Ok(Some(format!(
            "{quoted} is not a request in this record; only work Mentis holds can be waited on"
        )));
    };
    if matches!(target.detail_get("expects")?.and_then(Py::as_str), Some("decision" | "input")) {
        return Ok(Some(format!(
            "{quoted} is a question; a decision or input is waited for with request_decision or request_input"
        )));
    }
    let now = crate::resumption::awaited_now(rec, on)?;
    if now.met {
        return Ok(Some(format!(
            "{quoted} is already claimed met, so there is nothing to wait for"
        )));
    }
    if now.stopped && now.withdrawn {
        return Ok(Some(format!(
            "{quoted} was withdrawn and nothing is running under it, so a wait on it could never end"
        )));
    }
    // The work it was raised under is not finished until this is.
    let mut up = request.caused_by.clone();
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(at) = up.filter(|u| !u.is_empty() && seen.insert(u.clone())) {
        if at == on {
            return Ok(Some(format!(
                "{quoted} is the work this was raised under; waiting on it would never end"
            )));
        }
        up = rec.act(Some(&at))?.and_then(|a| a.caused_by);
    }
    if crate::waits::waits_on_transitively(rec, on, &request.id)? {
        return Ok(Some(format!(
            "{quoted} is already waiting on this; each would wait for the other forever"
        )));
    }
    Ok(None)
}

fn because_of(given: &str) -> Result<String, String> {
    let because = given.trim_matches(is_py_space);
    if because.is_empty() {
        return Err("say why (`because`)".into());
    }
    if because.chars().count() > BECAUSE_MOST {
        return Err(format!("the reason is longer than {BECAUSE_MOST} characters"));
    }
    Ok(because.to_owned())
}

/// One action, checked and written in the caller's transaction. `Ok(Ok(body))` recorded (or read),
/// `Ok(Err((kind, why)))` nothing written.
pub(crate) struct Asked<'a> {
    pub(crate) action: &'a str,
    pub(crate) request: &'a str,
    pub(crate) on: &'a str,
    pub(crate) because: &'a str,
    pub(crate) context: &'a str,
    pub(crate) deadline_s: Option<f64>,
    pub(crate) runs_most: Option<i64>,
    pub(crate) pause_s: Option<f64>,
}

pub(crate) fn perform(
    rec: &mut Rec<'_, '_>,
    by: &By<'_>,
    asked: &Asked<'_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Py, (&'static str, String)>> {
    let Some(request) = rec.expectation(Some(asked.request))? else {
        return Ok(Err((
            "missing",
            format!("{} is not a request in this record", repr(asked.request)?),
        )));
    };
    if asked.action == "affected" {
        return affected(rec, &request).map(Ok);
    }
    let because = match because_of(asked.because) {
        Ok(b) => b,
        Err(why) => return Ok(Err(("arguments", why))),
    };
    let own_allowed = asked.action == "hold";
    let role = match standing_over(rec, by, &request.id, own_allowed)? {
        Ok(role) => role,
        Err(why) => return Ok(Err(("coordination", why))),
    };
    let standing = crate::resumption::standing_of_work(rec, &request.id)?;
    if standing.met || standing.withdrawn {
        return Ok(Err((
            "state",
            format!("{} is already met or withdrawn", request.id),
        )));
    }
    if crate::session_work::parked_over(rec, &request.id)?.is_some() {
        return Ok(Err((
            "state",
            format!(
                "the owner stopped {}; only the owner continues it",
                request.id
            ),
        )));
    }
    let actor = by.actor().to_owned();
    match asked.action {
        "hold" => hold(rec, by, role, &request, asked, &because, now, new_id),
        "restart" => restart(rec, by, role, &request, asked.on, &because, now, new_id),
        "bound" => bound(rec, by, role, &request, asked, &because, now, new_id),
        "unbound" => {
            let Some(contract) = contract_of(rec, &request.id)? else {
                return Ok(Err(("state", format!("{} has no continuation contract in force", request.id))));
            };
            let act = act_at(
                rec, now, new_id, &actor, UNBOUNDED,
                request.conversation.as_deref(), request.turn.as_deref(), by.run(),
                Py::str(&because), Some(&request.id), vec![Py::str(&contract.id)],
                pyjson::dict([("contract", Py::str(&contract.id)), ("role", Py::str(role))]),
            )?;
            Ok(Ok(pyjson::dict([
                ("ok", Py::Bool(true)),
                ("act", Py::str(act)),
                ("note", Py::str("the continuation contract is ended; nothing continues this work on its own")),
            ])))
        }
        other => Ok(Err((
            "arguments",
            format!("unknown action {other:?}: say affected, hold, restart, bound or unbound"),
        ))),
    }
}

fn affected(rec: &mut Rec<'_, '_>, request: &Act) -> R<Py> {
    let mut awaiting = Vec::new();
    for w in crate::resumption::awaiting(rec, &request.id)? {
        awaiting.push(standing_py(rec, &w)?);
    }
    let mut under = Vec::new();
    for child in rec.children(&request.id)? {
        if child.is("expectation-recorded")
            && !matches!(child.detail_get("expects")?.and_then(Py::as_str), Some("decision" | "input"))
        {
            under.push(standing_py(rec, &child.id)?);
        }
    }
    Ok(pyjson::dict([
        ("ok", Py::Bool(true)),
        ("expectation", standing_py(rec, &request.id)?),
        ("awaiting", Py::List(awaiting)),
        ("under", Py::List(under)),
        (
            "note",
            Py::str(
                "work that declared it waits on this request, and work raised under it, each with \
                 where it stands now. Met work that rests on an invalid dependency is revalidated \
                 by new work (delegate); open work is held (hold) or restarted (restart).",
            ),
        ),
    ]))
}

#[allow(clippy::too_many_arguments)]
fn hold(
    rec: &mut Rec<'_, '_>,
    by: &By<'_>,
    role: &str,
    request: &Act,
    asked: &Asked<'_>,
    because: &str,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Py, (&'static str, String)>> {
    let on = asked.on;
    if on.is_empty() {
        return Ok(Err(("arguments", "name the request it waits on (`on`)".into())));
    }
    let context = match asked.context {
        "" | "valid" => "valid",
        "invalidated" => "invalidated",
        other => {
            return Ok(Err((
                "arguments",
                format!("`context` is valid or invalidated, not {other:?}"),
            )));
        }
    };
    if let Some(why) = hold_refusal(rec, request, on)? {
        return Ok(Err(("dependency", why)));
    }
    let target = rec.expectation(Some(on))?;
    let actor = by.actor().to_owned();
    let act = act_at(
        rec,
        now,
        new_id,
        &actor,
        AWAITED,
        request.conversation.as_deref(),
        request.turn.as_deref(),
        by.run(),
        Py::str(because),
        Some(&request.id),
        vec![Py::str(on)],
        pyjson::dict([
            ("until", Py::str(MET)),
            (
                "awaited_conversation",
                Py::opt_str(target.as_ref().and_then(|t| t.conversation.as_deref())),
            ),
            (
                "awaited_turn",
                Py::opt_str(target.as_ref().and_then(|t| t.turn.as_deref())),
            ),
            ("held_by", Py::str(&actor)),
            ("role", Py::str(role)),
            ("context", Py::str(context)),
            ("causes", coordination_cause(&actor, &[on])),
        ]),
    )?;
    // Its live runs are asked to stop: going on would be going on on assumptions. A run holding
    // its own work ends itself (respond); it is not cancelled under itself.
    let own_run = match by {
        By::Run { execution, .. } => (*execution).clone(),
        By::Owner(_) => None,
    };
    let mut cancels = Vec::new();
    for start in live_starts(rec, &request.id)? {
        let Some(begun) = rec.act(Some(&start))? else {
            continue;
        };
        if own_run.is_some() && begun.execution == own_run {
            continue;
        }
        act_at(
            rec,
            now,
            new_id,
            &actor,
            STOP_ASKED,
            begun.conversation.as_deref(),
            begun.turn.as_deref(),
            Some((&begun.execution, &begun.runtime)),
            Py::str(format!("held: it waits on {on} ({act})")),
            Some(&start),
            Vec::new(),
            pyjson::dict([
                ("hold", Py::str(&act)),
                ("dependency", Py::str(on)),
                ("by", Py::str(&actor)),
                ("causes", coordination_cause(&actor, &[on, &act])),
            ]),
        )?;
        cancels.push(Py::str(start));
    }
    let resumes = if context == "valid" {
        "it RESUMES its session"
    } else {
        "it starts in a FRESH session composed from the record as it then is"
    };
    Ok(Ok(pyjson::dict([
        ("ok", Py::Bool(true)),
        ("act", Py::str(&act)),
        ("expectation", Py::str(&request.id)),
        ("waits_on", Py::str(on)),
        ("context", Py::str(context)),
        ("cancel", Py::List(cancels.clone())),
        (
            "note",
            Py::str(format!(
                "recorded: {} is suspended on {on}; {} run(s) of it asked to stop. Nothing polls: \
                 when {on} changes (a run of it ends, it is claimed met, the owner stops it) {resumes}. \
                 A run carrying this work ends now with respond.",
                request.id,
                cancels.len()
            )),
        ),
    ])))
}

#[allow(clippy::too_many_arguments)]
fn restart(
    rec: &mut Rec<'_, '_>,
    by: &By<'_>,
    role: &str,
    request: &Act,
    invalidated_by: &str,
    because: &str,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Py, (&'static str, String)>> {
    let own = rec.children(&request.id)?;
    if !live_starts(rec, &request.id)?.is_empty() {
        return Ok(Err((
            "state",
            format!(
                "a run of {} is going; hold it on what invalidated it (context invalidated), which \
                 stops it and starts it fresh when that changes",
                request.id
            ),
        )));
    }
    if resumption_pending(&own) {
        return Ok(Err((
            "state",
            format!("{} was resumed and its run is about to start", request.id),
        )));
    }
    let waits = crate::resumption::outstanding(rec, &request.id)?;
    if !waits.is_empty() {
        return Ok(Err((
            "state",
            format!(
                "{} still waits on {}; it is released when that changes (hold it with context \
                 invalidated to start it fresh then)",
                request.id,
                waits.join(", ")
            ),
        )));
    }
    let last = own
        .iter()
        .filter(|a| a.is(STARTED))
        .max_by_key(|a| a.seq)
        .map(|a| a.id.clone());
    let actor = by.actor().to_owned();
    let mut evidence: Vec<&str> = Vec::new();
    if !invalidated_by.is_empty() {
        evidence.push(invalidated_by);
    }
    let act = act_at(
        rec,
        now,
        new_id,
        &actor,
        RESTARTED,
        request.conversation.as_deref(),
        request.turn.as_deref(),
        by.run(),
        Py::str(because),
        Some(&request.id),
        vec![Py::str(&request.id)],
        pyjson::dict([
            ("run", Py::opt_str(last.as_deref())),
            ("asked", Py::None),
            ("reason", Py::str("context-invalidated")),
            ("invalidated_by", Py::opt_str(Some(invalidated_by).filter(|i| !i.is_empty()))),
            ("by", Py::str(&actor)),
            ("role", Py::str(role)),
            ("causes", coordination_cause(&actor, &evidence)),
        ]),
    )?;
    Ok(Ok(pyjson::dict([
        ("ok", Py::Bool(true)),
        ("act", Py::str(&act)),
        ("expectation", Py::str(&request.id)),
        (
            "dispatches",
            Py::List(vec![pyjson::dict([
                ("expectation", Py::str(&request.id)),
                (
                    "because",
                    Py::str(format!("restarted with a fresh context ({act})")),
                ),
            ])]),
        ),
        (
            "note",
            Py::str(
                "recorded and started again in a fresh session, composed from the record as it is \
                 now. Its earlier runs, what they left and what they cost stay in the record.",
            ),
        ),
    ])))
}

#[allow(clippy::too_many_arguments)]
fn bound(
    rec: &mut Rec<'_, '_>,
    by: &By<'_>,
    role: &str,
    request: &Act,
    asked: &Asked<'_>,
    because: &str,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Py, (&'static str, String)>> {
    if role == "carrier" {
        return Ok(Err(("coordination", "a contract is recorded by the owner or the coordinator".into())));
    }
    let deadline_s = asked.deadline_s.unwrap_or(DEADLINE_MOST_S);
    if !(deadline_s > 0.0 && deadline_s <= DEADLINE_MOST_S) {
        return Ok(Err(("bound", format!("`deadline_s` is more than 0 and at most {DEADLINE_MOST_S}"))));
    }
    let runs_most = asked.runs_most.unwrap_or(RUNS_MOST);
    if !(1..=RUNS_MOST).contains(&runs_most) {
        return Ok(Err(("bound", format!("`runs_most` is 1 to {RUNS_MOST}"))));
    }
    let pause_s = asked.pause_s.unwrap_or(PAUSE_LEAST_S);
    if !(pause_s.is_finite() && pause_s >= PAUSE_LEAST_S) {
        return Ok(Err(("bound", format!("`pause_s` is at least {PAUSE_LEAST_S}"))));
    }
    let actor = by.actor().to_owned();
    let act = act_at(
        rec,
        now,
        new_id,
        &actor,
        BOUNDED,
        request.conversation.as_deref(),
        request.turn.as_deref(),
        by.run(),
        Py::str(because),
        Some(&request.id),
        vec![Py::str(&request.id)],
        pyjson::dict([
            ("deadline_at", Py::Float(now + deadline_s)),
            ("runs_most", Py::int(runs_most)),
            ("pause_s", Py::Float(pause_s)),
            ("by", Py::str(&actor)),
            ("role", Py::str(role)),
        ]),
    )?;
    Ok(Ok(pyjson::dict([
        ("ok", Py::Bool(true)),
        ("act", Py::str(&act)),
        (
            "note",
            Py::str(format!(
                "recorded: at each end of a run of {} that leaves it open, it is continued once, at \
                 most {runs_most} times, until {deadline_s} s from now, at least {pause_s} s apart; \
                 never while it waits on something, asks something, or after the owner stopped it.",
                request.id
            )),
        ),
    ])))
}

/// The continuation contract in force on a request: its newest `assignment-bounded`, unless an
/// `assignment-unbounded` or `assignment-ended` came after it.
fn contract_of(rec: &mut Rec<'_, '_>, id: &str) -> R<Option<Act>> {
    let own = rec.children(id)?;
    let Some(newest) = own.iter().filter(|a| a.is(BOUNDED)).max_by_key(|a| a.seq) else {
        return Ok(None);
    };
    let ended = own.iter().any(|a| {
        (a.is(UNBOUNDED) || a.is(BOUND_ENDED))
            && a.seq > newest.seq
            && a.detail_get("contract").ok().flatten().and_then(Py::as_str) == Some(newest.id.as_str())
    });
    Ok((!ended).then(|| newest.clone()))
}

fn text<'a>(args: &'a Py, key: &str) -> R<&'a str> {
    match args.get(key) {
        None | Some(Py::None) => Ok(""),
        Some(Py::Str(s)) => Ok(s.trim_matches(is_py_space)),
        _ => fwd("an argument Python diagnoses"),
    }
}

fn number(args: &Py, key: &str) -> Result<Option<f64>, String> {
    match args.get(key) {
        None | Some(Py::None) => Ok(None),
        Some(Py::Int(n)) => n.parse::<f64>().map(Some).map_err(|_| format!("`{key}` is a number")),
        Some(Py::Float(f)) => Ok(Some(*f)),
        Some(_) => Err(format!("`{key}` is a number")),
    }
}

/// The agent op `coordinate_work(action, expectation?, on?, because?, context?, deadline_s?,
/// runs_most?, pause_s?)`.
pub(crate) fn coordinate_work(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if !admitted(rec, grant, "coordinate_work")? {
        return fwd("coordinate_work not admitted by the authority in force");
    }
    let w = who(grant)?;
    if grant.scope == crate::session_grant::SESSION_SCOPE {
        return fwd("a hand-started session's coordination, which this does not answer");
    }
    // `affected` reads one request: "affected on X" names it in `on` as naturally as in
    // `expectation` (e2e S4 on TEST: a run named it in `on`, read its own request instead and
    // concluded nothing depended on X). Both, naming different requests, is refused.
    let (named, on) = (text(args, "expectation")?, text(args, "on")?);
    if text(args, "action")? == "affected" && !named.is_empty() && !on.is_empty() && named != on {
        return Ok(structured(
            "coordinate_work",
            "arguments",
            format!("affected reads one request: `expectation` names {named} and `on` names {on}; name it once"),
            vec!["coordinate_work: name the request once, in `expectation` or `on`".into()],
            None,
        ));
    }
    let subject = if text(args, "action")? == "affected" && named.is_empty() { on } else { named };
    let request = match subject {
        "" => match &w.parent {
            Some(parent) => parent.clone(),
            None => {
                return Ok(plain_refusal(
                    "this execution carries no request; name one in `expectation`".into(),
                ));
            }
        },
        named => named.to_owned(),
    };
    let (deadline_s, pause_s, runs) = match (
        number(args, "deadline_s"),
        number(args, "pause_s"),
        number(args, "runs_most"),
    ) {
        (Ok(d), Ok(p), Ok(r)) => (d, p, r),
        (Err(why), _, _) | (_, Err(why), _) | (_, _, Err(why)) => return Ok(plain_refusal(why)),
    };
    let coordinates = match grant.expectation.as_deref().filter(|e| !e.is_empty()) {
        Some(exp) if matches!(grant.scope.as_str(), "organising" | "worker") => {
            crate::turns::authority_in_force(rec, exp)?
                .iter()
                .any(|op| op == "coordinate")
        }
        _ => grant
            .operations
            .as_ref()
            .is_some_and(|ops| ops.iter().any(|op| op == "coordinate")),
    };
    let by = By::Run {
        actor: &w.actor,
        coordinates,
        carries: w.parent.as_deref(),
        execution: &grant.execution,
        runtime: &grant.runtime,
    };
    let asked = Asked {
        action: text(args, "action")?,
        request: &request,
        on: text(args, "on")?,
        because: text(args, "because")?,
        context: text(args, "context")?,
        deadline_s,
        runs_most: runs.map(|r| r as i64),
        pause_s,
    };
    match perform(rec, &by, &asked, world.now, &mut *world.new_id)? {
        Ok(body) => Ok(Answer { status: 200, body }),
        Err((kind, why)) => Ok(structured(
            "coordinate_work",
            kind,
            why,
            vec!["request_decision: ask the owner, or the Work's coordinator".into()],
            Some(WHO_MAY.into()),
        )),
    }
}

fn write_error(stop: crate::artifacts::Stop) -> mentis_record::write::WriteError {
    match stop {
        crate::artifacts::Stop::Write(error) => error,
        crate::artifacts::Stop::Forward(detail) => mentis_record::write::WriteError::Refused {
            detail: format!("the coordination record could not be read natively: {detail}"),
        },
    }
}

/// What the owner's coordinate route recorded and what the door does once it is durable.
pub struct OwnerDone {
    pub body: serde_json::Value,
    pub cancel: Vec<String>,
    pub dispatch: Vec<(String, String)>,
}

/// `POST /api/work/<request>/coordinate` `{action, on?, because, context?, deadline_s?,
/// runs_most?, pause_s?}`: the owner's coordination of one request, in one writer transaction.
pub fn owner_coordinate(
    writer: &mentis_record::write::Writer,
    root: &std::path::Path,
    request: String,
    body: &serde_json::Value,
    at: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
) -> Result<Result<OwnerDone, (u16, serde_json::Value)>, String> {
    use serde_json::{Value, json};
    let said = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or("").trim().to_owned();
    for key in body.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default() {
        if !matches!(
            key.as_str(),
            "action" | "on" | "because" | "context" | "deadline_s" | "runs_most" | "pause_s"
        ) {
            return Ok(Err((400, json!({"error": format!("{key:?} is not an argument of coordinate"), "kind": "arguments"}))));
        }
    }
    let num = |key: &str| body.get(key).and_then(Value::as_f64);
    let (action, on, because, context) = (said("action"), said("on"), said("because"), said("context"));
    let (deadline_s, runs_most, pause_s) = (num("deadline_s"), num("runs_most"), num("pause_s"));
    let root = root.to_path_buf();
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            let Some(owner) = crate::turns::owner(&mut rec)
                .map_err(write_error)?
                .filter(|o| !o.is_empty())
            else {
                return Ok(Err((409, json!({"error": "this Brain has no owner yet", "kind": "owner"}))));
            };
            let by = By::Owner(&owner);
            let asked = Asked {
                action: &action,
                request: &request,
                on: &on,
                because: &because,
                context: &context,
                deadline_s,
                runs_most: runs_most.map(|r| r as i64),
                pause_s,
            };
            match perform(&mut rec, &by, &asked, at, &mut *new_id).map_err(write_error)? {
                Ok(mut answer) => {
                    let cancel = take_list(&mut answer, "cancel");
                    let dispatch = crate::turns::take_dispatches(&mut answer)
                        .into_iter()
                        .map(|d| (d.expectation, d.said.because.unwrap_or_default()))
                        .collect();
                    Ok(Ok(OwnerDone {
                        body: serde_json::from_str(&answer.dumps()).unwrap_or(Value::Null),
                        cancel,
                        dispatch,
                    }))
                }
                Err((kind, why)) => {
                    let status = if kind == "missing" { 404 } else { 409 };
                    Ok(Err((status, json!({"error": why, "kind": kind, "who_may": WHO_MAY}))))
                }
            }
        })
        .map_err(|error| format!("coordination was not recorded: {error}"))
}

/// A list of ids in an answer (`cancel`), taken out of it.
pub fn take_list(body: &mut Py, key: &str) -> Vec<String> {
    let Py::Dict(items) = body else {
        return Vec::new();
    };
    let Some(at) = items.iter().position(|(k, _)| k == key) else {
        return Vec::new();
    };
    let (_, list) = items.remove(at);
    list.as_list()
        .unwrap_or(&[])
        .iter()
        .filter_map(Py::as_str)
        .map(str::to_owned)
        .collect()
}

/// Ask one Participant something about `work`: a post addressed to them on the work's Conversation
/// and one request of them, raised under `work`. A person carries it where Needs You shows what
/// they carry; an agent's request is returned to be dispatched (`Some(request)`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn ask_about(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    work: &Act,
    to: &str,
    words: &str,
    because: &str,
    detail: Py,
) -> R<Option<(String, bool)>> {
    let Some(conversation) = work.conversation.clone().filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    let owner = crate::turns::owner(rec)?.filter(|o| !o.is_empty());
    let by = crate::session_work::assigned_carrier(rec, work)?
        .0
        .filter(|c| !c.is_empty())
        .or_else(|| owner.clone())
        .or_else(|| work.actor.clone());
    let Some(by) = by else {
        return Ok(None);
    };
    let part = pyjson::dict([("type", Py::str("text")), ("text", Py::str(words))]);
    let post = crate::turns::say_at(
        rec,
        now,
        new_id,
        &conversation,
        &by,
        vec![part],
        work.turn.as_deref(),
        &None,
        vec![Py::str(to)],
        false,
    )?;
    let mut body = match detail {
        Py::Dict(items) => items,
        _ => Vec::new(),
    };
    body.push(("expects".into(), Py::str("result")));
    let request = act_at(
        rec,
        now,
        new_id,
        &by,
        "expectation-recorded",
        Some(&conversation),
        Some(&post),
        None,
        Py::str(because),
        Some(&work.id),
        vec![Py::str(to)],
        Py::Dict(body),
    )?;
    let person = owner.as_deref() == Some(to);
    Ok(Some((request, !person)))
}

/// What a run's end asks of the coordination record, for the door to do once it is durable.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AfterEnd {
    /// Requests to dispatch now (to an agent coordinator), with why.
    pub dispatch: Vec<(String, String)>,
    /// A bounded continuation: (request, pause before it starts, why).
    pub continue_after: Option<(String, f64, String)>,
}

/// A RUN OF `ended` ENDED: (1) if it newly suspended on a dependency, its coordinator is asked
/// once per declared wait; (2) if a continuation contract is in force, it is continued once or the
/// contract ends; (3) the system's questions it made moot lapse (`succession`). One writer
/// transaction; nothing here waits or repeats.
pub fn after_end(
    writer: &mentis_record::write::Writer,
    root: &std::path::Path,
    ended: &str,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
) -> Result<AfterEnd, String> {
    let (root, ended) = (root.to_path_buf(), ended.to_owned());
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            let mut out = AfterEnd::default();
            if let Some(routed) = route_suspension(&mut rec, &ended, now, &mut *new_id).map_err(write_error)? {
                out.dispatch.push(routed);
            }
            let (go, ask) = continue_bounded(&mut rec, &ended, now, &mut *new_id).map_err(write_error)?;
            // (3) The system's own questions about this work, or the work it continues or is part
            // of, whose premise this run ended.
            crate::succession::settle_line(&mut rec, &ended, now, &mut *new_id).map_err(write_error)?;
            out.continue_after = go;
            out.dispatch.extend(ask);
            Ok(out)
        })
        .map_err(|error| format!("the coordination reading after {error}"))
}

/// (1): newly declared waits of `ended` (none routed yet), routed to its Work's coordinator unless
/// the coordinator is the one who carries it or declared them.
pub(crate) fn route_suspension(
    rec: &mut Rec<'_, '_>,
    ended: &str,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Option<(String, String)>> {
    let Some(work) = rec.expectation(Some(ended))? else {
        return Ok(None);
    };
    if crate::session_work::parked_over(rec, ended)?.is_some() {
        return Ok(None);
    }
    let outstanding = crate::resumption::outstanding(rec, ended)?;
    if outstanding.is_empty() {
        return Ok(None);
    }
    let own = rec.children(ended)?;
    let routed: HashSet<String> = own
        .iter()
        .filter(|a| a.is(ROUTED))
        .flat_map(|a| {
            a.detail_get("waits")
                .ok()
                .flatten()
                .and_then(Py::as_list)
                .unwrap_or(&[])
                .iter()
                .filter_map(Py::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect();
    let Some(trunk) = trunk_of(rec, ended)? else {
        return Ok(None);
    };
    let Some(coordinator) = crate::coordination::current(rec, &trunk.id)? else {
        return Ok(None);
    };
    let carrier = crate::session_work::assigned_carrier(rec, &work)?.0;
    if carrier.as_deref() == Some(coordinator.participant.as_str()) {
        return Ok(None);
    }
    let mut waits = Vec::new();
    let mut deps = Vec::new();
    for a in &own {
        if !a.is(AWAITED) || routed.contains(&a.id) {
            continue;
        }
        if a.actor.as_deref() == Some(coordinator.participant.as_str()) {
            continue;
        }
        let Some(dep) = a.about_first()?.and_then(Py::as_str).map(str::to_owned) else {
            continue;
        };
        if outstanding.contains(&dep) {
            waits.push(a.id.clone());
            deps.push(dep);
        }
    }
    if waits.is_empty() {
        return Ok(None);
    }
    let words = format!(
        "{ended} is suspended: it waits on {}. You coordinate {} (the Work it belongs to). Nothing \
         polls: it is released when what it waits on changes. coordinate_work(action=\"affected\", \
         expectation=<dependency>) lists what else depends on it; hold or restart affected work with \
         coordinate_work; delegate what resolves the dependency.",
        deps.join(", "),
        trunk.id
    );
    let mut evidence: Vec<&str> = waits.iter().map(String::as_str).collect();
    evidence.extend(deps.iter().map(String::as_str));
    let detail = pyjson::dict([
        ("suspended", Py::str(ended)),
        ("dependencies", Py::List(deps.iter().map(Py::str).collect())),
        ("causes", coordination_cause(SYSTEM, &evidence)),
    ]);
    let asked = ask_about(
        rec,
        now,
        new_id,
        &work,
        &coordinator.participant,
        &words,
        "work it coordinates is suspended on a dependency",
        detail,
    )?;
    let (request, agent) = match asked {
        Some(asked) => (Some(asked.0), asked.1),
        None => (None, false),
    };
    act_at(
        rec,
        now,
        new_id,
        SYSTEM,
        ROUTED,
        work.conversation.as_deref(),
        work.turn.as_deref(),
        None,
        Py::str("routed to the coordinator before the owner"),
        Some(ended),
        std::iter::once(Py::str(&coordinator.participant))
            .chain(deps.iter().map(Py::str))
            .collect(),
        pyjson::dict([
            ("waits", Py::List(waits.iter().map(Py::str).collect())),
            ("dependencies", Py::List(deps.iter().map(Py::str).collect())),
            ("coordinator", Py::str(&coordinator.participant)),
            ("trunk", Py::str(&trunk.id)),
            ("request", Py::opt_str(request.as_deref())),
            ("causes", coordination_cause(SYSTEM, &evidence)),
        ]),
    )?;
    Ok(match (request, agent) {
        (Some(request), true) => Some((request, format!("a dependency of {ended} routed to its coordinator"))),
        _ => None,
    })
}

/// (2): part (d). `(continue, ask)`: the continuation to start after its pause, and a request to
/// dispatch when the contract ended and the coordinator is an agent.
#[allow(clippy::type_complexity)]
pub(crate) fn continue_bounded(
    rec: &mut Rec<'_, '_>,
    ended: &str,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<(Option<(String, f64, String)>, Option<(String, String)>)> {
    let Some(contract) = contract_of(rec, ended)? else {
        return Ok((None, None));
    };
    let Some(work) = rec.expectation(Some(ended))? else {
        return Ok((None, None));
    };
    let own = rec.children(ended)?;
    let standing = crate::resumption::standing_of_work(rec, ended)?;
    // Not ending it, and not continuing it: something else moves it, or it waits by design.
    if standing.live || resumption_pending(&own) {
        return Ok((None, None));
    }
    let num = |key: &str| -> Option<f64> {
        match contract.detail_get(key).ok().flatten() {
            Some(Py::Int(n)) => n.parse::<f64>().ok(),
            Some(Py::Float(f)) => Some(*f),
            _ => None,
        }
    };
    let deadline_at = num("deadline_at").unwrap_or(contract.at);
    let runs_most = num("runs_most").unwrap_or(0.0) as i64;
    let pause_s = num("pause_s").unwrap_or(PAUSE_LEAST_S).max(PAUSE_LEAST_S);
    let continued = own
        .iter()
        .filter(|a| {
            a.is(CONTINUED)
                && a.detail_get("contract").ok().flatten().and_then(Py::as_str)
                    == Some(contract.id.as_str())
        })
        .count() as i64;
    // Two consecutive failed ends for the same reason since the contract. A run's end is recorded
    // under its `execution-started`; a refusal before any start, under the request itself.
    let mut ends: Vec<Act> = own.iter().filter(|a| a.is(FAILED) && a.seq > contract.seq).cloned().collect();
    let mut run_ends: Vec<Act> = Vec::new();
    for start in own.iter().filter(|a| a.is(STARTED) && a.seq > contract.seq) {
        let closing = rec
            .children(&start.id)?
            .into_iter()
            .filter(|a| a.is(FAILED) || a.is("result-returned") || a.is("result-recovered"))
            .max_by_key(|a| a.seq);
        run_ends.extend(closing);
    }
    ends.extend(run_ends);
    ends.sort_by_key(|a| a.seq);
    // Only the newest two ends count, failed or not: a run that returned breaks the series.
    let ends: Vec<&Act> = ends.iter().collect();
    let failed_pair = |a: &&Act| a.is(FAILED);
    let failing = {
        let reason = |a: &Act| {
            a.detail_get("terminal")
                .ok()
                .flatten()
                .and_then(Py::as_str)
                .map(str::to_owned)
                .or_else(|| a.because.clone())
        };
        ends.len() >= 2 && {
            let (last, before) = (ends[ends.len() - 1], ends[ends.len() - 2]);
            failed_pair(&last) && failed_pair(&before) && reason(last) == reason(before)
        }
    };
    let parked = crate::session_work::parked_over(rec, ended)?.is_some();
    let stop = if standing.met {
        Some("met")
    } else if standing.withdrawn {
        Some("withdrawn")
    } else if parked {
        Some("owner-stopped")
    } else if continued >= runs_most {
        Some("runs")
    } else if now > deadline_at {
        Some("deadline")
    } else if failing {
        Some("failing")
    } else {
        None
    };
    if let Some(reason) = stop {
        act_at(
            rec,
            now,
            new_id,
            SYSTEM,
            BOUND_ENDED,
            work.conversation.as_deref(),
            work.turn.as_deref(),
            None,
            Py::str(format!("the continuation contract ended: {reason}")),
            Some(ended),
            vec![Py::str(&contract.id)],
            pyjson::dict([
                ("contract", Py::str(&contract.id)),
                ("reason", Py::str(reason)),
                ("continued", Py::int(continued)),
            ]),
        )?;
        if matches!(reason, "met" | "withdrawn" | "owner-stopped") {
            return Ok((None, None));
        }
        // Somebody decides what happens next: the coordinator if there is one, else the owner.
        let trunk = trunk_of(rec, ended)?;
        let coordinator = match &trunk {
            Some(t) => crate::coordination::current(rec, &t.id)?.map(|c| c.participant),
            None => None,
        };
        let Some(to) = coordinator.or(crate::turns::owner(rec)?.filter(|o| !o.is_empty())) else {
            return Ok((None, None));
        };
        let words = format!(
            "{ended} was continued {continued} time(s) under its contract ({}), which has now \
             ended ({reason}) with the work still open. Decide what happens next: continue it, \
             change it, or stop it.",
            contract.id
        );
        let asked = ask_about(
            rec,
            now,
            new_id,
            &work,
            &to,
            &words,
            "a bounded continuation ended with the work open",
            pyjson::dict([("contract", Py::str(&contract.id)), ("reason", Py::str(reason))]),
        )?;
        return Ok((
            None,
            asked
                .filter(|(_, agent)| *agent)
                .map(|(request, _)| (request, format!("the contract of {ended} ended ({reason})"))),
        ));
    }
    // Waiting by design: an open question, or a dependency. Nothing is spent rediscovering it.
    let (decisions, inputs) = crate::resumption::open_asks(rec, ended)?;
    if !decisions.is_empty()
        || !inputs.is_empty()
        || !crate::resumption::outstanding(rec, ended)?.is_empty()
    {
        return Ok((None, None));
    }
    let n = continued + 1;
    let act = act_at(
        rec,
        now,
        new_id,
        SYSTEM,
        CONTINUED,
        work.conversation.as_deref(),
        work.turn.as_deref(),
        None,
        Py::str(format!("continued under its contract: {n} of at most {runs_most}")),
        Some(ended),
        vec![Py::str(&contract.id)],
        pyjson::dict([
            ("contract", Py::str(&contract.id)),
            ("n", Py::int(n)),
            ("runs_most", Py::int(runs_most)),
            ("deadline_at", Py::Float(deadline_at)),
            ("pause_s", Py::Float(pause_s)),
        ]),
    )?;
    Ok((
        Some((
            ended.to_owned(),
            pause_s,
            format!("bounded continuation {n} of {runs_most} ({act})"),
        )),
        None,
    ))
}
