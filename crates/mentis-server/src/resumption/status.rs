//! `work.trunk_status` (`operational/work.py:601`), as far as a work item reads it: the work's
//! `state`, what the viewer owes under it (`you_owe`), its `children` roll-up, its carrier, and its
//! last recorded act. `next`, the carrier's Persona and runtime, and the Workflow progress are the
//! drawer's (`work_overview.project(full=True)`) and are not read here.
//!
//! **The same readers `claim_resumption` uses.** What a work waits on, how each child and each
//! piece of awaited work stands, its continuations and the holds on it are [`super::Reading`]'s,
//! so the status cannot promise a resumption the resumption would refuse -- Python's own rule
//! (`work.py`: "read from the same two questions"). Read beside the writer (`Rec::reading`).
//!
//! **What this process observes of runs** is an input ([`Observed`]): which executions this
//! server holds and how each is (`runtime["instances"]`), or why that could not be asked. The
//! kept model passes what Python's passes; nothing here asks MARS.

use std::collections::{HashMap, HashSet};

use mentis_record::pyjson::{self, Py};

use super::{Act, Child, R, RUN_ENDS, Reading, Rec, Waiting, fwd, opt, opt_at, says};

/// Historical act names (before 2026-12-10): a run cancelled to be restarted after its consent
/// narrowed, and a restart held at the limit. Nothing records them now; they are read only so
/// that work stopped that way still reads as it was.
const HISTORICAL_RESTART_ASKED: &str = "execution-restart-asked";
const HISTORICAL_RESTART_HELD: &str = "restart-held";

const STARTED: &str = "execution-started";
const RETURNED: &str = "result-returned";
const FAILED: &str = "delivery-failed";
const RECOVERED: &str = "result-recovered";
const RESUMED: &str = "work-resumed";
const MET: &str = "expectation-met";
const ASSIGNED: &str = "expectation-assigned";
const DELEGATED: &str = "work-delegated";
const OUTCOME_CLAIMED: &str = "outcome-claimed";
const OUTCOME_PENDING: &str = "outcome-pending";
const DELEGATION_RECOVERED: &str = "delegation-recovered";
const DELEGATION_NOT_RECOVERED: &str = "delegation-not-recovered";
const DISPATCH_HELD: &str = "dispatch-held";
const DISPATCH_RELEASED: &str = "dispatch-released";
const DISPATCH_HOLD_ENDED: &str = "dispatch-hold-ended";
const RECORDED: &str = "recorded";
const COMPUTED: &str = "computed";
const RUNTIME: &str = "runtime";
const UNKNOWN: &str = "unknown";
/// `work.CHILDREN_SHOWN`.
pub(crate) const CHILDREN_SHOWN: usize = 8;
/// `work._LIVE`: instance liveness that means a run is in this process now.
const LIVE: [&str; 3] = ["starting", "alive", "busy"];
/// `dispatch.RECOVERY_WINDOW_S`.
const RECOVERY_WINDOW_S: i64 = 24 * 3600;
/// `worker.HANDS_OFF`.
const HANDS_OFF: [&str; 1] = ["delegate"];
/// `completion.NO_CONTINUATION`.
pub(crate) const NO_CONTINUATION: &str = "stopped: nothing will resume it. Record delegate with \
     resume_on_return, await_work, request_decision/request_input, or arm_detached; or name the \
     future owner's action in owner_wait. A promise in prose does not schedule a check.";

/// `dispatch.NOT_RECOVERED_WORDS`.
fn not_recovered_words(reason: &str) -> Option<&'static str> {
    Some(match reason {
        "withdrawn" => "the request was withdrawn",
        "met" => "the request is already recorded met",
        "parent-closed" => "the work it was delegated under is met or withdrawn",
        "owner-stopped" => "the owner asked the run that delegated it to stop",
        "owner-said-since" => {
            "the owner handed that work a follow-up the run that delegated it never read"
        }
        "reassigned" => "somebody else carries it now",
        "no-words" => "the post that asked for it is deleted or empty",
        _ => return None,
    })
}

/// What this process observes of runs (`trunk_status`'s `runtime`).
#[derive(Clone, Debug)]
pub struct Observed {
    /// `runtime["instances"]`: execution -> liveness, or `None` when it could not be asked.
    pub(crate) instances: Option<HashMap<String, String>>,
    /// `runtime["runs"]`: what this process holds of each run, by its start act (`agents_runs`),
    /// or `None` when it could not be asked.
    pub(crate) runs: Option<HashMap<String, Py>>,
    /// `runtime.get("why_not")`.
    pub(crate) why_not: Py,
    /// The executions this process holds, by the request each names (`active_executions`).
    pub(crate) held_for: HashSet<String>,
    /// A run observation this could not read: what it would move is Python's to word.
    pub(crate) faulty: bool,
}

impl Observed {
    /// `current_work.RUNTIME`: no live feed.
    pub fn none() -> Observed {
        Observed {
            instances: None,
            runs: None,
            why_not: Py::str("the worker read has no live MARS feed"),
            held_for: HashSet::new(),
            faulty: false,
        }
    }

    /// The same observation with no handle's liveness and no held execution naming a request:
    /// only the runs themselves (a test of what deciding "running" by the run reads).
    #[doc(hidden)]
    pub fn forget_handles(&mut self) {
        if let Some(instances) = self.instances.as_mut() {
            instances.clear();
        }
        self.held_for.clear();
    }
}

/// `trunk_status`, as far as a work item reads it.
pub(crate) struct Status {
    pub(crate) state: Py,
    pub(crate) you_owe: Py,
    pub(crate) children: Py,
    pub(crate) carrier: Option<String>,
    pub(crate) last_act: Py,
    /// The direct children it itemised, with each one's carrier (`children.items`).
    pub(crate) shown: Vec<(String, Option<String>)>,
    /// The work it waits on whose wait has not ended (`children.awaits`, not ended).
    pub(crate) awaits_open: Vec<String>,
    /// Every delegated child as itemised (`kids`), for a drawer's Workflow progress.
    pub(crate) kids: Vec<Py>,
    /// `waiting["decisions"]`: each decision under the work, whether answered, and who owes it.
    pub(crate) decisions: Vec<(String, bool, Option<String>)>,
}

/// `_f(value, source, why, **extra)`.
fn f(value: Py, source: &str, why: Option<String>, extra: Vec<(&str, Py)>) -> Py {
    let mut out = pyjson::dict([("value", value), ("source", Py::str(source))]);
    if let Some(why) = why.filter(|w| !w.is_empty()) {
        out.set("why", Py::str(why));
    }
    for (k, v) in extra {
        out.set(k, v);
    }
    out
}

/// `_Seq.key`: write order, then time.
fn key(a: &Act) -> (i64, f64) {
    (a.seq, a.at)
}

fn newest<'a>(acts: impl Iterator<Item = &'a Act>) -> Option<&'a Act> {
    // `max(.., key=pos)`: the first of the greatest
    acts.fold(None::<&Act>, |best, a| match best {
        Some(b) if key(b) >= key(a) => Some(b),
        _ => Some(a),
    })
}

fn is_end(a: &Act) -> bool {
    RUN_ENDS.contains(&a.act.as_str())
}

pub(crate) fn alias(rec: &mut Rec<'_, '_>, who: Option<&str>) -> R<Py> {
    match who.filter(|w| !w.is_empty()) {
        Some(who) => Ok(Py::Str(crate::contribute::alias(rec, who)?)),
        None => Ok(Py::None),
    }
}

pub(crate) fn alias_text(rec: &mut Rec<'_, '_>, who: Option<&str>) -> R<Option<String>> {
    Ok(match alias(rec, who)? {
        Py::Str(s) => Some(s),
        _ => None,
    })
}

pub(crate) fn number(rec: &mut Rec<'_, '_>, turn: Option<&str>) -> R<Py> {
    match turn.filter(|t| !t.is_empty()) {
        Some(turn) => Ok(super::words::turn_number(rec, turn)?.map_or(Py::None, Py::int)),
        None => Ok(Py::None),
    }
}

/// `_descendants(root)`: every act under it, level by level, then by time (stable).
pub(crate) fn descendants(rec: &mut Rec<'_, '_>, root: &str) -> R<Vec<Act>> {
    let mut out: Vec<Act> = Vec::new();
    let mut seen: HashSet<String> = HashSet::from([root.to_owned()]);
    let mut frontier = vec![root.to_owned()];
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for parent in &frontier {
            for a in rec.children(parent)? {
                if !seen.insert(a.id.clone()) {
                    continue;
                }
                next.push(a.id.clone());
                out.push(a);
            }
        }
        frontier = next;
    }
    if out.iter().any(|a| a.at.is_nan()) {
        return fwd("an act whose `at` isn't a number");
    }
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(out)
}

/// `closed_starts(acts, key)`: which starts among `acts` are over.
pub(crate) fn closed_starts(acts: &[&Act]) -> HashSet<String> {
    let execution = |a: &Act| a.execution.clone().filter(|e| !e.is_empty());
    let starts: HashMap<&str, &Act> = acts
        .iter()
        .filter(|a| a.is(STARTED) && execution(a).is_some())
        .map(|a| (a.id.as_str(), *a))
        .collect();
    let mut latest: HashMap<String, (i64, f64)> = HashMap::new();
    let mut named: HashSet<&str> = HashSet::new();
    for end in acts.iter().filter(|a| is_end(a)) {
        let Some(instance) = execution(end) else {
            continue;
        };
        let own = end
            .caused_by
            .as_deref()
            .and_then(|cause| starts.get(cause).copied());
        let mark = key(own.unwrap_or(end));
        let held = latest.entry(instance.clone()).or_insert(mark);
        if *held < mark {
            *held = mark;
        }
        if let Some(own) = own
            && execution(own) == Some(instance)
        {
            named.insert(own.id.as_str());
        }
    }
    let mut out = HashSet::new();
    for start in starts.values() {
        let instance = execution(start).expect("kept starts have an execution");
        if let Some(mark) = latest.get(&instance)
            && (named.contains(start.id.as_str()) || key(start) < *mark)
        {
            out.insert(start.id.clone());
        }
    }
    out
}

/// `_runs(own, runtime, order)`: the runs open by the record, those an earlier end left orphaned,
/// and which open ones this process observes (`None`: could not be asked).
fn runs<'a>(
    own: &'a [Act],
    observed: &Observed,
) -> (Vec<&'a Act>, Vec<&'a Act>, Option<Vec<String>>) {
    let started: Vec<&Act> = own
        .iter()
        .filter(|a| a.is(STARTED) && a.execution.as_deref().is_some_and(|e| !e.is_empty()))
        .collect();
    let ends: Vec<&Act> = own
        .iter()
        .filter(|a| is_end(a) && a.execution.as_deref().is_some_and(|e| !e.is_empty()))
        .collect();
    let last_end = newest(ends.iter().copied());
    let mut both = started.clone();
    both.extend(ends.iter().copied());
    let done = closed_starts(&both);
    let unended: Vec<&Act> = started.into_iter().filter(|a| !done.contains(&a.id)).collect();
    // LIVE BY ITS HANDLE, OR BY THE RUN ITSELF: a run this process holds, that has not ended and
    // that MARS reports running, is observed in progress whatever its handle's liveness says
    // (`runtime["runs"]` is what decides "running", `web._runtime_observation`). ops-delegated: a
    // child whose run the front held and reported running read "started-no-end".
    // As Python's `_runs`: nothing is observed where no handle could be asked (`instances` None).
    let live = |a: &Act| -> bool {
        let Some(instances) = observed.instances.as_ref() else {
            return false;
        };
        let by_handle = a
            .execution
            .as_deref()
            .and_then(|e| instances.get(e))
            .is_some_and(|l| LIVE.contains(&l.as_str()));
        let by_run = observed.runs.as_ref().is_some_and(|runs| {
            runs.get(&a.id).is_some_and(|o| {
                o.get("running").is_some_and(Py::truthy)
                    && o.get("ended_at").is_none_or(|e| matches!(e, Py::None))
            })
        });
        by_handle || by_run
    };
    let open: Vec<&Act> = unended
        .iter()
        .copied()
        .filter(|a| last_end.is_none_or(|e| key(a) > key(e)) || live(a))
        .collect();
    let orphaned: Vec<&Act> = unended
        .iter()
        .copied()
        .filter(|a| !open.iter().any(|o| o.id == a.id))
        .collect();
    let seen = observed.instances.as_ref().map(|_| {
        open.iter()
            .filter(|a| live(a))
            .filter_map(|a| a.execution.clone())
            .collect()
    });
    (open, orphaned, seen)
}

/// `_ended_word(last)`.
fn ended_word(last: &Act) -> R<String> {
    if last.is(RETURNED) {
        return Ok("returned".into());
    }
    if last.is(RECOVERED) {
        return Ok("recovered".into());
    }
    match last.detail_get("terminal")? {
        Some(Py::Str(t)) if !t.is_empty() => Ok(t.clone()),
        Some(v) if v.truthy() => fwd("a run end whose terminal isn't text"),
        _ if says(last, "before_execution_started")? => Ok("failed-before-start".into()),
        _ => Ok("failed".into()),
    }
}

/// `_child_view`: a child's state as it may be shown, its source, the end act write order picked
/// and why the record holds it, if it does.
fn child_view(
    r: &mut Reading<'_, '_, '_>,
    c: &Child,
    observed: &Observed,
) -> R<(String, &'static str, Option<Act>, Option<&'static str>)> {
    if c.state == "not-ended" {
        return Ok((c.state.clone(), RECORDED, None, None));
    }
    let own = r.own(&c.expectation)?;
    let last = newest(own.iter().filter(|a| is_end(a))).cloned();
    if c.state != "running" {
        let shown = match &last {
            Some(last) => ended_word(last)?,
            None => c.state.clone(),
        };
        return Ok((shown, RECORDED, last, None));
    }
    let (open, orphaned, seen) = runs(&own, observed);
    if seen.is_some_and(|s| !s.is_empty()) {
        return Ok(("running".into(), RUNTIME, last, None));
    }
    if observed.held_for.contains(&c.expectation) {
        return Ok(("running".into(), RUNTIME, last, None));
    }
    if !open.is_empty() {
        return Ok(("started-no-end".into(), RECORDED, last, None));
    }
    let hold = if orphaned.is_empty() {
        "unnamed-handle"
    } else {
        "orphan"
    };
    let shown = match &last {
        Some(last) => ended_word(last)?,
        None => "not-ended".into(),
    };
    Ok((shown, RECORDED, last, Some(hold)))
}

/// `_persona(cv, expectation, order)`: the Persona the latest act that put a carrier on it named.
pub(crate) fn persona(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Py> {
    let mut acts: Vec<Act> = rec
        .children(expectation)?
        .into_iter()
        .filter(|a| a.is(ASSIGNED) && a.about.truthy())
        .collect();
    if let Some(exp) = rec.act(Some(expectation))?
        && let Some(parent) = exp.caused_by.filter(|p| !p.is_empty())
    {
        acts.extend(rec.delegations_of(&parent, expectation)?);
    }
    acts.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal));
    Ok(match acts.last() {
        Some(last) => last.detail_get("persona")?.cloned().unwrap_or(Py::None),
        None => Py::None,
    })
}

/// `_activity(cv, expectation, order)`.
fn activity(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Py> {
    let mut acts: Vec<Act> = Vec::new();
    for a in rec.children(expectation)? {
        if a.is(ASSIGNED) && a.detail_get("activity")?.is_some() {
            acts.push(a);
        }
    }
    acts.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal));
    if let Some(last) = acts.last() {
        return Ok(last.detail_get("activity")?.cloned().unwrap_or(Py::None));
    }
    Ok(match rec.act(Some(expectation))? {
        Some(exp) => exp.detail_get("activity")?.cloned().unwrap_or(Py::None),
        None => Py::None,
    })
}

/// One delegated child as the status itemises it.
struct Kid {
    py: Py,
    expectation: String,
    carrier: Option<String>,
    carrier_alias: Option<String>,
    state: String,
    source: &'static str,
    record_state: String,
    required: bool,
    number: Py,
    hold: Option<&'static str>,
    last_act_key: Option<(i64, f64)>,
}

/// `completion.one_line(value, limit)` of a value that is text, nothing, or a list of text.
fn one_line(value: Option<&Py>, limit: usize) -> R<String> {
    let text = match value {
        None | Some(Py::None) => String::new(),
        Some(Py::Str(s)) => s.clone(),
        Some(Py::List(items)) => {
            let mut parts = Vec::with_capacity(items.len());
            for i in items {
                match i {
                    Py::Str(s) => parts.push(s.clone()),
                    _ => return fwd("a claim's words that aren't text"),
                }
            }
            parts.join("; ")
        }
        Some(_) => return fwd("a claim's words that aren't text"),
    };
    Ok(crate::outcomes::claim_line(&text, limit))
}

/// `completion.label_text(value, limit=120)`.
fn label_text(value: Option<&Py>) -> R<String> {
    let first = one_line(value, 480)?;
    let kept: String = first
        .chars()
        .filter(|c| !matches!(c, '`' | '*' | '_' | '#' | '>' | '[' | ']' | '|' | '~' | '<'))
        .collect();
    Ok(crate::outcomes::claim_line(&kept, 120))
}

/// `completion.claim_view(cv, expectation, own=own)`, with the claim act's write position, which
/// `trunk_status` compares with the last run's.
pub(crate) fn claim_view(
    rec: &mut Rec<'_, '_>,
    exp: &Act,
    own: &[Act],
    now: f64,
) -> R<Option<(Py, (i64, f64))>> {
    let claims: Vec<&Act> = own
        .iter()
        .filter(|a| a.is(OUTCOME_CLAIMED) && a.caused_by.as_deref() == Some(exp.id.as_str()))
        .collect();
    let Some(c) = claims.iter().copied().max_by_key(|a| a.seq) else {
        return Ok(None);
    };
    let result = c.detail_get("result")?.cloned().unwrap_or(Py::None);
    let mut recorded = Py::None;
    let mut reasons = Py::List(Vec::new());
    let word = result.as_str().unwrap_or("").to_owned();
    let names_claim = |a: &Act, field: &str| -> bool {
        a.detail_get(field).ok().flatten().and_then(Py::as_str) == Some(c.id.as_str())
    };
    if word == "partly" || word == "not-met" {
        recorded = Py::str(&word);
    } else if own.iter().any(|a| a.is(MET) && names_claim(a, "reconciled_from")) {
        recorded = Py::str("met");
    } else if let Some(last) = own
        .iter()
        .filter(|a| a.is(OUTCOME_PENDING) && names_claim(a, "claim"))
        .max_by_key(|a| a.seq)
    {
        recorded = Py::str("pending");
        reasons = match last.detail_get("reasons")? {
            None => Py::List(Vec::new()),
            Some(Py::List(items)) => Py::List(items.clone()),
            Some(v) if !v.truthy() => Py::List(Vec::new()),
            Some(_) => return fwd("pending reasons that aren't a list"),
        };
    }
    let mut out = pyjson::dict([("act", Py::str(&c.id)), ("result", result.clone())]);
    if word == "partly" {
        let owner_wait = c.detail_text("owner_wait")?;
        out.set(
            "continuation",
            super::continuation(rec, exp, owner_wait.as_deref(), now)?,
        );
        out.set(
            "no_continuation_at_claim",
            c.detail_get("no_continuation")?.cloned().unwrap_or(Py::None),
        );
    }
    out.set("summary", Py::str(one_line(c.detail_get("summary")?, 1000)?));
    out.set(
        "evidence",
        match c.detail_get("evidence")? {
            None => Py::List(Vec::new()),
            Some(Py::List(items)) => Py::List(items.clone()),
            Some(v) if !v.truthy() => Py::List(Vec::new()),
            Some(_) => return fwd("claim evidence that isn't a list"),
        },
    );
    out.set(
        "claimed_by",
        c.detail_get("claimed_by")?.cloned().unwrap_or(Py::None),
    );
    let participant = match c.detail_get("participant")? {
        Some(p) if p.truthy() => p.clone(),
        _ => opt(&c.actor),
    };
    out.set("participant", participant);
    out.set("via", c.detail_get("via")?.cloned().unwrap_or(Py::None));
    out.set("at", Py::Float(c.at));
    out.set("recorded", recorded);
    out.set("reasons", reasons);
    Ok(Some((out, key(c))))
}

/// The first of the greatest by `at or 0`.
fn latest_by_at<'a>(acts: impl Iterator<Item = &'a Act>) -> Option<&'a Act> {
    let at = |a: &Act| if a.at.is_nan() { 0.0 } else { a.at };
    acts.fold(None::<&Act>, |best, a| match best {
        Some(b) if at(b) >= at(a) => Some(b),
        _ => Some(a),
    })
}

/// `dispatch.held_now(own)`: the hold a request is in now, and its release, or `None`.
fn held_now(own: &[Act]) -> R<Option<(Act, Option<Act>)>> {
    let Some(hold) = latest_by_at(own.iter().filter(|a| a.is(DISPATCH_HELD))) else {
        return Ok(None);
    };
    let after: Vec<&Act> = own
        .iter()
        .filter(|a| !a.at.is_nan() && a.at >= hold.at && a.id != hold.id)
        .collect();
    if after.iter().any(|a| a.is(STARTED) || a.is(FAILED)) {
        return Ok(None);
    }
    let mut mine = Vec::new();
    for a in after {
        if a.about_has(&hold.id)? {
            mine.push(a);
        }
    }
    if mine.iter().any(|a| a.is(DISPATCH_HOLD_ENDED)) {
        return Ok(None);
    }
    let released = latest_by_at(mine.into_iter().filter(|a| a.is(DISPATCH_RELEASED))).cloned();
    Ok(Some((hold.clone(), released)))
}

/// `consent_stopped_run(cv, last_run, last_end)`.
fn consent_stopped(
    rec: &mut Rec<'_, '_>,
    last_run: Option<&Act>,
    last_end: Option<&Act>,
) -> R<Option<&'static str>> {
    let (Some(run), Some(end)) = (last_run, last_end) else {
        return Ok(None);
    };
    if end.caused_by.as_deref() != Some(run.id.as_str()) {
        return Ok(None);
    }
    let under = rec.children(&run.id)?;
    if !under.iter().any(|a| a.is(HISTORICAL_RESTART_ASKED))
        || under.iter().any(|a| a.is("execution-stop-asked"))
    {
        return Ok(None);
    }
    let mut held = false;
    let parent = run.caused_by.clone().unwrap_or_default();
    for a in rec.children(&parent)? {
        if a.is(HISTORICAL_RESTART_HELD) && a.detail_get("run")?.and_then(Py::as_str) == Some(run.id.as_str())
        {
            held = true;
        }
    }
    Ok(Some(if held {
        "restarts held at the limit for the owner"
    } else {
        "the restart did not start"
    }))
}

/// `_hands_off_word(value)`: the `worker.HANDS_OFF` operation recorded tool words name.
fn hands_off_word(value: Option<&Py>) -> R<Option<&'static str>> {
    let text = match value {
        None | Some(Py::None) => String::new(),
        Some(Py::Str(s)) => s.clone(),
        Some(v) if !v.truthy() => String::new(),
        Some(_) => return fwd("tool words that aren't text"),
    };
    let Some(lower) = mentis_ops::python::lower(mentis_ops::python::strip(&text)) else {
        return fwd("tool words whose lower case Python decides");
    };
    // re.sub(r"[^a-z0-9]+", "_", ...).strip("_")
    let mut word = String::new();
    let mut gap = false;
    for ch in lower.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if gap {
                word.push('_');
                gap = false;
            }
            word.push(ch);
        } else {
            gap = true;
        }
    }
    let word = word.trim_matches('_');
    for op in HANDS_OFF {
        if word == op || word.ends_with(&format!("_{op}")) {
            return Ok(Some(op));
        }
    }
    Ok(None)
}

fn hands_off_in(values: &[Option<&Py>]) -> R<Option<&'static str>> {
    for v in values {
        if let Some(op) = hands_off_word(*v)? {
            return Ok(Some(op));
        }
    }
    Ok(None)
}

/// A failed call's own time, `call.get("first_at") or act.get("at") or 0`.
fn first_at(call: &Py, act_at: f64) -> R<f64> {
    match call.get("first_at") {
        Some(Py::Float(x)) if *x != 0.0 => Ok(*x),
        Some(Py::Int(d)) if d != "0" => d
            .parse()
            .or_else(|_| fwd("a call time this can't read")),
        Some(v) if v.truthy() => fwd("a call time that isn't a number"),
        _ => Ok(act_at),
    }
}

/// `_failed_handoff_from_acts(standing, own)`: an authorised delegate call that failed and made no
/// delegation in the claiming run.
fn failed_handoff_from_acts(standing: &Py, own: &[Act]) -> R<Option<Py>> {
    let result = standing.get("result").and_then(Py::as_str).unwrap_or("");
    if result != "partly" && result != "not-met" {
        return Ok(None);
    }
    if result == "partly"
        && standing
            .get("continuation")
            .and_then(|c| c.get("recorded"))
            .is_some_and(Py::truthy)
    {
        return Ok(None);
    }
    let Some(execution) = standing
        .get("claimed_by")
        .filter(|c| c.truthy())
        .and_then(Py::as_str)
        .map(str::to_owned)
    else {
        return Ok(None);
    };
    let at = |a: &Act| if a.at.is_nan() { 0.0 } else { a.at };
    let mut allowed: HashMap<&'static str, Vec<&Act>> = HashMap::new();
    // (act, operation, failed_at, anchor_at)
    let mut failures: Vec<(&Act, &'static str, f64, Option<f64>)> = Vec::new();
    for act in own {
        if act.execution.as_deref() != Some(execution.as_str()) {
            continue;
        }
        if act.is("operation-answered") {
            let operation = act.detail_get("operation")?;
            let field = |k: &str| operation.filter(|o| o.is_dict()).and_then(|o| o.get(k));
            let handoff = hands_off_in(&[
                field("tool"),
                field("tool_label"),
                field("summary"),
                field("command"),
            ])?;
            if act.detail_get("answer")?.and_then(Py::as_str) == Some("allowed")
                && let Some(handoff) = handoff
            {
                allowed.entry(handoff).or_default().push(act);
            }
        } else if act.is("operations-observed") || act.is("result-returned") {
            let observed = act.is("operations-observed");
            let calls = act.detail_get(if observed { "calls" } else { "tool_calls" })?;
            let Some(Py::List(calls)) = calls else {
                continue;
            };
            for call in calls {
                if !call.is_dict() || call.get("status").and_then(Py::as_str) != Some("failed") {
                    continue;
                }
                let Some(handoff) =
                    hands_off_in(&[call.get("name"), call.get("title"), call.get("kind")])?
                else {
                    continue;
                };
                if observed {
                    let failed_at = first_at(call, at(act))?;
                    failures.push((act, handoff, failed_at, Some(failed_at)));
                } else {
                    failures.push((act, handoff, at(act), None));
                }
            }
        }
    }
    let mut authorised: Vec<(&Act, &'static str, f64, f64)> = Vec::new();
    for (act, op, failed_at, anchor) in failures {
        let latest = latest_by_at(
            allowed
                .get(op)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .copied()
                .filter(|a| at(a) <= failed_at),
        );
        let Some(latest) = latest else {
            continue;
        };
        authorised.push((act, op, failed_at, anchor.unwrap_or(at(latest))));
    }
    let Some(&(failed_act, op, _, anchor)) =
        authorised
            .iter()
            .fold(None::<&(&Act, &str, f64, f64)>, |best, row| match best {
                Some(b) if b.2 >= row.2 => Some(b),
                _ => Some(row),
            })
    else {
        return Ok(None);
    };
    if own.iter().any(|a| {
        a.is(DELEGATED) && a.execution.as_deref() == Some(execution.as_str()) && at(a) >= anchor
    }) {
        return Ok(None);
    }
    let summary = label_text(standing.get("summary"))?;
    let remaining = if summary.is_empty() {
        "remaining work was not named".to_owned()
    } else {
        summary
    };
    Ok(Some(pyjson::dict([
        ("operation", Py::str(op)),
        ("execution", Py::str(&execution)),
        ("observed", Py::str(&failed_act.id)),
        ("remaining", Py::str(remaining)),
    ])))
}

/// `expectation_state` of each, at its full width (`mentis_ops::expectation_states`), read through
/// the `Rec`'s own source.
pub(crate) fn full_states(
    rec: &mut Rec<'_, '_>,
    ids: Vec<String>,
) -> R<HashMap<String, mentis_ops::expectation_states::ExpectationState>> {
    use mentis_ops::ReadOp;
    let asked = mentis_ops::ReadRequest {
        args: mentis_ops::expectation_states::ExpectationStatesArgs { ids },
        cursor: None,
        limit: None,
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
    };
    let mut scope = rec.scope();
    match mentis_ops::expectation_states::ExpectationStates.read(&mut scope, &asked) {
        Ok(answer) => Ok(answer
            .rows
            .into_iter()
            .map(|s| (s.expectation.clone(), s))
            .collect()),
        // A READ THAT FAILED (the scope ran out, SQLite) is the read's failure, as every other read
        // through this `Rec` says it: a kept build reads an item whose scope ran out again alone.
        Err(mentis_ops::OpError::Record(e)) => Err(crate::artifacts::Stop::Write(
            mentis_record::write::WriteError::Refused { detail: e.to_string() },
        )),
        Err(_) => fwd("an expectation state this does not word"),
    }
}

fn stored(value: &mentis_ops::stored::Stored) -> R<Py> {
    match pyjson::loads(value.text()) {
        Some(v) => Ok(v),
        None => fwd("a stored value this can't read"),
    }
}

/// `len(st["options"] or ())`.
fn how_many(options: &mentis_ops::stored::Stored) -> R<i64> {
    let v = stored(options)?;
    if !v.truthy() {
        return Ok(0);
    }
    Ok(match &v {
        Py::List(items) => items.len() as i64,
        Py::Dict(fields) => fields.len() as i64,
        Py::Str(text) => text.chars().count() as i64,
        _ => return fwd("options that have no length"),
    })
}

fn key_py(k: (i64, f64)) -> Py {
    Py::List(vec![Py::int(k.0), Py::Float(k.1)])
}

fn newest_key(keys: impl Iterator<Item = (i64, f64)>) -> Option<(i64, f64)> {
    keys.fold(None::<(i64, f64)>, |best, k| match best {
        Some(b) if b >= k => Some(b),
        _ => Some(k),
    })
}

/// `trunk_status(cv, expectation, viewer=viewer, runtime=observed)`, as far as a work item reads
/// it, at `now` (a claim's continuation reads a detached helper's deadline against it).
pub(crate) fn trunk_status(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    viewer: Option<&str>,
    observed: &Observed,
    now: f64,
) -> R<Status> {
    let mut at = std::time::Instant::now();
    let Some(exp) = rec.act(Some(expectation))? else {
        return fwd("work naming something that is not a request");
    };
    let mut everything = vec![exp.clone()];
    everything.extend(descendants(rec, expectation)?);
    let exp_ids: Vec<String> = everything
        .iter()
        .filter(|a| a.is("expectation-recorded"))
        .map(|a| a.id.clone())
        .collect();
    at = crate::work_items::project::section(12, at);
    let states = full_states(rec, exp_ids)?;
    at = crate::work_items::project::section(13, at);
    let Some(s) = states.get(expectation) else {
        return fwd("a request whose state this does not word");
    };
    let carrier = s.expected_of.clone();
    let carrier_alias = alias_text(rec, carrier.as_deref())?;
    let mut r = Reading::new(rec);
    let own = r.own(expectation)?;
    at = crate::work_items::project::section(14, at);

    // -- children ----------------------------------------------------------
    let waiting = r.waiting(expectation)?;
    at = crate::work_items::project::section(15, at);
    let required: HashSet<String> = waiting
        .required
        .iter()
        .map(|c| c.expectation.clone())
        .collect();
    let mut kids: Vec<Kid> = Vec::new();
    for d in &s.delegations {
        let child = match d.expectation.string() {
            Ok(Some(child)) if !child.is_empty() => child,
            Ok(_) => continue,
            Err(_) => return fwd("a delegation naming something that isn't an id"),
        };
        let c = r.child(&child)?;
        let (shown, source, shown_end, hold) = child_view(&mut r, &c, observed)?;
        let child_exp = r.rec.act(Some(&child))?;
        let c_alias = alias_text(r.rec, c.carrier.as_deref())?;
        let child_own = r.own(&child)?;
        let Some(last_act_key) = newest_key(child_exp.iter().chain(child_own.iter()).map(key))
        else {
            return fwd("a child with no act at all");
        };
        let turn = child_exp.as_ref().and_then(|a| a.turn.clone());
        let n = number(r.rec, turn.as_deref())?;
        let mut py = pyjson::dict([
            ("expectation", Py::str(&c.expectation)),
            ("carrier", opt(&c.carrier)),
            ("carrier_alias", Py::opt_str(c_alias.as_deref())),
            ("persona", persona(r.rec, &child)?),
            ("activity", activity(r.rec, &child)?),
            ("state", Py::str(&shown)),
            ("source", Py::str(source)),
            ("record_state", Py::str(&c.state)),
            ("required", Py::Bool(required.contains(&c.expectation))),
            ("turn", opt(&turn)),
            ("number", n.clone()),
            (
                "ended_at",
                match &shown_end {
                    Some(end) => Py::Float(end.at),
                    None => opt_at(c.ended_at),
                },
            ),
            (
                "because",
                match &shown_end {
                    Some(end) => opt(&end.because),
                    None => opt(&c.because),
                },
            ),
            ("hold", hold.map_or(Py::None, Py::str)),
            ("last_act_key", key_py(last_act_key)),
            ("claimed_met", Py::Bool(!c.claimed_met_by.is_empty())),
        ]);
        if c.state == "returned"
            && c.claimed_met_by.is_empty()
            && crate::outcomes::claims_of(r.rec, &child)?.is_empty()
        {
            let to = carrier_alias
                .as_deref()
                .filter(|a| !a.is_empty())
                .unwrap_or("the work it came from");
            py.set("words", Py::str(format!("Returned to {to}")));
        }
        py.set("resume_on_return", Py::Bool(c.resume_on_return));
        kids.push(Kid {
            py,
            expectation: c.expectation.clone(),
            carrier: c.carrier.clone(),
            carrier_alias: c_alias,
            state: shown,
            source,
            record_state: c.state.clone(),
            required: required.contains(&c.expectation),
            number: n,
            hold,
            last_act_key: Some(last_act_key),
        });
    }
    at = crate::work_items::project::section(16, at);
    let mut counts: Vec<(String, i64)> = Vec::new();
    let mut count_sources: Vec<(String, &'static str)> = Vec::new();
    for k in &kids {
        match counts.iter_mut().find(|(s, _)| s == &k.state) {
            Some((_, n)) => *n += 1,
            None => counts.push((k.state.clone(), 1)),
        }
        match count_sources.iter_mut().find(|(s, _)| s == &k.state) {
            Some((_, src)) => *src = k.source,
            None => count_sources.push((k.state.clone(), k.source)),
        }
    }

    // -- what the viewer owes, anywhere under this work -----------------------
    let mut owed_rows: Vec<Py> = Vec::new();
    let mut owed_decision = false;
    if let Some(viewer) = viewer {
        for a in everything.iter().filter(|a| a.is("expectation-recorded")) {
            let Some(st) = states.get(&a.id) else {
                return fwd("a request under the work whose state this does not word");
            };
            if st.expected_of.as_deref() != Some(viewer) || st.response_present {
                continue;
            }
            let expects = stored(&st.expects)?;
            owed_decision |= expects.as_str() == Some("decision");
            let n = number(r.rec, a.turn.as_deref())?;
            let asked_by_alias = alias(r.rec, st.requested_by.as_deref())?;
            owed_rows.push(pyjson::dict([
                ("expectation", Py::str(&a.id)),
                ("expects", expects),
                ("turn", opt(&a.turn)),
                ("number", n),
                ("conversation", opt(&a.conversation)),
                ("asked_by", opt(&st.requested_by)),
                ("asked_by_alias", asked_by_alias),
                ("because", opt(&st.because)),
                ("options", Py::int(how_many(&st.options)?)),
                ("at", Py::Float(a.at)),
            ]));
        }
    }
    let you_owe = match viewer {
        None => f(
            Py::None,
            UNKNOWN,
            Some("nobody said who is looking, so what they owe cannot be said".into()),
            vec![],
        ),
        Some(_) => f(
            Py::List(owed_rows.clone()),
            COMPUTED,
            Some(
                "expectations under this work whose current carrier is you and that nobody has \
                 answered"
                    .into(),
            ),
            vec![],
        ),
    };

    at = crate::work_items::project::section(17, at);
    // -- runs ---------------------------------------------------------------
    let (open_runs, _orphaned, seen) = runs(&own, observed);
    let open_runs = !open_runs.is_empty();
    let last_run = newest(own.iter().filter(|a| a.is(STARTED))).cloned();
    let last_end = newest(own.iter().filter(|a| is_end(a))).cloned();
    let last_resumed = newest(own.iter().filter(|a| a.is(RESUMED))).cloned();
    let consent = consent_stopped(r.rec, last_run.as_ref(), last_end.as_ref())?;
    let held_for_deployment = held_now(&own)?;

    // -- continuations: this work running under another request ------------
    let mut continuations: Vec<Py> = Vec::new();
    let mut continuing: Vec<(String, Option<String>, Py)> = Vec::new();
    for c in r.continuations_of(expectation)? {
        let Some(cs) = states.get(&c) else {
            return fwd("a continuation whose state this does not word");
        };
        let word = if !cs.durable_open.is_empty() || observed.held_for.contains(&c) {
            "running".to_owned()
        } else if r.continuation_pending(&c)? {
            "dispatched".to_owned()
        } else {
            r.child(&c)?.state
        };
        let ca = r.rec.act(Some(&c))?;
        let c_alias = alias_text(r.rec, cs.expected_of.as_deref())?;
        let n = number(r.rec, ca.as_ref().and_then(|a| a.turn.as_deref()))?;
        if word == "running" || word == "dispatched" {
            continuing.push((word.clone(), c_alias.clone(), n.clone()));
        }
        continuations.push(pyjson::dict([
            ("expectation", Py::str(&c)),
            ("state", Py::str(&word)),
            ("carrier", opt(&cs.expected_of)),
            ("carrier_alias", Py::opt_str(c_alias.as_deref())),
            ("number", n),
        ]));
    }

    // by the RECORD's word, which `claim_resumption` reads
    let held: Vec<&Kid> = kids
        .iter()
        .filter(|k| k.required && (k.record_state == "running" || k.record_state == "not-ended"))
        .collect();
    let holding: Vec<&Kid> = held.iter().copied().filter(|k| k.hold.is_some()).collect();
    let outstanding: Vec<&Kid> = held
        .iter()
        .copied()
        .filter(|k| matches!(k.state.as_str(), "running" | "started-no-end" | "not-ended"))
        .collect();
    let since = newest_key(holding.iter().filter_map(|k| k.last_act_key));
    let parent_moved = since.is_some_and(|since| {
        own.iter()
            .any(|a| (a.is(STARTED) || a.is(RESUMED) || is_end(a)) && key(a) > since)
    });
    let held_by_orphan: Vec<&Kid> = if parent_moved {
        Vec::new()
    } else {
        holding
            .iter()
            .copied()
            .filter(|k| !outstanding.iter().any(|o| o.expectation == k.expectation))
            .collect()
    };

    // -- holds: a recovered child or awaited run, an interruption ------------
    let mut line: Vec<Act> = own.clone();
    for c in r.line(expectation)? {
        line.extend(r.own(&c)?);
    }
    let (by_recovery, by_interruption) = holds(&mut r, &waiting, &line)?;
    let recovered_names = names_of(r.rec, &by_recovery)?;
    let interrupted_names = names_of(r.rec, &by_interruption)?;
    let mut by_person = Vec::new();
    if !by_recovery.is_empty() {
        by_person.push(format!(
            "the result of {recovered_names} came back by recovery"
        ));
    }
    if !by_interruption.is_empty() {
        by_person.push(format!("the run of {interrupted_names} was interrupted"));
    }
    let held_by_person = by_person.join(" and ");
    let open_decisions = waiting.decisions.iter().filter(|d| !d.answered).count();
    let mut others: Vec<String> = Vec::new();
    for d in waiting.decisions.iter().filter(|d| !d.answered) {
        if d.owed_by.as_deref() != viewer {
            others.push(
                alias_text(r.rec, d.owed_by.as_deref())?
                    .filter(|a| !a.is_empty())
                    .unwrap_or_else(|| "nobody".into()),
            );
        }
    }
    others.sort();
    others.dedup();
    let mut awaits: Vec<Py> = Vec::new();
    let mut open_awaits: Vec<String> = Vec::new();
    let mut first_open_name: Option<String> = None;
    for w in &waiting.awaited {
        let mut py = w.py();
        let w_alias = alias_text(r.rec, w.carrier.as_deref())?;
        py.set("carrier_alias", Py::opt_str(w_alias.as_deref()));
        let mut claimed = Vec::new();
        for c in &w.claimed_by {
            claimed.push(alias(r.rec, Some(c))?);
        }
        py.set("claimed_by_alias", Py::List(claimed));
        let wa = r.rec.act(Some(&w.expectation))?;
        let n = number(r.rec, wa.as_ref().and_then(|a| a.turn.as_deref()))?;
        py.set("number", n.clone());
        if !w.ended {
            if first_open_name.is_none() {
                first_open_name = Some(work_name(w_alias.as_deref(), &n));
            }
            open_awaits.push(w.expectation.clone());
        }
        awaits.push(py);
    }

    // The last section's fresh Instant is not read again; record its measurement without
    // assigning it (the compiler sees the assignment as dead).
    crate::work_items::project::section(18, at);
    // -- the agent's claim, and whether review verified it ------------------
    let claimed = claim_view(r.rec, &exp, &own, now)?;
    let standing = match &claimed {
        Some((view, at)) if !last_run.as_ref().is_some_and(|run| key(run) > *at) => Some(view),
        _ => None,
    };
    let verified = if s.satisfied_by.is_empty() {
        None
    } else {
        crate::outcomes::review_passed_act(r.rec, &exp, &own)?
    };
    let failed_handoff = match standing {
        Some(standing) => {
            let result = standing.get("result").and_then(Py::as_str).unwrap_or("");
            let carried = result == "partly"
                && standing
                    .get("continuation")
                    .and_then(|c| c.get("recorded"))
                    .is_some_and(Py::truthy);
            let claimed_by = standing.get("claimed_by").is_some_and(Py::truthy);
            if (result == "partly" || result == "not-met")
                && !carried
                && claimed_by
                && crate::session_work::parked_over(r.rec, expectation)?.is_none()
            {
                failed_handoff_from_acts(standing, &own)?
            } else {
                None
            }
        }
        None => None,
    };
    let mut returned_to: Option<String> = None;
    if let Some(parent) = exp.caused_by.as_deref().filter(|p| !p.is_empty())
        && let Some(parent_exp) = r.rec.act(Some(parent))?
        && parent_exp.is("expectation-recorded")
    {
        let mut delegated_here = false;
        for a in r.rec.delegations_of(parent, expectation)? {
            if a.about_first()?.and_then(Py::as_str) == Some(expectation) {
                delegated_here = true;
            }
        }
        if delegated_here {
            // who carries the parent, as its state says it (`assigned_carrier`), read alone: its
            // state whole reads all the parent's acts, its runs among them
            // and, as Python's `expectation_state(parent)` raising, none where its state can't
            // be read (`resumption::state_readable`, R3-F3)
            let carrier = if crate::resumption::state_readable(r.rec, &parent_exp).unwrap_or(false) {
                crate::session_work::assigned_carrier(r.rec, &parent_exp)
                    .ok()
                    .and_then(|(carrier, _)| carrier)
                    .filter(|c| !c.is_empty())
            } else {
                None
            };
            let shown = match carrier {
                Some(c) => alias_text(r.rec, Some(&c))?,
                None => None,
            };
            returned_to = Some(
                shown
                    .filter(|a| !a.is_empty())
                    .unwrap_or_else(|| "the work it came from".into()),
            );
        }
    }

    let holding_reason = hold_reason(&holding);
    let orphan_reason = hold_reason(&held_by_orphan);
    let state = state_of(
        &mut r,
        StateInputs {
            s,
            own: &own,
            observed,
            open_runs,
            seen,
            held_for_deployment,
            standing,
            verified,
            failed_handoff,
            waiting: &waiting,
            continuing: &continuing,
            owed_decision: (!owed_rows.is_empty()).then_some(owed_decision),
            others: &others,
            outstanding: outstanding.len(),
            open_awaits: open_awaits.len(),
            first_open_name,
            held_by_orphan: held_by_orphan
                .iter()
                .any(|k| k.hold == Some("orphan"))
                .then_some(true)
                .or((!held_by_orphan.is_empty()).then_some(false)),
            orphan_reason,
            holding_reason,
            held_by_person,
            recovery_or_interruption: !by_recovery.is_empty() || !by_interruption.is_empty(),
            open_decisions,
            last_run: last_run.as_ref(),
            last_end: last_end.as_ref(),
            last_resumed: last_resumed.as_ref(),
            consent,
            returned_to: returned_to.as_deref(),
        },
    )?;

    // -- last recorded act ----------------------------------------------------
    let Some(last) = newest(everything.iter()).cloned() else {
        return fwd("work with no act");
    };
    let last_alias = alias(r.rec, last.actor.as_deref())?;
    let last_act = f(
        pyjson::dict([
            ("at", Py::Float(last.at)),
            ("act", Py::str(&last.act)),
            ("actor", opt(&last.actor)),
            ("actor_alias", last_alias),
            ("id", Py::str(&last.id)),
        ]),
        RECORDED,
        Some(
            "the newest act anywhere under this work. Its age is an age, not a measure of progress"
                .into(),
        ),
        vec![],
    );

    // -- the children roll-up --------------------------------------------------
    let mut shown: Vec<&Kid> = kids.iter().collect();
    shown.sort_by_key(|k| {
        (
            !k.required,
            match &k.number {
                Py::Int(d) => d.parse::<i64>().unwrap_or(0),
                _ => 0,
            },
        )
    });
    let items: Vec<Py> = shown
        .iter()
        .take(CHILDREN_SHOWN)
        .map(|k| k.py.clone())
        .collect();
    let shown_carriers: Vec<(String, Option<String>)> = shown
        .iter()
        .take(CHILDREN_SHOWN)
        .map(|k| (k.expectation.clone(), k.carrier.clone()))
        .collect();
    let mut decisions = Vec::new();
    for d in &waiting.decisions {
        let mut py = d.py();
        py.set("owed_by_alias", alias(r.rec, d.owed_by.as_deref())?);
        decisions.push(py);
    }
    let children = f(
        pyjson::dict([
            (
                "counts",
                Py::Dict(
                    counts
                        .iter()
                        .map(|(k, n)| (k.clone(), Py::int(*n)))
                        .collect(),
                ),
            ),
            (
                "count_sources",
                Py::Dict(
                    count_sources
                        .iter()
                        .map(|(k, s)| (k.clone(), Py::str(*s)))
                        .collect(),
                ),
            ),
            ("total", Py::int(kids.len())),
            ("items", Py::List(items)),
            (
                "omitted",
                Py::int(kids.len().saturating_sub(CHILDREN_SHOWN)),
            ),
            ("decisions", Py::List(decisions)),
            ("awaits", Py::List(awaits)),
            ("continuations", Py::List(continuations)),
        ]),
        COMPUTED,
        Some(
            "each count says its source: running is observed by this server now (runtime); \
             started-no-end, not-ended, returned, recovered and failed are the record's"
                .into(),
        ),
        vec![],
    );
    Ok(Status {
        state,
        you_owe,
        children,
        carrier,
        last_act,
        shown: shown_carriers,
        awaits_open: open_awaits,
        decisions: waiting
            .decisions
            .iter()
            .map(|d| (d.expectation.clone(), d.answered, d.owed_by.clone()))
            .collect(),
        kids: kids.into_iter().map(|k| k.py).collect(),
    })
}

/// `_work_name(w)`.
fn work_name(alias: Option<&str>, n: &Py) -> String {
    let who = alias.filter(|a| !a.is_empty()).unwrap_or("unassigned");
    match n {
        Py::Int(d) => format!("{who}'s work (Turn #{d})"),
        _ => format!("{who}'s work"),
    }
}

/// `_hold_reason(ks)`.
fn hold_reason(ks: &[&Kid]) -> String {
    let mut causes: Vec<&str> = ks.iter().filter_map(|k| k.hold).collect();
    causes.sort();
    causes.dedup();
    let mut names: Vec<&str> = ks
        .iter()
        .map(|k| {
            k.carrier_alias
                .as_deref()
                .filter(|a| !a.is_empty())
                .unwrap_or("a child")
        })
        .collect();
    names.sort();
    names.dedup();
    let names = names.join(" and ");
    let mut out = Vec::new();
    if causes.contains(&"orphan") {
        out.push(format!(
            "the record still counts an earlier run of {names} as open (no end recorded)"
        ));
    }
    if causes.contains(&"unnamed-handle") {
        out.push(format!(
            "the record counts {names} as running because a live execution of theirs in this \
             Conversation names no request"
        ));
    }
    out.join("; ")
}

/// `" and ".join(sorted({alias(c) or "a child" for c in carriers}))`.
fn names_of(rec: &mut Rec<'_, '_>, carriers: &[Option<String>]) -> R<String> {
    let mut names = Vec::new();
    for c in carriers {
        names.push(
            alias_text(rec, c.as_deref())?
                .filter(|a| !a.is_empty())
                .unwrap_or_else(|| "a child".into()),
        );
    }
    names.sort();
    names.dedup();
    Ok(names.join(" and "))
}

/// `recovery_hold` and `interruption_hold`, as the carriers each lists, the work's own interruption
/// left out (`trunk_status` shows that by its own last end).
#[allow(clippy::type_complexity)]
fn holds(
    r: &mut Reading<'_, '_, '_>,
    waiting: &Waiting,
    line: &[Act],
) -> R<(Vec<Option<String>>, Vec<Option<String>>)> {
    let since = line
        .iter()
        .filter(|a| a.is(STARTED) || a.is(RESUMED))
        .map(|a| a.at)
        .fold(0.0, f64::max);
    let mut recovery = Vec::new();
    for c in &waiting.required {
        if c.state == "recovered" && c.ended_at.is_some_and(|at| at != 0.0 && at > since) {
            recovery.push(c.carrier.clone());
        }
    }
    for w in &waiting.awaited {
        if w.returned.as_deref() == Some("recovered")
            && !w.met_after
            && w.returned_at.is_some_and(|at| at > since)
        {
            recovery.push(w.carrier.clone());
        }
    }
    let last = line
        .iter()
        .filter(|a| a.is(STARTED) || a.is(RESUMED))
        .map(|a| a.seq)
        .max()
        .unwrap_or(-1);
    let mut interruption = Vec::new();
    for c in &waiting.required {
        if c.state != "interrupted" {
            continue;
        }
        let Some(end) = c.ended_by.clone().filter(|e| !e.is_empty()) else {
            continue;
        };
        let start = r.rec.act(Some(&end))?.and_then(|end| end.caused_by);
        let at = match start {
            Some(start) => r.rec.act(Some(&start))?.map_or(-1, |a| a.seq),
            None => -1,
        };
        if at > last {
            interruption.push(c.carrier.clone());
        }
    }
    for w in &waiting.awaited {
        if w.returned.as_deref() != Some("interrupted") || w.met_after {
            continue;
        }
        let Some(end) = w.returned_by.clone().filter(|e| !e.is_empty()) else {
            continue;
        };
        if r.rec.act(Some(&end))?.map_or(-1, |a| a.seq) > last {
            interruption.push(w.carrier.clone());
        }
    }
    Ok((recovery, interruption))
}

/// What `trunk_status`'s state cascade reads.
struct StateInputs<'a> {
    s: &'a mentis_ops::expectation_states::ExpectationState,
    own: &'a [Act],
    observed: &'a Observed,
    open_runs: bool,
    /// `observed` in `_runs`: the open runs this process observes, or `None` (not asked).
    seen: Option<Vec<String>>,
    held_for_deployment: Option<(Act, Option<Act>)>,
    standing: Option<&'a Py>,
    verified: Option<Act>,
    failed_handoff: Option<Py>,
    waiting: &'a Waiting,
    /// (state, carrier alias, number) of each continuation running or dispatched.
    continuing: &'a [(String, Option<String>, Py)],
    /// `Some(any is a decision)` when the viewer owes something under it.
    owed_decision: Option<bool>,
    /// Who owes the open decisions the viewer does not, as each reads.
    others: &'a [String],
    outstanding: usize,
    open_awaits: usize,
    first_open_name: Option<String>,
    /// `Some(any is orphaned)` while a child holds it with nothing open.
    held_by_orphan: Option<bool>,
    orphan_reason: String,
    #[allow(dead_code)]
    holding_reason: String,
    held_by_person: String,
    recovery_or_interruption: bool,
    open_decisions: usize,
    last_run: Option<&'a Act>,
    last_end: Option<&'a Act>,
    last_resumed: Option<&'a Act>,
    consent: Option<&'static str>,
    returned_to: Option<&'a str>,
}

fn label(state: &str, source: &str, why: String, label: String, extra: Vec<(&str, Py)>) -> Py {
    let mut all = vec![("label", Py::str(label))];
    all.extend(extra);
    f(Py::str(state), source, Some(why), all)
}

/// `trunk_status`'s state: the first of these the record supports.
fn state_of(r: &mut Reading<'_, '_, '_>, i: StateInputs<'_>) -> R<Py> {
    let s = i.s;
    let mut carried_under: Option<String> = None;
    for a in i.own.iter().filter(|a| a.is(MET)) {
        if let Some(under) = a.detail_get("carried_under")?.filter(|v| v.truthy()) {
            carried_under = Some(match under {
                Py::Str(u) => u.clone(),
                _ => return fwd("a carried_under that isn't an id"),
            });
            break;
        }
    }
    let met = !s.satisfied_by.is_empty();
    if met && let Some(under) = carried_under {
        let to = r.rec.act(Some(&under))?;
        let n = number(r.rec, to.as_ref().and_then(|a| a.turn.as_deref()))?;
        let suffix = match n {
            Py::Int(d) => format!(" (#{d})"),
            _ => String::new(),
        };
        return Ok(label(
            "claimed-met",
            RECORDED,
            "handed as a follow-up to work already being carried, whose carrier carries it".into(),
            format!("Handed to the work it follows up{suffix}"),
            vec![],
        ));
    }
    if met && let Some(verified) = &i.verified {
        let who = alias_text(r.rec, verified.actor.as_deref())?
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| "a reviewer".into());
        return Ok(label(
            "verified",
            RECORDED,
            "recorded met, and a review recorded a pass on it".into(),
            format!("Verified · {who}"),
            vec![],
        ));
    }
    if met {
        let mets: Vec<&Act> = i.own.iter().filter(|a| a.is(MET)).collect();
        let mut claimed_by: Vec<String> = Vec::new();
        let mut marked_by: Vec<String> = Vec::new();
        for a in &mets {
            let reconciled = a.detail_get("reconciled_from")?.is_some_and(Py::truthy);
            let Some(actor) = a.actor.clone().filter(|x| !x.is_empty()) else {
                continue;
            };
            if reconciled {
                claimed_by.push(actor);
            } else if actor != "mentis" {
                let is_participant = r.rec.entry(&actor)?.is_some_and(|e| {
                    e.family.as_deref() == Some("entry")
                        && e.def_name.as_deref() == Some("participant")
                });
                if is_participant {
                    marked_by.push(actor);
                }
            }
        }
        claimed_by.sort();
        claimed_by.dedup();
        marked_by.sort();
        marked_by.dedup();
        let (words, why) = if !claimed_by.is_empty() {
            let mut names = Vec::new();
            for c in &claimed_by {
                names.push(
                    alias_text(r.rec, Some(c))?
                        .filter(|a| !a.is_empty())
                        .unwrap_or_else(|| "somebody".into()),
                );
            }
            (
                format!("Objective met · claimed by {}", names.join(", ")),
                "its carrier claimed it met and reconciliation recorded it met. That is their \
                 claim, not a check of the work",
            )
        } else {
            let mut names = Vec::new();
            for c in &marked_by {
                names.push(crate::contribute::alias(r.rec, c)?);
            }
            (
                if names.is_empty() {
                    "Objective met".to_owned()
                } else {
                    format!("Objective met · marked by {}", names.join(", "))
                },
                "the record holds it as met",
            )
        };
        return Ok(label("claimed-met", RECORDED, why.into(), words, vec![]));
    }
    if i.open_runs && i.seen.as_ref().is_some_and(|s| !s.is_empty()) {
        return Ok(label(
            "running",
            RUNTIME,
            "a run recorded as started has no end recorded, and this server observes it in \
             progress now"
                .into(),
            "Running".into(),
            vec![],
        ));
    }
    if i.open_runs {
        let why = if i.seen.is_some() {
            "This server does not observe it running, which may only mean another process \
             started it"
                .to_owned()
        } else {
            format!(
                "What is running could not be asked: {}",
                py_str(&i.observed.why_not)
            )
        };
        return Ok(label(
            "started-no-end",
            RECORDED,
            format!("a run was recorded as started and nothing has recorded its end. {why}"),
            "Started · no end recorded".into(),
            vec![],
        ));
    }
    if let Some((hold, released)) = &i.held_for_deployment {
        let drained = match hold.detail_get("drain")? {
            Some(d) if d.truthy() => d.clone(),
            _ => Py::Dict(Vec::new()),
        };
        let reason = match drained.get("reason") {
            Some(Py::Str(r)) if !r.is_empty() => format!(" ({r})"),
            Some(v) if v.truthy() => return fwd("a drain reason that isn't text"),
            _ => String::new(),
        };
        let why = format!(
            "its start was held while the server drained for a deployment{reason}{}",
            if released.is_some() {
                "; the hold was released and no run of it is recorded yet"
            } else {
                "; it starts once the deployment is done, or on this server if the deployment \
                 does not happen"
            }
        );
        let held = pyjson::dict([
            ("hold", Py::str(&hold.id)),
            ("at", Py::Float(hold.at)),
            ("drain", drained),
            (
                "released",
                released.as_ref().map_or(Py::None, |a| Py::str(&a.id)),
            ),
            (
                "next",
                Py::str(if released.is_some() {
                    "its run records its start, or a failure"
                } else {
                    "released once when the drain ends or the next server starts, unless the \
                     owner stops, withdraws or meets the work first"
                }),
            ),
        ]);
        return Ok(label(
            "owed",
            RECORDED,
            why,
            if released.is_some() {
                "Held for a deployment · released, starting".into()
            } else {
                "Held for a deployment".into()
            },
            vec![("held_for_deployment", held)],
        ));
    }
    let result = i
        .standing
        .and_then(|st| st.get("result"))
        .and_then(Py::as_str);
    if let Some(standing) = i.standing
        && result == Some("met")
    {
        let reasons: Vec<Py> = match standing.get("reasons") {
            Some(Py::List(items)) if !items.is_empty() => items.clone(),
            _ => vec![Py::str("not yet reconciled")],
        };
        let mut said = Vec::new();
        for reason in &reasons {
            match reason {
                Py::Str(s) => said.push(s.clone()),
                _ => return fwd("a pending reason that isn't text"),
            }
        }
        return Ok(label(
            "claim-pending",
            RECORDED,
            format!(
                "its carrier claimed it met; the record has not recorded it met, because: {}",
                said.join("; ")
            ),
            format!("Claimed met · pending: {}", label_text(Some(&reasons[0]))?),
            vec![],
        ));
    }
    let detached = detached_rows(r, i.waiting)?;
    let pending: Vec<&(Option<Act>, bool, String, String)> = detached
        .iter()
        .filter(|(report, expired, _, _)| report.is_none() && !expired)
        .collect();
    if !pending.is_empty() {
        let words: Vec<&str> = pending.iter().map(|d| d.2.as_str()).collect();
        let words = words.join("; ");
        return Ok(label(
            "waiting-detached",
            RECORDED,
            words.clone(),
            words,
            vec![],
        ));
    }
    if let Some(handoff) = &i.failed_handoff {
        let words = format!(
            "Authorized delegate failed before a hand-off was recorded; remaining work: {}",
            py_str(handoff.get("remaining").unwrap_or(&Py::None))
        );
        return Ok(label(
            "handoff-failed",
            COMPUTED,
            words.clone(),
            words,
            vec![("handoff", handoff.clone())],
        ));
    }
    let carried = i
        .standing
        .and_then(|st| st.get("continuation"))
        .and_then(|c| c.get("recorded"))
        .is_some_and(Py::truthy);
    if result == Some("partly") && !carried {
        let lapsed: Vec<&(Option<Act>, bool, String, String)> =
            detached.iter().filter(|d| d.1).collect();
        let mut why = String::new();
        if !lapsed.is_empty() {
            let words: Vec<&str> = lapsed.iter().map(|d| d.2.as_str()).collect();
            why.push_str(&words.join("; "));
            why.push_str(". ");
        }
        why.push_str(NO_CONTINUATION);
        let mut extra = Vec::new();
        if !lapsed.is_empty() {
            extra.push((
                "expired",
                Py::List(lapsed.iter().map(|d| Py::str(&d.3)).collect()),
            ));
        }
        return Ok(label(
            "stopped-no-continuation",
            COMPUTED,
            why,
            if lapsed.is_empty() {
                "stopped: nothing will resume it".into()
            } else {
                "stopped: detached helper expired without a report".into()
            },
            extra,
        ));
    }
    if let Some(standing) = i.standing
        && (result == Some("partly") || result == Some("not-met"))
    {
        let summary = label_text(standing.get("summary"))?;
        let summary = if summary.is_empty() {
            "no summary given".to_owned()
        } else {
            summary
        };
        return Ok(if result == Some("partly") {
            label(
                "claimed-partly",
                RECORDED,
                "its carrier claimed it partly done; a partial claim is recorded as it stands and \
                 never becomes met"
                    .into(),
                format!("Partly done · {summary}"),
                vec![],
            )
        } else {
            label(
                "claimed-not-met",
                RECORDED,
                "its carrier claimed it not done".into(),
                format!("Not done · {summary}"),
                vec![],
            )
        });
    }
    if let Some((word, carrier_alias, n)) = i.continuing.first() {
        let mut name = "its continuation".to_owned();
        if let Py::Int(d) = n {
            name.push_str(&format!(" (Turn #{d})"));
        }
        if let Some(a) = carrier_alias.as_deref().filter(|a| !a.is_empty()) {
            name.push_str(&format!(", carried by {a}"));
        }
        let running = word == "running";
        return Ok(label(
            "continuing",
            COMPUTED,
            format!(
                "{name} is {}. That is this work running, so it is held by it: nothing that ends \
                 here meanwhile resumes it, and the continuation runs on what came back",
                if running {
                    "running"
                } else {
                    "dispatched and has not started"
                }
            ),
            if running {
                "Held by its continuation · running".into()
            } else {
                "Held by its continuation · dispatched, not started".into()
            },
            vec![],
        ));
    }
    if let Some(decision) = i.owed_decision {
        return Ok(label(
            "waiting-on-you",
            COMPUTED,
            "an expectation under this work is carried by you and unanswered".into(),
            if decision {
                "Waiting on your decision".into()
            } else {
                "Waiting on you".into()
            },
            vec![],
        ));
    }
    if !i.others.is_empty() {
        let who: Vec<String> = i.others.iter().map(|w| format!("{w}'s decision")).collect();
        return Ok(label(
            "waiting-on-decision",
            COMPUTED,
            "a decision this work asked is unanswered, and it is not yours".into(),
            format!("Waiting on {}", who.join(" and ")),
            vec![],
        ));
    }
    if i.outstanding > 0 {
        return Ok(label(
            "waiting-on-child",
            COMPUTED,
            "a child this work declared it needs back has not ended".into(),
            if i.outstanding == 1 {
                "Waiting on a child".into()
            } else {
                format!("Waiting on {} children", i.outstanding)
            },
            vec![],
        ));
    }
    if i.open_awaits > 0 {
        return Ok(label(
            "waiting-on-work",
            COMPUTED,
            "other work this work declared it waits on has not ended: not claimed met, nor -- for \
             delegated work -- had its run end"
                .into(),
            if i.open_awaits == 1 {
                format!(
                    "Waiting on {}",
                    i.first_open_name.clone().unwrap_or_default()
                )
            } else {
                format!("Waiting on {} other pieces of work", i.open_awaits)
            },
            vec![],
        ));
    }
    if let Some(orphan) = i.held_by_orphan {
        return Ok(label(
            "not-resumed",
            COMPUTED,
            format!(
                "no child it needs back is still out, but {}, so resumption does not happen by \
                 itself, and nothing of this work has run or resumed since",
                i.orphan_reason
            ),
            if orphan {
                "Not resumed · an earlier child run has no end recorded".into()
            } else {
                "Not resumed · a child is held by an unnamed run".into()
            },
            vec![],
        ));
    }
    if s.unassigned {
        return Ok(label(
            "unassigned",
            RECORDED,
            "owed, and no act assigns anybody to carry it".into(),
            "Unassigned".into(),
            vec![],
        ));
    }
    if i.recovery_or_interruption && i.open_decisions == 0 {
        return Ok(label(
            "resumable-not-resumed",
            COMPUTED,
            format!(
                "nothing it waits on is outstanding, and {} after this work last started or \
                 resumed. A recovered result or an interrupted run resumes no work, whatever \
                 else ends here, until somebody continues it",
                i.held_by_person
            ),
            "Resumable · not resumed".into(),
            vec![],
        ));
    }
    if let Some(resumed) = i.last_resumed
        && i.last_run.is_none_or(|run| key(resumed) > key(run))
    {
        return Ok(label(
            "resumed-no-run",
            RECORDED,
            "resumption was recorded and no run has been recorded since. Resumed is not \
             satisfied"
                .into(),
            "Resumed · no run since".into(),
            vec![],
        ));
    }
    if let Some(consent) = i.consent {
        return Ok(label(
            "consent-stopped",
            RECORDED,
            format!(
                "its last run was stopped because the owner narrowed what it may do without \
                 asking, and it was not restarted ({consent}); continuing it is somebody's act"
            ),
            "Stopped for a consent change · not restarted".into(),
            vec![],
        ));
    }
    if let Some(end) = i.last_end {
        if end.is(FAILED) {
            return Ok(label(
                "failed",
                RECORDED,
                end.because
                    .clone()
                    .filter(|b| !b.is_empty())
                    .unwrap_or_else(|| "its last run failed".into()),
                "Failed".into(),
                vec![],
            ));
        }
        if end.is(RECOVERED) {
            let who = alias_text(r.rec, end.actor.as_deref())?.filter(|a| !a.is_empty());
            let mut why = format!(
                "nothing in Mentis observed its last run end. {} recorded it as recovered, and \
                 the server read the run's final message from the runtime's transcript when that \
                 was recorded",
                who.as_deref().unwrap_or("Somebody")
            );
            if let Some(because) = end.because.as_deref().filter(|b| !b.is_empty()) {
                why.push_str(&format!(
                    " ({} account of why: {because})",
                    who.as_deref().unwrap_or("their")
                ));
            }
            why.push_str(". Recovered is not the same as adequate");
            return Ok(label(
                "recovered",
                RECORDED,
                why,
                "Recovered · end not observed".into(),
                vec![],
            ));
        }
        let unapplied = end.detail_get("exit_outcome_unapplied")?;
        let unc = end.detail_get("outcome_unclaimed")?.cloned();
        let unc_why = match &unc {
            Some(u @ Py::Dict(_)) => u.get("why").filter(|w| w.truthy()).cloned(),
            _ => None,
        };
        if let Some(diagnostic) = unapplied.filter(|d| d.truthy())
            && diagnostic.get("kind").and_then(Py::as_str) == Some("respond-owned")
        {
            let mut why = py_str(diagnostic.get("why").unwrap_or(&Py::None));
            if let Some(w) = &unc_why {
                why.push_str(&format!(
                    ". The accepted answer's outcome block is not a claim: {}",
                    py_str(w)
                ));
            }
            why.push_str(". Returned is not the same as adequate");
            let mut extra = vec![("exit_outcome_unapplied", diagnostic.clone())];
            if let Some(u @ Py::Dict(_)) = &unc {
                extra.push(("outcome_unclaimed", u.clone()));
            }
            return Ok(label(
                "returned",
                RECORDED,
                why,
                "Ended · exit outcome not applied".into(),
                extra,
            ));
        }
        let mut why = "its last run returned a result and nobody claimed an outcome".to_owned();
        if let Some(w) = &unc_why {
            why.push_str(&format!(
                ": the reply has an outcome block, but {}",
                py_str(w)
            ));
        }
        why.push_str(". Returned is not the same as adequate");
        let mut words = match i.returned_to {
            Some(to) => format!("Returned to {to}"),
            None => "Ended · no outcome claimed".into(),
        };
        let quoted_only = unc
            .as_ref()
            .and_then(|u| u.get("kind"))
            .and_then(Py::as_str)
            == Some("quoted-only");
        if unc_why.is_some() && !quoted_only {
            words.push_str(" · outcome block not valid");
        }
        let mut extra = Vec::new();
        if unc_why.is_some()
            && let Some(u) = &unc
        {
            extra.push(("outcome_unclaimed", u.clone()));
        }
        return Ok(label("returned", RECORDED, why, words, extra));
    }
    if s.response_present {
        return Ok(label(
            "replied",
            RECORDED,
            "the carrier replied; nothing claims it is met".into(),
            "Replied".into(),
            vec![],
        ));
    }
    if delegation_of(r, s, i.own)? {
        return pending_start(i.own);
    }
    Ok(label(
        "owed",
        RECORDED,
        "recorded as owed; nothing has started for it".into(),
        "Owed · nothing started".into(),
        vec![],
    ))
}

/// `str(value)` of text, or what it says of nothing.
fn py_str(value: &Py) -> String {
    match value {
        Py::Str(s) => s.clone(),
        Py::None => "None".into(),
        other => other.dumps(),
    }
}

/// `detached.operations(cv, parent)` as the state reads it: (report, expired, status, operation).
#[allow(clippy::type_complexity)]
fn detached_rows(
    r: &mut Reading<'_, '_, '_>,
    waiting: &Waiting,
) -> R<Vec<(Option<Act>, bool, String, String)>> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let _ = r;
    let mut out = Vec::new();
    for d in &waiting.detached {
        let expired = d.report.is_none() && now > d.deadline;
        let status = match &d.report {
            Some(report) => match report.detail_get("result")? {
                Some(Py::Str(result)) => format!("reported: {result}"),
                _ => return fwd("a detached report whose result isn't text"),
            },
            None if expired => format!(
                "expired: armed {}, no report by its deadline {}",
                pyjson::float_repr(d.arm.at),
                pyjson::float_repr(d.deadline)
            ),
            None => format!(
                "armed {}, no report yet (deadline {})",
                pyjson::float_repr(d.arm.at),
                pyjson::float_repr(d.deadline)
            ),
        };
        out.push((d.report.clone(), expired, status, d.operation.clone()));
    }
    Ok(out)
}

/// `_delegation_of(cv, expectation, exp, own) is not None`: a `work-delegated` act handed this
/// request on, under the request that caused it or one that picked it up.
fn delegation_of(
    r: &mut Reading<'_, '_, '_>,
    s: &mentis_ops::expectation_states::ExpectationState,
    own: &[Act],
) -> R<bool> {
    delegated(r.rec, &s.expectation, own)
}

/// `_delegation_of(cv, expectation, exp, own) is not None`, for any reader of the record.
pub(crate) fn delegated(rec: &mut Rec<'_, '_>, expectation: &str, own: &[Act]) -> R<bool> {
    let Some(exp) = rec.act(Some(expectation))? else {
        return Ok(false);
    };
    let mut unders: Vec<String> = Vec::new();
    if let Some(c) = exp.caused_by.clone().filter(|c| !c.is_empty()) {
        unders.push(c);
    }
    for a in own.iter().filter(|a| a.is(ASSIGNED)) {
        if let Some(Py::Str(u)) = a.detail_get("picked_up_under")?
            && !u.is_empty()
            && !unders.contains(u)
        {
            unders.push(u.clone());
        }
    }
    for u in unders {
        if !rec.delegations_of(&u, expectation)?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `_pending_start(own)`: delegated work no run of which has started.
fn pending_start(own: &[Act]) -> R<Py> {
    let hours = RECOVERY_WINDOW_S / 3600;
    let last = own
        .iter()
        .filter(|a| a.is(DELEGATION_RECOVERED) || a.is(DELEGATION_NOT_RECOVERED))
        .fold(None::<&Act>, |best, a| match best {
            Some(b) if b.at >= a.at => Some(b),
            _ => Some(a),
        });
    if let Some(last) = last
        && last.is(DELEGATION_NOT_RECOVERED)
    {
        let reason = last.detail_get("reason")?.cloned().unwrap_or(Py::None);
        let words = match &reason {
            Py::Str(r) => not_recovered_words(r).map_or_else(
                || {
                    if r.is_empty() {
                        "no reason recorded".to_owned()
                    } else {
                        r.clone()
                    }
                },
                str::to_owned,
            ),
            Py::None => "no reason recorded".to_owned(),
            _ => return fwd("a recovery reason that isn't text"),
        };
        return Ok(label(
            "owed",
            RECORDED,
            format!(
                "its delegation is recorded and no run of it has started; when the server \
                 started again it did not start it, because {words}"
            ),
            format!("Delegated · not started · not recovered: {words}"),
            vec![(
                "pending_start",
                pyjson::dict([
                    ("delegated", Py::Bool(true)),
                    ("recovery", Py::str(&last.id)),
                    ("reason", reason),
                    (
                        "next",
                        Py::str(
                            "nothing will start it by itself; continuing it is somebody's act",
                        ),
                    ),
                ]),
            )],
        ));
    }
    if let Some(last) = last {
        return Ok(label(
            "owed",
            RECORDED,
            "its delegation is recorded and no run of it had started when the server stopped; \
             the server's start dispatched it again and no run of it is recorded yet"
                .into(),
            "Delegated · recovered, not started yet".into(),
            vec![(
                "pending_start",
                pyjson::dict([
                    ("delegated", Py::Bool(true)),
                    ("recovery", Py::str(&last.id)),
                    (
                        "next",
                        Py::str(
                            "its run records its start, or a failure before it started",
                        ),
                    ),
                ]),
            )],
        ));
    }
    Ok(label(
        "owed",
        RECORDED,
        "its delegation is recorded and no run of it has started: its dispatch has not begun, \
         or the server stopped before it did"
            .into(),
        "Delegated · not started".into(),
        vec![(
            "pending_start",
            pyjson::dict([
                ("delegated", Py::Bool(true)),
                (
                    "next",
                    Py::str(format!(
                        "its dispatch records a start or a failure; if the server stopped first, \
                         the next server start within {hours} h starts it once, unless the owner \
                         has stopped, withdrawn or redirected the work"
                    )),
                ),
            ]),
        )],
    ))
}

/// `cv.asked_on(exp)`: the post a decision was asked on -- its own Turn, or for a question of a
/// decision form, the form's post (or none yet).
pub(crate) fn asked_on(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Option<String>> {
    match exp.detail_get("form")? {
        Some(Py::Str(form)) if !form.is_empty() => Reading::new(rec).form_post(form),
        Some(v) if v.truthy() => fwd("a form that isn't an id"),
        _ => Ok(exp.turn.clone()),
    }
}

/// `cv.continuations_of(parent)`.
pub(crate) fn continuations_of(rec: &mut Rec<'_, '_>, parent: &str) -> R<Vec<String>> {
    Reading::new(rec).continuations_of(parent)
}
