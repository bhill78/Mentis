//! Native `claim_resumption` (`Conversations.claim_resumption`) and the question a run's end asks
//! of the record (`dispatch.resume_if_ready`): does work that was waiting on it resume?
//!
//! **The act is the guard.** [`claim`] reads what the work declared it waits on (`waiting_on`) and
//! appends at most one `work-resumed` inside the caller's writer transaction, so of two children
//! ending together exactly one writes it and the other finds it written. Everything is read from
//! the durable record: a run is live while its start has no end (`closed_starts`), which is what
//! native dispatch owns; there is no process-held handle to consult.
//!
//! **Byte for byte with Python where it answers; loud where it does not.** A shape this port does
//! not read (a pending proposal about a form's field in an input's set, a request with no Turn,
//! a record value of an unexpected type) stops with `Stop::Forward` and nothing written. [`after_run`]
//! records that as a `problem-noticed` act under the work, as Python does when it cannot read
//! who waited: work that silently never resumes is the failure this exists to prevent.
//!
//! Reads are point reads, one request's own acts, and the reference index for "who awaits this"
//! (`awaited_by`): none grows with unrelated history.

use std::collections::{HashMap, HashSet};

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, WriteError, Writer};
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, R, Rec, Stop, fwd, text_col};

/// Historical act names (before 2026-12-10): a run cancelled to be restarted after its consent
/// narrowed, and a restart held at the limit. Nothing records them now; they are read only so
/// that work stopped that way still reads as it was.
const HISTORICAL_RESTART_ASKED: &str = "execution-restart-asked";

pub(crate) mod status;
mod words;
pub use words::Told;
pub(crate) use words::{
    referenced_posts_counted, reply_target_block, reply_target_counted, repr as quoted_repr,
};
pub(crate) use words::{in_reply_to_py, work_py};
pub(crate) use words::{handed_answer_words, resumed_words as handed_handover_words};
pub(crate) use words::words as told_in;
pub(crate) use words::words as resume_words;
pub(crate) use words::raised as resume_raised;
pub(crate) use words::raised_refusal as resume_refused;

const EXPECTATION: &str = "expectation-recorded";
const STARTED: &str = "execution-started";
const RETURNED: &str = "result-returned";
const RECOVERED: &str = "result-recovered";
const FAILED: &str = "delivery-failed";
const RUN_ENDS: [&str; 3] = [RETURNED, FAILED, RECOVERED];
const MET: &str = "expectation-met";
const RESUMED: &str = "work-resumed";
const FOLLOW_UP_ATTACHED: &str = "follow-up-attached";
const FOLLOW_UP_SHOWN: &str = "follow-up-shown";
const WORK_AWAITED: &str = "work-awaited";
const REASSIGNED: &str = "work-reassigned";
const DECISION_FORM: &str = "decision-form";
const DECISION_FORM_ATTACHED: &str = "decision-form-attached";
const DECISION_ANSWERED: &str = "decision-answered";
const ARTIFACT_RETURNED: &str = "artifact-returned";
const AUTHORITY_GRANTED: &str = "authority-granted";
const ARMED: &str = "detached-armed";
const REPORTED: &str = "detached-reported";
const REPLIES_TO: &str = "replies-to";
/// `detached.DEADLINE_MOST_S`.
const DEADLINE_MOST_S: f64 = 6.0 * 3600.0;
/// `Conversations.LEGACY_AUTHORITY`.
const LEGACY_AUTHORITY: [(&str, &str); 1] = [("delegate", "coordinate")];

/// The `work-awaited` acts naming a request in their `about`, by the reference index.
const AWAITS_NAMING: &str =
    "SELECT src FROM ref_index WHERE target = ?1 AND kind = 'act:work-awaited'";
/// How far into the acts the reference index has read (`ref_index_mark`).
const REF_MARK: &str = "SELECT op_seq FROM ref_index_mark WHERE one = 1";
/// The waits written after the index's mark (a writer that did not keep it, a crash), by `seq`.
const AWAITS_AFTER: &str =
    "SELECT id FROM operational WHERE seq > ?1 AND act = 'work-awaited' ORDER BY seq";

/// Every statement this module adds to the door's own (`door_query_plans`).
pub const STATEMENTS: [&str; 3] = [AWAITS_NAMING, REF_MARK, AWAITS_AFTER];

fn opt(text: &Option<String>) -> Py {
    Py::opt_str(text.as_deref())
}

fn opt_at(at: Option<f64>) -> Py {
    at.map_or(Py::None, Py::Float)
}

fn ids(items: &[String]) -> Py {
    Py::List(items.iter().map(Py::str).collect())
}

fn says(a: &Act, key: &str) -> R<bool> {
    Ok(a.detail_get(key)?.is_some_and(Py::truthy))
}

fn is_end(a: &Act) -> bool {
    RUN_ENDS.contains(&a.act.as_str())
}

/// `x or ()` of a list of ids in a detail.
fn id_list(v: Option<&Py>) -> R<Vec<String>> {
    match v {
        None => Ok(Vec::new()),
        Some(v) if !v.truthy() => Ok(Vec::new()),
        Some(Py::List(items)) => items
            .iter()
            .map(|i| match i {
                Py::Str(s) => Ok(s.clone()),
                _ => fwd("a list of ids holding something else"),
            })
            .collect(),
        Some(_) => fwd("ids that aren't a list"),
    }
}

/// An act as `_act_of` hands it to a reader that keeps it whole.
pub(crate) fn act_dict(a: &Act) -> Py {
    pyjson::dict([
        ("id", Py::str(&a.id)),
        ("at", Py::Float(a.at)),
        ("actor", opt(&a.actor)),
        ("act", Py::str(&a.act)),
        ("conversation", opt(&a.conversation)),
        ("turn", opt(&a.turn)),
        ("execution", opt(&a.execution)),
        ("runtime", opt(&a.runtime)),
        ("because", opt(&a.because)),
        ("caused_by", opt(&a.caused_by)),
        ("about", a.about.clone()),
        ("detail", a.detail.clone()),
    ])
}

/// `closed_starts` over one request's own acts, then the executions of the starts left open,
/// sorted: `expectation_state`'s `live_execution` from the durable record.
fn live_executions(mine: &[Act]) -> Vec<String> {
    let execution = |a: &Act| a.execution.clone().filter(|e| !e.is_empty());
    let starts: HashMap<&str, &Act> = mine
        .iter()
        .filter(|a| a.is(STARTED) && execution(a).is_some())
        .map(|a| (a.id.as_str(), a))
        .collect();
    let mut latest: HashMap<String, i64> = HashMap::new();
    let mut named: HashSet<&str> = HashSet::new();
    for end in mine.iter().filter(|a| is_end(a)) {
        let Some(instance) = execution(end) else {
            continue;
        };
        let own = end
            .caused_by
            .as_deref()
            .and_then(|cause| starts.get(cause).copied());
        let mark = own.unwrap_or(end).seq;
        let held = latest.entry(instance.clone()).or_insert(mark);
        *held = (*held).max(mark);
        if let Some(own) = own
            && execution(own) == Some(instance)
        {
            named.insert(own.id.as_str());
        }
    }
    let mut live: Vec<String> = Vec::new();
    for start in starts.values() {
        let instance = execution(start).expect("a start kept has an execution");
        let closed = latest
            .get(&instance)
            .is_some_and(|mark| named.contains(start.id.as_str()) || start.seq < *mark);
        if !closed && !live.contains(&instance) {
            live.push(instance);
        }
    }
    live.sort();
    live
}

/// `expectation_state(..)["live_execution"]`, from one request's own acts: the executions whose
/// starts no end has closed, sorted.
pub(crate) fn live_runs(own: &[Act]) -> Vec<String> {
    live_executions(own)
}

/// One marked-ready that answers an input.
#[derive(Clone)]
struct Ready {
    id: String,
    answers: Py,
    at: f64,
}

/// `expectation_state`, as far as waiting and resuming read it.
#[derive(Clone)]
struct State {
    carrier: Option<String>,
    mine: Vec<Act>,
    satisfied_by: Vec<String>,
    replies: Vec<Py>,
    live: Vec<String>,
    /// `None`, or who withdrew it, when and why.
    withdrawn: Py,
    lapsed: Py,
    present: bool,
    /// Only for an input: its set and each marked-ready that answers it.
    input: Option<(Py, Vec<Ready>)>,
    /// Only for a question of a decision form: the reply that answered it.
    answer: Py,
}

/// What one child's own record shows (`_child_state`).
#[derive(Clone)]
struct Child {
    expectation: String,
    carrier: Option<String>,
    resume_on_return: bool,
    state: String,
    ended_by: Option<String>,
    ended_at: Option<f64>,
    because: Option<String>,
    replies: Vec<Py>,
    returned_artifacts: Vec<Py>,
    claimed_met_by: Vec<String>,
}

impl Child {
    fn moving(&self) -> bool {
        self.state == "running" || self.state == "not-ended"
    }

    fn py(&self) -> Py {
        pyjson::dict([
            ("expectation", Py::str(&self.expectation)),
            ("carrier", opt(&self.carrier)),
            ("resume_on_return", Py::Bool(self.resume_on_return)),
            ("state", Py::str(&self.state)),
            ("ended_by", opt(&self.ended_by)),
            ("ended_at", opt_at(self.ended_at)),
            ("because", opt(&self.because)),
            ("replies", Py::List(self.replies.clone())),
            ("returned_artifacts", Py::List(self.returned_artifacts.clone())),
            ("claimed_met_by", ids(&self.claimed_met_by)),
        ])
    }
}

/// What the record says of awaited work (`awaited_state`).
#[derive(Clone)]
struct Awaited {
    expectation: String,
    carrier: Option<String>,
    conversation: Option<String>,
    turn: Py,
    met_by: Vec<String>,
    met_at: Option<f64>,
    claimed_by: Vec<String>,
    returned: Option<String>,
    returned_by: Option<String>,
    returned_at: Option<f64>,
    stopped: bool,
    withdrawn: bool,
    replies: Vec<Py>,
    returned_artifacts: Vec<Py>,
    met_after: bool,
    paused: Vec<String>,
    ended: bool,
    ended_at: Option<f64>,
}

impl Awaited {
    fn py(&self) -> Py {
        pyjson::dict([
            ("expectation", Py::str(&self.expectation)),
            ("carrier", opt(&self.carrier)),
            ("conversation", opt(&self.conversation)),
            ("turn", self.turn.clone()),
            ("met", Py::Bool(!self.met_by.is_empty())),
            ("met_by", ids(&self.met_by)),
            ("met_at", opt_at(self.met_at)),
            ("claimed_by", ids(&self.claimed_by)),
            ("returned", opt(&self.returned)),
            ("returned_by", opt(&self.returned_by)),
            ("returned_at", opt_at(self.returned_at)),
            ("stopped", Py::Bool(self.stopped)),
            ("withdrawn", Py::Bool(self.withdrawn)),
            ("replies", Py::List(self.replies.clone())),
            ("returned_artifacts", Py::List(self.returned_artifacts.clone())),
            ("met_after", Py::Bool(self.met_after)),
            ("paused", ids(&self.paused)),
            ("ended", Py::Bool(self.ended)),
            ("ended_at", opt_at(self.ended_at)),
        ])
    }
}

struct Decision {
    expectation: String,
    owed_by: Option<String>,
    answered: bool,
    withdrawn: Py,
    answers: Vec<Py>,
    form: Option<Py>,
}

impl Decision {
    fn py(&self) -> Py {
        let mut out = pyjson::dict([
            ("expectation", Py::str(&self.expectation)),
            ("owed_by", opt(&self.owed_by)),
            ("answered", Py::Bool(self.answered)),
            ("withdrawn", self.withdrawn.clone()),
            ("answers", Py::List(self.answers.clone())),
        ]);
        if let Some(form) = &self.form {
            out.set("form", form.clone());
        }
        out
    }
}

struct Input {
    expectation: String,
    set: Py,
    answered: bool,
    withdrawn: Py,
    marked_ready: Option<String>,
    answers: Py,
    ready_at: Option<f64>,
}

struct Question {
    expectation: String,
    of: Option<String>,
    question: Py,
    open: bool,
    answer: Py,
    withdrawn: Py,
}

/// One decision form as the record holds it (`decision_form`), as far as waiting reads it.
struct Form {
    form: String,
    post: Option<String>,
    closed: bool,
    closed_at: Option<f64>,
    questions: Vec<Question>,
}

/// One armed helper (`detached.operations`).
struct Detached {
    operation: String,
    arm: Act,
    deadline: f64,
    report: Option<Act>,
}

impl Detached {
    /// The public projection, as Python keeps it on the resumption that hands its report over.
    fn py(&self) -> R<Py> {
        let Some(report) = &self.report else {
            return fwd("a detached operation handed over with no report");
        };
        let result = match report.detail_get("result")? {
            Some(Py::Str(result)) => result.clone(),
            _ => return fwd("a detached report whose result isn't text"),
        };
        let field = |key: &str| -> R<Py> { Ok(self.arm.detail_get(key)?.cloned().unwrap_or(Py::None)) };
        Ok(pyjson::dict([
            ("operation", Py::str(&self.operation)),
            ("what", field("what")?),
            ("result_location", field("result_location")?),
            ("pid", field("pid")?),
            ("arming_post", opt(&self.arm.turn)),
            ("armed_at", Py::Float(self.arm.at)),
            ("deadline", Py::Float(self.deadline)),
            ("report_to", field("report_to")?),
            ("report", act_dict(report)),
            // `expired` is false of anything reported, whatever the clock says.
            ("expired", Py::Bool(false)),
            ("status", Py::str(format!("reported: {result}"))),
        ]))
    }
}

/// What a piece of work declared it needs (`waiting_on`).
struct Waiting {
    required: Vec<Child>,
    decisions: Vec<Decision>,
    inputs: Vec<Input>,
    awaited: Vec<Awaited>,
    forms: Vec<Form>,
    child_decisions: Vec<Py>,
    /// (form, closed, closed_at) of each child decision, beside its dict.
    child_forms: Vec<(String, bool, Option<f64>)>,
    outstanding: Vec<String>,
    detached: Vec<Detached>,
}

/// Whether one request still waits on anything it declared (`waiting_on`'s `outstanding`).
pub(crate) fn is_waiting(rec: &mut Rec<'_, '_>, id: &str) -> R<bool> {
    Ok(!Reading::new(rec).waiting(id)?.outstanding.is_empty())
}

/// What one request still waits on that it declared (`waiting_on`'s `outstanding`), in order,
/// less awaited work the owner stopped ([`Reading::stopped_awaited`]): native readers only (hold,
/// restart, standing, contracts, the liveness pass); Python's `waiting_on` is [`is_waiting`]'s.
pub(crate) fn outstanding(rec: &mut Rec<'_, '_>, id: &str) -> R<Vec<String>> {
    let mut r = Reading::new(rec);
    let waiting = r.waiting(id)?;
    let stopped = r.stopped_awaited(&waiting)?;
    Ok(waiting
        .outstanding
        .into_iter()
        .filter(|x| !stopped.iter().any(|(s, _)| s == x))
        .collect())
}

/// The work that declared it waits on `id` (`work-awaited` naming it), by the reference index.
pub(crate) fn awaiting(rec: &mut Rec<'_, '_>, id: &str) -> R<Vec<String>> {
    Reading::new(rec).awaited_by(id)
}

/// `continuation_pending(continuation)`, for a reader outside resuming (Trash's check).
pub(crate) fn continuation_pending(rec: &mut Rec<'_, '_>, id: &str) -> R<bool> {
    Reading::new(rec).continuation_pending(id)
}

/// Whether what this work declared it waits on is still outstanding as Trash's check reads
/// `waiting_on(parent)` (`Conversations._flight`, P1 and P2): a decision or input not answered and
/// owed by somebody other than the owner, awaited work not ended, or a detached operation with no
/// report that has not passed its deadline (`detached.expired` at `now`).
pub(crate) fn pending_for_trash(
    rec: &mut Rec<'_, '_>,
    parent: &str,
    owner: Option<&str>,
    now: f64,
) -> R<bool> {
    let mut r = Reading::new(rec);
    let w = r.waiting(parent)?;
    if w.decisions.iter().any(|d| !d.answered && d.owed_by.as_deref() != owner) {
        return Ok(true);
    }
    for i in &w.inputs {
        if !i.answered && r.state(&i.expectation)?.carrier.as_deref() != owner {
            return Ok(true);
        }
    }
    if w.awaited.iter().any(|a| !a.ended) {
        return Ok(true);
    }
    Ok(w.detached.iter().any(|d| d.report.is_none() && now <= d.deadline))
}

/// Whether a question is still open with nobody working on it: no response, withdrawal or lapse,
/// and no live run of it (`succession::settle`).
pub(crate) fn still_asked(rec: &mut Rec<'_, '_>, id: &str) -> R<bool> {
    let state = Reading::new(rec).state(id)?;
    Ok(!state.present && state.live.is_empty())
}

/// Where one request stands, as far as running it again asks.
pub(crate) struct Standing {
    pub(crate) met: bool,
    /// Withdrawn by anybody (`dispatch.withdrawal_of`).
    pub(crate) withdrawn: bool,
    pub(crate) live: bool,
}

pub(crate) fn standing_of_work(rec: &mut Rec<'_, '_>, id: &str) -> R<Standing> {
    let state = Reading::new(rec).state(id)?;
    let withdrawn = state
        .mine
        .iter()
        .filter(|act| act.is(MET))
        .try_fold(false, |held, act| Ok::<_, Stop>(held || says(act, "withdrawn")?))?;
    Ok(Standing {
        met: !state.satisfied_by.is_empty(),
        withdrawn,
        live: !state.live.is_empty(),
    })
}

/// `authority_of`, as far as resuming reads it.
struct Authority {
    operations: Vec<String>,
    source: Py,
    origin: Py,
    act: Option<String>,
}

/// One reading of the record: each request's state asked once.
struct Reading<'r, 't, 's> {
    rec: &'r mut Rec<'t, 's>,
    states: HashMap<String, State>,
    children_states: HashMap<String, Child>,
    lines: HashMap<String, Vec<String>>,
}

/// Whether `expectation_state(exp)` can be read, as far as what the record's writers could make
/// it fail on: its carrier, its own detail, its answers to a form, its replies, its met acts
/// (a withdrawal, a lapse, a reconsideration's selections) and an input wait's marked-ready
/// answers -- each read narrowly (`Rec::kinds_under`), never the request's runs. Where it can't,
/// Python's "Returned to" says "the work it came from" (`work.py`, any exception), and so does
/// this (review round 3, R3-F3). [`Reading::state`]'s own reads, failing the same way.
pub(crate) fn state_readable(rec: &mut Rec<'_, '_>, exp: &Act) -> R<bool> {
    let got = (|| -> R<()> {
        let carrier = crate::session_work::assigned_carrier(rec, exp)?
            .0
            .filter(|c| !c.is_empty());
        let form = says(exp, "form")?;
        if form {
            for a in rec.kinds_under(&exp.id, &[DECISION_ANSWERED])? {
                if carrier.is_none() || a.actor != carrier {
                    continue;
                }
                a.detail_get("reply")?;
                for key in ["option", "label", "words"] {
                    a.detail_get(key)?;
                }
            }
        } else if carrier.is_some()
            && let Some(turn) = exp.turn.clone().filter(|t| !t.is_empty())
        {
            for (link, _) in rec.links_to(&turn, REPLIES_TO)? {
                rec.entry(&link)?;
            }
        }
        let (mut withdrawn, mut lapsed) = (false, false);
        let met = rec.kinds_under(&exp.id, &[MET])?;
        for a in &met {
            if !withdrawn && carrier.is_some() && a.actor == carrier && says(a, "withdrawn")? {
                withdrawn = true;
                a.detail_get("reply")?;
            }
            if !lapsed && says(a, "lapsed")? {
                if !a.detail_get("lapsed")?.is_some_and(Py::is_dict) {
                    return fwd("a lapse that isn't an object");
                }
                lapsed = true;
            }
        }
        if says(exp, "reconsideration")? {
            for a in met.iter().filter(|a| a.actor == carrier) {
                a.detail_get("selections")?;
            }
        }
        if exp.detail_get("expects")?.and_then(Py::as_str) == Some("input") {
            let set = exp.detail_get("response_set")?.cloned().unwrap_or(Py::None);
            if set.truthy() && carrier.is_some() {
                let Some(sid) = set.as_str() else {
                    return fwd("a wait naming its set by something odd");
                };
                id_list(exp.detail_get("ready_before")?)?;
                for (_, body, _, _) in crate::inputs::members(rec, sid, "marked-ready")? {
                    match body.get("answers") {
                        None | Some(Py::List(_)) => {}
                        Some(v) if !v.truthy() => {}
                        Some(_) => return fwd("a marked-ready whose answers aren't a list"),
                    }
                }
            }
        }
        Ok(())
    })();
    match got {
        Ok(()) => Ok(true),
        Err(Stop::Forward(_)) => Ok(false),
        Err(other) => Err(other),
    }
}

impl<'r, 't, 's> Reading<'r, 't, 's> {
    fn new(rec: &'r mut Rec<'t, 's>) -> Self {
        Reading {
            rec,
            states: HashMap::new(),
            children_states: HashMap::new(),
            lines: HashMap::new(),
        }
    }

    fn expectation(&mut self, id: &str) -> R<Act> {
        match self.rec.expectation(Some(id))? {
            Some(exp) => Ok(exp),
            None => fwd("work naming something that is not a request"),
        }
    }

    fn own(&mut self, id: &str) -> R<Vec<Act>> {
        crate::outcomes::own_acts(self.rec, id)
    }

    /// `expectation_state(expectation)`.
    fn state(&mut self, id: &str) -> R<State> {
        if let Some(got) = self.states.get(id) {
            return Ok(got.clone());
        }
        let exp = self.expectation(id)?;
        let carrier = crate::session_work::assigned_carrier(self.rec, &exp)?
            .0
            .filter(|c| !c.is_empty());
        let mine = self.own(id)?;
        let satisfied_by: Vec<String> =
            mine.iter().filter(|a| a.is(MET)).map(|a| a.id.clone()).collect();
        let form = says(&exp, "form")?;
        let mut answer = Py::None;
        let mut replies: Vec<Py> = Vec::new();
        if form {
            let mut first = true;
            for a in mine.iter().filter(|a| a.is(DECISION_ANSWERED)) {
                if carrier.is_none() || a.actor != carrier {
                    continue;
                }
                let reply = a.detail_get("reply")?.cloned().unwrap_or(Py::None);
                if first {
                    first = false;
                    let mut said = pyjson::dict([
                        ("reply", reply.clone()),
                        ("act", Py::str(&a.id)),
                        ("at", Py::Float(a.at)),
                    ]);
                    for key in ["option", "label", "words"] {
                        if let Some(value) = a.detail_get(key)? {
                            said.set(key, value.clone());
                        }
                    }
                    answer = said;
                }
                replies.push(reply);
            }
        } else if carrier.is_some() {
            // A request with no Turn has no replies: nothing but a response that addresses it
            // answers it (Python's `_replies_to(None)` is empty).
            let replying = match exp.turn.clone().filter(|t| !t.is_empty()) {
                Some(turn) => self.rec.links_to(&turn, REPLIES_TO)?,
                None => Vec::new(),
            };
            for (link, from) in replying {
                let by = self.rec.entry(&link)?.and_then(|e| e.attributed_to);
                if by == carrier {
                    replies.push(opt(&from));
                }
            }
        }
        let live = live_executions(&mine);
        let mut withdrawn = Py::None;
        let mut lapsed = Py::None;
        for a in mine.iter().filter(|a| a.is(MET)) {
            if withdrawn == Py::None
                && carrier.is_some()
                && a.actor == carrier
                && says(a, "withdrawn")?
            {
                withdrawn = pyjson::dict([
                    ("act", Py::str(&a.id)),
                    ("by", opt(&a.actor)),
                    ("at", Py::Float(a.at)),
                    ("because", opt(&a.because)),
                    ("reply", a.detail_get("reply")?.cloned().unwrap_or(Py::None)),
                ]);
            }
            if lapsed == Py::None && says(a, "lapsed")? {
                let said = a.detail_get("lapsed")?.cloned().unwrap_or(Py::None);
                if !said.is_dict() {
                    return fwd("a lapse that isn't an object");
                }
                lapsed = pyjson::dict([
                    ("act", Py::str(&a.id)),
                    ("by", opt(&a.actor)),
                    ("at", Py::Float(a.at)),
                    ("because", opt(&a.because)),
                    ("reason", said.get("reason").cloned().unwrap_or(Py::None)),
                    ("run", said.get("run").cloned().unwrap_or(Py::None)),
                ]);
            }
        }
        let mut present = !satisfied_by.is_empty() || !replies.is_empty();
        if says(&exp, "reconsideration")? {
            present = withdrawn != Py::None;
            for a in mine.iter().filter(|a| a.is(MET) && a.actor == carrier) {
                if a.detail_get("selections")?.is_some() {
                    present = true;
                }
            }
        }
        let mut input = None;
        if exp.detail_get("expects")?.and_then(Py::as_str) == Some("input") {
            let set = exp.detail_get("response_set")?.cloned().unwrap_or(Py::None);
            let mut ready = Vec::new();
            if set.truthy() && carrier.is_some() {
                let Some(sid) = set.as_str() else {
                    return fwd("a wait naming its set by something odd");
                };
                let before = id_list(exp.detail_get("ready_before")?)?;
                for (mid, body, by, at) in crate::inputs::members(self.rec, sid, "marked-ready")? {
                    if before.contains(&mid) || by != carrier {
                        continue;
                    }
                    let answers = match body.get("answers") {
                        None => Py::List(Vec::new()),
                        Some(v) if !v.truthy() => Py::List(Vec::new()),
                        Some(v @ Py::List(_)) => v.clone(),
                        Some(_) => return fwd("a marked-ready whose answers aren't a list"),
                    };
                    ready.push(Ready { id: mid, answers, at });
                }
            }
            present = withdrawn != Py::None || !ready.is_empty();
            input = Some((set, ready));
        }
        let state = State {
            carrier,
            mine,
            satisfied_by,
            replies,
            live,
            withdrawn,
            lapsed,
            present,
            input,
            answer,
        };
        self.states.insert(id.to_owned(), state.clone());
        Ok(state)
    }

    /// `_child_state(expectation)`.
    fn child(&mut self, id: &str) -> R<Child> {
        if let Some(got) = self.children_states.get(id) {
            return Ok(got.clone());
        }
        let exp = self.expectation(id)?;
        let s = self.state(id)?;
        // `max(ends, key=at)`: the first of the greatest.
        let last = s
            .mine
            .iter()
            .filter(|a| is_end(a))
            .fold(None::<&Act>, |best, a| match best {
                Some(b) if b.at >= a.at => Some(b),
                _ => Some(a),
            })
            .cloned();
        let moved = s
            .mine
            .iter()
            .filter(|a| a.is(REASSIGNED))
            .map(|a| a.at)
            .reduce(f64::max);
        let mut state = match &last {
            _ if !s.live.is_empty() => "running".to_owned(),
            None => "not-ended".to_owned(),
            Some(last) if moved.is_some_and(|moved| moved > last.at) => "not-ended".to_owned(),
            Some(last) if last.is(RETURNED) => "returned".to_owned(),
            Some(last) if last.is(RECOVERED) => "recovered".to_owned(),
            Some(last) => match last.detail_get("terminal")? {
                Some(Py::Str(terminal)) if !terminal.is_empty() => terminal.clone(),
                Some(v) if v.truthy() => return fwd("a run end whose terminal isn't text"),
                _ if says(last, "before_execution_started")? => "failed-before-start".to_owned(),
                _ => "failed".to_owned(),
            },
        };
        // Halted for a consent change and not stopped by the owner: its work did not end.
        if state != "running"
            && state != "not-ended"
            && let Some(start) = last.as_ref().and_then(|last| last.caused_by.clone())
            && !start.is_empty()
        {
            let under = self.rec.children(&start)?;
            if under.iter().any(|a| a.is(HISTORICAL_RESTART_ASKED))
                && !under.iter().any(|a| a.is("execution-stop-asked"))
            {
                state = "interrupted".to_owned();
            }
        }
        let mut returned_artifacts = Vec::new();
        for a in self.rec.children(id)? {
            if a.is(ARTIFACT_RETURNED)
                && let Some(first) = a.about_first()?
            {
                returned_artifacts.push(first.clone());
            }
        }
        let child = Child {
            expectation: id.to_owned(),
            carrier: s.carrier.clone(),
            resume_on_return: says(&exp, "resume_on_return")?,
            state,
            ended_by: last.as_ref().map(|last| last.id.clone()),
            ended_at: last.as_ref().map(|last| last.at),
            because: last.as_ref().and_then(|last| last.because.clone()),
            replies: s.replies.clone(),
            returned_artifacts,
            claimed_met_by: s.satisfied_by.clone(),
        };
        self.children_states.insert(id.to_owned(), child.clone());
        Ok(child)
    }

    /// `awaits(expectation)`: what it declared it waits on, in declared order.
    fn awaits(&mut self, id: &str) -> R<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        for a in self.rec.children(id)? {
            if !a.is(WORK_AWAITED) {
                continue;
            }
            match a.about_first()? {
                Some(Py::Str(work)) => {
                    if !out.contains(work) {
                        out.push(work.clone());
                    }
                }
                Some(_) => return fwd("a wait on something that isn't an id"),
                None => {}
            }
        }
        Ok(out)
    }

    /// `awaited_by(awaited)`: every request that declared it waits on this one, in write order.
    fn awaited_by(&mut self, awaited: &str) -> R<Vec<String>> {
        let mut found: Vec<String> = Vec::new();
        self.rec
            .tx
            .query(AWAITS_NAMING, &[Param::Text(awaited)], &mut |row| {
                if let Some(id) = text_col(row, 0)? {
                    found.push(id);
                }
                Ok(Flow::Continue)
            })?;
        let mut mark: i64 = 0;
        self.rec.tx.query(REF_MARK, &[], &mut |row| {
            mark = row.value(0)?.integer().unwrap_or(0);
            Ok(Flow::Stop)
        })?;
        self.rec
            .tx
            .query(AWAITS_AFTER, &[Param::Integer(mark)], &mut |row| {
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
            if let Some(a) = self.rec.act(Some(&id))?.filter(|a| a.is(WORK_AWAITED)) {
                acts.push(a);
            }
        }
        acts.sort_by_key(|a| a.seq);
        let mut out: Vec<String> = Vec::new();
        for a in acts {
            if a.about_first()?.and_then(Py::as_str) != Some(awaited) {
                continue;
            }
            if let Some(waiter) = a.caused_by.filter(|c| !c.is_empty())
                && !out.contains(&waiter)
            {
                out.push(waiter);
            }
        }
        Ok(out)
    }

    /// `authority_of(expectation)`.
    fn authority(&mut self, id: &str) -> R<Authority> {
        let none = Authority {
            operations: Vec::new(),
            source: Py::None,
            origin: Py::None,
            act: None,
        };
        let Some(exp) = self.rec.act(Some(id))? else {
            return Ok(none);
        };
        let acts: Vec<Act> = self
            .rec
            .children(id)?
            .into_iter()
            .filter(|a| a.is(AUTHORITY_GRANTED) && a.actor == exp.actor)
            .collect();
        let [a] = acts.as_slice() else {
            return Ok(none);
        };
        let mut operations: Vec<String> = Vec::new();
        for o in id_list(a.detail_get("operations")?)? {
            let o = LEGACY_AUTHORITY
                .iter()
                .find(|(old, _)| *old == o)
                .map_or(o.as_str(), |(_, new)| *new)
                .to_owned();
            if !operations.contains(&o) {
                operations.push(o);
            }
        }
        operations.sort();
        Ok(Authority {
            operations,
            source: a.detail_get("source")?.cloned().unwrap_or(Py::None),
            origin: a.detail_get("origin")?.cloned().unwrap_or(Py::None),
            act: Some(a.id.clone()),
        })
    }

    /// `continuations_of(parent)`: requests raised under it by its own requester, with authority
    /// whose recorded origin is this work.
    fn continuations_of(&mut self, parent: &str) -> R<Vec<String>> {
        let Some(exp) = self.rec.act(Some(parent))? else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for a in self.rec.children(parent)? {
            if a.is(EXPECTATION)
                && a.actor == exp.actor
                && self.authority(&a.id)?.origin.as_str() == Some(parent)
            {
                out.push(a.id);
            }
        }
        Ok(out)
    }

    /// `_continuation_line(parent)`: every request continuing this one, nearest first.
    fn line(&mut self, parent: &str) -> R<Vec<String>> {
        if let Some(got) = self.lines.get(parent) {
            return Ok(got.clone());
        }
        let mut out: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::from([parent.to_owned()]);
        let mut frontier = std::collections::VecDeque::from([parent.to_owned()]);
        while let Some(at) = frontier.pop_front() {
            for c in self.continuations_of(&at)? {
                if seen.insert(c.clone()) {
                    out.push(c.clone());
                    frontier.push_back(c);
                }
            }
        }
        self.lines.insert(parent.to_owned(), out.clone());
        Ok(out)
    }

    /// `continuation_pending(continuation)`: recorded or resumed, not started or ended since.
    fn continuation_pending(&mut self, id: &str) -> R<bool> {
        let s = self.state(id)?;
        if !s.satisfied_by.is_empty() || s.withdrawn != Py::None {
            return Ok(false);
        }
        let last_moved = s
            .mine
            .iter()
            .filter(|a| a.is(STARTED) || is_end(a))
            .map(|a| a.seq)
            .max();
        let Some(last_moved) = last_moved else {
            return Ok(true);
        };
        Ok(s.mine.iter().any(|a| a.is(RESUMED) && a.seq > last_moved))
    }

    /// `_closed_acts(expectation)`: (claimed met, withdrawn).
    fn closed(&mut self, id: &str) -> R<(Vec<Act>, Vec<Act>)> {
        let (mut met, mut gone) = (Vec::new(), Vec::new());
        for a in self.own(id)?.into_iter().filter(|a| a.is(MET)) {
            if says(&a, "withdrawn")? {
                gone.push(a);
            } else {
                met.push(a);
            }
        }
        Ok((met, gone))
    }

    fn returns_to(&mut self, id: &str) -> R<bool> {
        let exp = self.expectation(id)?;
        says(&exp, "returns_to")
    }

    /// `detached.operations(cv, expectation)`.
    fn detached(&mut self, id: &str) -> R<Vec<Detached>> {
        let own = self.own(id)?;
        let mut reports: HashMap<String, Act> = HashMap::new();
        for a in own.iter().filter(|a| a.is(REPORTED)) {
            match a.detail_get("operation")? {
                Some(Py::Str(operation)) => {
                    reports.insert(operation.clone(), a.clone());
                }
                _ => return fwd("a detached report naming no operation"),
            }
        }
        let mut out = Vec::new();
        for a in own.into_iter().filter(|a| a.is(ARMED)) {
            let most = a.at + DEADLINE_MOST_S;
            let deadline = match a.detail_get("expires_at")? {
                Some(Py::Float(at)) => at.min(most),
                Some(Py::Int(digits)) => match digits.parse::<f64>() {
                    Ok(at) => at.min(most),
                    Err(_) => return fwd("a detached deadline this can't read"),
                },
                Some(Py::Bool(_)) => return fwd("a detached deadline Python reads as a number"),
                _ => most,
            };
            out.push(Detached {
                report: reports.get(&a.id).cloned(),
                operation: a.id.clone(),
                deadline,
                arm: a,
            });
        }
        Ok(out)
    }

    /// `detached.stopped_by_owner(cv, operation)`.
    fn stopped_by_owner(&mut self, arm: &Act) -> R<bool> {
        let Some(run) = arm.detail_text("arming_run")? else {
            return Ok(false);
        };
        Ok(self
            .rec
            .children(&run)?
            .iter()
            .any(|a| a.is("execution-stop-asked")))
    }

    /// `_pausing_below(expectation)`: what was raised under this work and is still out.
    fn pausing_below(&mut self, id: &str) -> R<Vec<String>> {
        let mut out: Vec<String> = self
            .detached(id)?
            .into_iter()
            .filter(|d| d.report.is_none())
            .map(|d| d.operation)
            .collect();
        for a in self.rec.children(id)? {
            if !a.is(EXPECTATION) {
                continue;
            }
            let asked = matches!(
                a.detail_get("expects")?.and_then(Py::as_str),
                Some("decision" | "input")
            );
            if asked {
                if !self.state(&a.id)?.present {
                    out.push(a.id.clone());
                }
            } else if says(&a, "returns_to")? && self.child(&a.id)?.moving() {
                out.push(a.id.clone());
            }
        }
        Ok(out)
    }

    /// `_stop_facts(expectation)`: (plainly still moving, the ends it has seen, whose stopping it
    /// depends on).
    #[allow(clippy::type_complexity, reason = "Python's own triple")]
    fn stop_facts(&mut self, id: &str) -> R<(bool, Vec<Option<f64>>, Vec<String>)> {
        let moving = (true, Vec::new(), Vec::new());
        let own = self.child(id)?;
        let (_, gone) = self.closed(id)?;
        if own.state == "running"
            || (own.state == "not-ended" && gone.is_empty())
            || self.continuation_pending(id)?
            || !self.pausing_below(id)?.is_empty()
        {
            return Ok(moving);
        }
        let mut ends: Vec<Option<f64>> = vec![own.ended_at];
        ends.extend(gone.iter().map(|a| Some(a.at)));
        for a in self.rec.children(id)? {
            if a.is(EXPECTATION) && says(&a, "returns_to")? {
                ends.push(self.child(&a.id)?.ended_at);
            }
        }
        let mut needs: Vec<String> = Vec::new();
        for w in self.awaits(id)? {
            let (met, withdrawn) = self.closed(&w)?;
            if !met.is_empty() {
                ends.extend(met.iter().map(|a| Some(a.at)));
            } else if self.returns_to(&w)? && withdrawn.is_empty() {
                let state = self.child(&w)?;
                if state.moving() {
                    return Ok(moving);
                }
                ends.push(state.ended_at);
            } else {
                needs.push(w);
            }
        }
        for c in self.line(id)? {
            if !self.state(&c)?.live.is_empty() || self.continuation_pending(&c)? {
                return Ok(moving);
            }
            let (met, withdrawn) = self.closed(&c)?;
            if !met.is_empty() || !withdrawn.is_empty() {
                ends.extend(met.iter().chain(withdrawn.iter()).map(|a| Some(a.at)));
                ends.push(self.child(&c)?.ended_at);
            } else {
                needs.push(c);
            }
        }
        Ok((false, ends, needs))
    }

    /// `_stop_walk(root)[root]`: (stopped, when).
    fn stopped(&mut self, root: &str) -> R<(bool, Option<f64>)> {
        let mut answers: HashMap<String, (bool, Option<f64>)> = HashMap::new();
        #[allow(clippy::type_complexity, reason = "Python's own triple")]
        let mut facts: HashMap<String, (bool, Vec<Option<f64>>, Vec<String>)> = HashMap::new();
        let mut visiting: HashSet<String> = HashSet::new();
        let mut stack = vec![root.to_owned()];
        while let Some(e) = stack.last().cloned() {
            if answers.contains_key(&e) {
                stack.pop();
                continue;
            }
            if !facts.contains_key(&e) {
                let got = self.stop_facts(&e)?;
                facts.insert(e.clone(), got);
            }
            let (blocked, ends, needs) = facts[&e].clone();
            if blocked {
                answers.insert(e.clone(), (false, None));
                visiting.remove(&e);
                stack.pop();
                continue;
            }
            visiting.insert(e.clone());
            let ahead: Vec<String> = needs
                .iter()
                .filter(|n| !answers.contains_key(*n) && !visiting.contains(*n))
                .cloned()
                .collect();
            if !ahead.is_empty() {
                stack.extend(ahead);
                continue;
            }
            let stopped = needs.iter().all(|n| answers.get(n).is_some_and(|a| a.0));
            let when = if stopped {
                ends.iter()
                    .copied()
                    .chain(needs.iter().filter_map(|n| answers.get(n).map(|a| a.1)))
                    .flatten()
                    .filter(|t| *t != 0.0)
                    .reduce(f64::max)
            } else {
                None
            };
            answers.insert(e.clone(), (stopped, when));
            visiting.remove(&e);
            stack.pop();
        }
        Ok(answers[root])
    }

    /// `_wait_over(awaited)`.
    fn wait_over(&mut self, awaited: &str) -> R<bool> {
        let (met, withdrawn) = self.closed(awaited)?;
        if !met.is_empty() {
            return Ok(true);
        }
        if self.returns_to(awaited)? && withdrawn.is_empty() {
            return Ok(!self.child(awaited)?.moving());
        }
        Ok(self.stopped(awaited)?.0)
    }

    /// AWAITED WORK THE OWNER STOPPED, with when (native only): parked, with no run of it going,
    /// and not otherwise ended. Nothing under it starts again, so it holds nobody that waited on
    /// it. An open question of the stopped work keeps it from reading as ended in `awaited` (as
    /// Python reads it), which is why this is its own reading. A run of it still going ends on
    /// its own (its stop was asked), and that end resumes the waiter.
    fn stopped_awaited(&mut self, waiting: &Waiting) -> R<Vec<(String, f64)>> {
        let mut out = Vec::new();
        for w in waiting.awaited.iter().filter(|w| !w.ended) {
            if let Some(park) = crate::session_work::parked_over(self.rec, &w.expectation)?
                && self.state(&w.expectation)?.live.is_empty()
            {
                out.push((w.expectation.clone(), park.at));
            }
        }
        Ok(out)
    }

    /// `awaited_state(awaited)`.
    fn awaited(&mut self, awaited: &str) -> R<Awaited> {
        let exp = self.expectation(awaited)?;
        let s = self.state(awaited)?;
        let (met, withdrawn) = self.closed(awaited)?;
        let met_at = met.iter().map(|a| a.at).reduce(f64::max);
        let own = self.child(awaited)?;
        let child = says(&exp, "returns_to")?;
        let (stopped, stopped_at) = if !met.is_empty() || (child && withdrawn.is_empty()) {
            (false, None)
        } else {
            self.stopped(awaited)?
        };
        let returned = child && !own.moving();
        let mut line = vec![own.clone()];
        for c in self.line(awaited)? {
            line.push(self.child(&c)?);
        }
        // `max(.., key=ended_at, default=own)`: the first of the greatest that ended.
        let own_last = if stopped {
            line.iter()
                .filter(|c| c.ended_at.is_some_and(|at| at != 0.0))
                .fold(None::<&Child>, |best, c| match best {
                    Some(b) if b.ended_at >= c.ended_at => Some(b),
                    _ => Some(c),
                })
                .unwrap_or(&own)
                .clone()
        } else {
            own.clone()
        };
        let left = if child {
            Some(&own)
        } else if stopped {
            Some(&own_last)
        } else {
            None
        };
        let returned_at = match left {
            Some(left) if returned || stopped => left.ended_at,
            _ => None,
        };
        let ran = own_last.state != "not-ended";
        let mut claimed_by: Vec<String> = Vec::new();
        for a in &met {
            let Some(actor) = a.actor.clone() else {
                return fwd("a claim with no actor");
            };
            if !claimed_by.contains(&actor) {
                claimed_by.push(actor);
            }
        }
        claimed_by.sort();
        let paused = if returned && met.is_empty() {
            let mut out = self.pausing_below(awaited)?;
            for w in self.awaits(awaited)? {
                if !self.wait_over(&w)? {
                    out.push(w);
                }
            }
            out
        } else {
            Vec::new()
        };
        let truthy = |at: Option<f64>| at.filter(|t| *t != 0.0);
        // The post it was asked on: for a question of a decision form, the form's post.
        let turn = match exp.detail_get("form")?.filter(|form| form.truthy()).cloned() {
            None => opt(&exp.turn),
            Some(Py::Str(form)) => opt(&self.form_post(&form)?),
            Some(_) => return fwd("a form named by something that isn't an id"),
        };
        Ok(Awaited {
            expectation: awaited.to_owned(),
            carrier: s.carrier.clone(),
            conversation: exp.conversation.clone(),
            turn,
            met_by: met.iter().map(|a| a.id.clone()).collect(),
            met_at,
            claimed_by,
            returned: ((returned || stopped) && ran).then(|| own_last.state.clone()),
            returned_by: if returned || stopped {
                own_last.ended_by.clone()
            } else {
                None
            },
            returned_at,
            stopped,
            withdrawn: !withdrawn.is_empty(),
            replies: line.iter().flat_map(|c| c.replies.clone()).collect(),
            returned_artifacts: line
                .iter()
                .flat_map(|c| c.returned_artifacts.clone())
                .collect(),
            met_after: matches!(
                (truthy(met_at), truthy(returned_at)),
                (Some(met_at), Some(returned_at)) if met_at > returned_at
            ),
            paused,
            ended: !met.is_empty() || returned || stopped,
            ended_at: [met_at, returned_at, stopped_at]
                .into_iter()
                .filter_map(truthy)
                .reduce(f64::max),
        })
    }

    /// `_permission_form(form)`.
    fn permission_form(&mut self, form: Option<&Py>) -> R<bool> {
        let Some(form) = form.filter(|f| f.truthy()) else {
            return Ok(false);
        };
        let Some(form) = form.as_str() else {
            return fwd("a form named by something that isn't an id");
        };
        match self.rec.act(Some(form))? {
            Some(act) if act.is(DECISION_FORM) => says(&act, "permission"),
            _ => Ok(false),
        }
    }

    /// `_form_post(form)`: the post a decision form was asked on, or the answer post it was
    /// attached to.
    fn form_post(&mut self, form: &str) -> R<Option<String>> {
        let Some(act) = self.rec.act(Some(form))? else {
            return Ok(None);
        };
        if let Some(turn) = act.turn.filter(|t| !t.is_empty()) {
            return Ok(Some(turn));
        }
        Ok(self
            .rec
            .children(form)?
            .into_iter()
            .filter(|a| a.is(DECISION_FORM_ATTACHED))
            .find_map(|a| a.turn.filter(|t| !t.is_empty())))
    }

    /// `decision_form(form)`, as far as waiting reads it.
    fn form(&mut self, form: &Act) -> R<Form> {
        let Some(asked_under) = form.caused_by.clone().filter(|c| !c.is_empty()) else {
            return fwd("a decision form asked under no request");
        };
        let mut exps: Vec<(i64, Act)> = Vec::new();
        for a in self.rec.children(&asked_under)? {
            if a.is(EXPECTATION) && a.detail_get("form")?.and_then(Py::as_str) == Some(&form.id) {
                let index = match a.detail_get("index")? {
                    None => 0,
                    Some(Py::Int(digits)) => match digits.parse::<i64>() {
                        Ok(index) => index,
                        Err(_) => return fwd("a question index too large"),
                    },
                    Some(_) => return fwd("a question index that isn't a whole number"),
                };
                exps.push((index, a));
            }
        }
        exps.sort_by_key(|(index, _)| *index);
        let mut questions = Vec::new();
        let mut closed_ats: Vec<Option<f64>> = Vec::new();
        for (_, a) in exps {
            let s = self.state(&a.id)?;
            let at = |v: &Py| match v.get("at") {
                Some(Py::Float(at)) => Some(*at),
                _ => None,
            };
            closed_ats.push(if s.answer != Py::None {
                at(&s.answer)
            } else if s.withdrawn != Py::None {
                at(&s.withdrawn)
            } else if s.lapsed != Py::None {
                at(&s.lapsed)
            } else {
                None
            });
            questions.push(Question {
                expectation: a.id.clone(),
                of: s.carrier.clone(),
                question: a.detail_get("question")?.cloned().unwrap_or(Py::None),
                open: !s.present,
                answer: s.answer.clone(),
                withdrawn: s.withdrawn.clone(),
            });
        }
        let post = self.form_post(&form.id)?;
        let closed = !questions.is_empty() && !questions.iter().any(|q| q.open);
        let closed_at = if closed {
            // A question closed by something other than an answer, a withdrawal or a lapse (a
            // reply in words) has no time. Alone it is the form's: none. Beside others Python
            // cannot compare them, and reads nothing.
            if closed_ats.len() > 1 && closed_ats.iter().any(Option::is_none) {
                return fwd("a decision form closed with no time Python can compare");
            }
            closed_ats.into_iter().flatten().reduce(f64::max)
        } else {
            None
        };
        Ok(Form {
            form: form.id.clone(),
            post,
            closed,
            closed_at,
            questions,
        })
    }

    /// `_forms_waited(parent)` without the run's own permission questions.
    fn forms_waited(&mut self, parent: &str) -> R<Vec<Form>> {
        let mut out = Vec::new();
        for a in self.rec.children(parent)? {
            if a.is(DECISION_FORM) && !says(&a, "permission")? {
                out.push(self.form(&a)?);
            }
        }
        Ok(out)
    }

    /// `waiting_on(parent)`.
    fn waiting(&mut self, parent: &str) -> R<Waiting> {
        let (mut required, mut decisions, mut inputs) = (Vec::new(), Vec::new(), Vec::new());
        for a in self.rec.children(parent)? {
            if !a.is(EXPECTATION) {
                continue;
            }
            match a.detail_get("expects")?.and_then(Py::as_str) {
                Some("input") => {
                    let s = self.state(&a.id)?;
                    let (set, ready) = s.input.clone().expect("an input has its set read");
                    inputs.push(Input {
                        expectation: a.id.clone(),
                        set,
                        answered: s.present,
                        withdrawn: s.withdrawn.clone(),
                        marked_ready: ready.last().map(|r| r.id.clone()),
                        answers: ready
                            .last()
                            .map_or_else(|| Py::List(Vec::new()), |r| r.answers.clone()),
                        ready_at: ready.first().map(|r| r.at),
                    });
                }
                Some("decision") => {
                    let form = a.detail_get("form")?.cloned();
                    if self.permission_form(form.as_ref())? {
                        continue;
                    }
                    let s = self.state(&a.id)?;
                    let named = form.as_ref().is_some_and(Py::truthy);
                    let answers = if named {
                        s.replies.clone()
                    } else {
                        let mut out = Vec::new();
                        if s.carrier.is_some() {
                            let Some(turn) = a.turn.clone().filter(|t| !t.is_empty()) else {
                                return fwd("a decision with no Turn");
                            };
                            for (_, from) in self.rec.links_to(&turn, REPLIES_TO)? {
                                let Some(from) = from else {
                                    return fwd("a reply link from nothing");
                                };
                                let Some(entry) = self.rec.entry(&from)? else {
                                    return fwd("a reply the record does not hold");
                                };
                                if entry.attributed_to == s.carrier {
                                    out.push(Py::str(from));
                                }
                            }
                        }
                        out
                    };
                    decisions.push(Decision {
                        expectation: a.id.clone(),
                        owed_by: s.carrier.clone(),
                        answered: s.present,
                        withdrawn: s.withdrawn.clone(),
                        answers,
                        form: form.filter(Py::truthy),
                    });
                }
                _ => {
                    if says(&a, "returns_to")? {
                        required.push(self.child(&a.id)?);
                    }
                }
            }
        }
        let mut awaited = Vec::new();
        for w in self.awaits(parent)? {
            awaited.push(self.awaited(&w)?);
        }
        let forms = self.forms_waited(parent)?;
        let (mut child_decisions, mut child_forms) = (Vec::new(), Vec::new());
        for c in &required {
            for f in self.forms_waited(&c.expectation)? {
                for q in &f.questions {
                    child_decisions.push(pyjson::dict([
                        ("expectation", Py::str(&q.expectation)),
                        ("kind", Py::str("child-decision")),
                        (
                            "because",
                            Py::str("a decision a child this work delegated raised"),
                        ),
                        ("asked_by", Py::str(&c.expectation)),
                        ("carrier", opt(&c.carrier)),
                        ("form", Py::str(&f.form)),
                        ("post", opt(&f.post)),
                        ("owed_by", opt(&q.of)),
                        ("question", q.question.clone()),
                        ("answered", Py::Bool(!q.open)),
                        ("answer", q.answer.clone()),
                        ("withdrawn", q.withdrawn.clone()),
                        ("form_closed", Py::Bool(f.closed)),
                        ("closed_at", opt_at(f.closed_at)),
                    ]));
                    child_forms.push((f.form.clone(), f.closed, f.closed_at));
                }
            }
        }
        let mut outstanding: Vec<String> = Vec::new();
        outstanding.extend(required.iter().filter(|c| c.moving()).map(|c| c.expectation.clone()));
        outstanding.extend(decisions.iter().filter(|d| !d.answered).map(|d| d.expectation.clone()));
        outstanding.extend(inputs.iter().filter(|i| !i.answered).map(|i| i.expectation.clone()));
        outstanding.extend(awaited.iter().filter(|w| !w.ended).map(|w| w.expectation.clone()));
        let detached = self.detached(parent)?;
        Ok(Waiting {
            required,
            decisions,
            inputs,
            awaited,
            forms,
            child_decisions,
            child_forms,
            outstanding,
            detached,
        })
    }

    /// `_input_handover(sid)`: the own words and interpretations of an input's set, as a
    /// `work-resumed` act keeps them (`responses.handed(responses.handover(cv, sid))`): the own
    /// words no later version replaces, and every interpretation with its state, its reply and the
    /// answer the reply gave. Whether a pending proposal about the form's fields is out of date is
    /// read from the form's block, which this does not read: such a set is left unread.
    fn input_handover(&mut self, set: &Py) -> R<(Py, Py)> {
        let empty = (Py::List(Vec::new()), Py::List(Vec::new()));
        if !set.truthy() {
            return Ok(empty);
        }
        let Some(sid) = set.as_str() else {
            return fwd("a wait naming its set by something odd");
        };
        let is_set = self.rec.entry(sid)?.is_some_and(|e| {
            e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some("response-set")
        });
        if !is_set {
            return fwd("an input whose set the record does not hold");
        }
        let every = crate::inputs::members(self.rec, sid, "own-words")?;
        let mut replaced: HashSet<String> = HashSet::new();
        for (_, body, _, _) in &every {
            if !matches!(body.get("text"), Some(Py::Str(_))) {
                return fwd("own words that aren't text");
            }
            match body.get("replaces") {
                None | Some(Py::None) => {}
                Some(Py::List(ids)) => {
                    for id in ids {
                        let Some(id) = id.as_str() else {
                            return fwd("own words replacing something that isn't an id");
                        };
                        replaced.insert(id.to_owned());
                    }
                }
                Some(_) => return fwd("own words replacing something odd"),
            }
        }
        let words: Vec<Py> = every
            .iter()
            .filter(|(id, ..)| !replaced.contains(id))
            .map(|(id, ..)| Py::str(id))
            .collect();
        // The first reply to each interpretation is the only one that counts.
        let mut replies: HashMap<String, (String, Py)> = HashMap::new();
        for (id, body, _, _) in crate::inputs::members(self.rec, sid, "interpretation-reply")? {
            let Some(to) = body.get("interpretation").and_then(Py::as_str).map(str::to_owned)
            else {
                return fwd("a reply to no interpretation");
            };
            replies.entry(to).or_insert((id, body));
        }
        let mut proposals = Vec::new();
        for (id, body, _, _) in crate::inputs::members(self.rec, sid, "interpretation")? {
            let read_from = body.get("words").and_then(Py::as_str);
            if !every.iter().any(|(word, ..)| Some(word.as_str()) == read_from) {
                return fwd("an interpretation of words the set does not hold");
            }
            let (state, reply, answer) = match replies.get(&id) {
                Some((reply, said)) => {
                    let Some(outcome) = said.get("outcome") else {
                        return fwd("an interpretation reply with no outcome");
                    };
                    (
                        outcome.clone(),
                        Py::str(reply),
                        said.get("answer").cloned().unwrap_or(Py::None),
                    )
                }
                // A proposed row is never out of date.
                None if body
                    .get("proposes")
                    .and_then(|p| p.get("type"))
                    .and_then(Py::as_str)
                    == Some("add-row") =>
                {
                    (Py::str("pending"), Py::None, Py::None)
                }
                None => {
                    return fwd("a pending interpretation read against the form's fields");
                }
            };
            proposals.push(pyjson::dict([
                ("interpretation", Py::str(&id)),
                ("state", state),
                ("reply", reply),
                ("answer", answer),
            ]));
        }
        Ok((Py::List(words), Py::List(proposals)))
    }

    /// `recovery_hold(parent)`: is this work held on a recovered result?
    fn recovery_hold(&mut self, waiting: &Waiting, line: &[Act]) -> bool {
        let since = line
            .iter()
            .filter(|a| a.is(STARTED) || a.is(RESUMED))
            .map(|a| a.at)
            .fold(0.0, f64::max);
        waiting
            .required
            .iter()
            .any(|c| c.state == "recovered" && c.ended_at.is_some_and(|at| at != 0.0 && at > since))
            || waiting.awaited.iter().any(|w| {
                w.returned.as_deref() == Some("recovered")
                    && !w.met_after
                    && w.returned_at.is_some_and(|at| at > since)
            })
    }

    /// `interruption_hold(parent)`: is this work held on an interruption?
    fn interruption_hold(&mut self, waiting: &Waiting, line: &[Act]) -> R<bool> {
        // `max(runs, key=write order)`: every seq is its own.
        let latest = line
            .iter()
            .filter(|a| a.is(STARTED) || a.is(RESUMED))
            .max_by_key(|a| a.seq);
        let last = latest.map_or(-1, |a| a.seq);
        for a in line.iter().filter(|a| a.is(FAILED)) {
            if a.detail_get("terminal")?.and_then(Py::as_str) == Some("interrupted")
                && latest.is_some_and(|latest| a.caused_by.as_deref() == Some(latest.id.as_str()))
            {
                return Ok(true);
            }
        }
        for c in &waiting.required {
            if c.state != "interrupted" {
                continue;
            }
            let Some(end) = c.ended_by.clone().filter(|e| !e.is_empty()) else {
                continue;
            };
            let start = self.rec.act(Some(&end))?.and_then(|end| end.caused_by);
            let at = match start {
                Some(start) => self.rec.act(Some(&start))?.map_or(-1, |a| a.seq),
                None => -1,
            };
            if at > last {
                return Ok(true);
            }
        }
        for w in &waiting.awaited {
            if w.returned.as_deref() != Some("interrupted") || w.met_after {
                continue;
            }
            let Some(end) = w.returned_by.clone().filter(|e| !e.is_empty()) else {
                continue;
            };
            if self.rec.act(Some(&end))?.map_or(-1, |a| a.seq) > last {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// What `await_work` asks of work before it lets something wait on it (`awaited_state`).
pub(crate) struct AwaitedNow {
    pub(crate) met: bool,
    pub(crate) stopped: bool,
    pub(crate) withdrawn: bool,
    pub(crate) ended: bool,
    /// How its last run ended, where the wait on it has ended for that.
    pub(crate) returned: Option<String>,
}

/// `cv.awaited_state(awaited)`, as far as `await_work` reads it.
pub(crate) fn awaited_now(rec: &mut Rec<'_, '_>, awaited: &str) -> R<AwaitedNow> {
    let got = Reading::new(rec).awaited(awaited)?;
    Ok(AwaitedNow {
        met: !got.met_by.is_empty(),
        stopped: got.stopped,
        withdrawn: got.withdrawn,
        ended: got.ended,
        returned: got.returned,
    })
}

/// Artifacts returned under `awaited` and every continuation on its line
/// (`artifacts.awaited_returns`: `(awaited, *cv._continuation_line(awaited))`).
pub(crate) fn awaited_line_returns(rec: &mut Rec<'_, '_>, awaited: &str) -> R<Vec<Py>> {
    let mut r = Reading::new(rec);
    let mut lines = vec![awaited.to_owned()];
    lines.extend(r.line(awaited)?);
    let mut out = Vec::new();
    for line in lines {
        out.extend(r.child(&line)?.returned_artifacts);
    }
    Ok(out)
}

/// The report ids resumptions of this work already handed to its carrier (`handed_reports`).
fn reports_handed(own: &[Act]) -> R<HashSet<String>> {
    let mut out = HashSet::new();
    for a in own.iter().filter(|a| a.is(RESUMED)) {
        match a.detail_get("detached_reports")? {
            None => {}
            Some(Py::List(reports)) => {
                for report in reports {
                    match report.get("report").and_then(|r| r.get("id")) {
                        Some(Py::Str(id)) => {
                            out.insert(id.clone());
                        }
                        _ => return fwd("a handed-over report this can't read"),
                    }
                }
            }
            Some(_) => return fwd("handed-over reports that aren't a list"),
        }
    }
    Ok(out)
}

/// The decisions and the inputs this work asked for that nobody has answered
/// (`waiting_on(parent)["decisions"]` and `["inputs"]`, unanswered), in order.
pub(crate) fn open_asks(rec: &mut Rec<'_, '_>, parent: &str) -> R<(Vec<String>, Vec<String>)> {
    let waiting = Reading::new(rec).waiting(parent)?;
    Ok((
        waiting
            .decisions
            .iter()
            .filter(|d| !d.answered)
            .map(|d| d.expectation.clone())
            .collect(),
        waiting
            .inputs
            .iter()
            .filter(|i| !i.answered)
            .map(|i| i.expectation.clone())
            .collect(),
    ))
}

/// `completion.continuation(cv, expectation, owner_wait=..)`: what the record says can continue
/// this request, without reading prose.
pub(crate) fn continuation(
    rec: &mut Rec<'_, '_>,
    exp: &Act,
    owner_wait: Option<&str>,
    now: f64,
) -> R<Py> {
    let source = |kind: &str, id: &str| pyjson::dict([("kind", Py::str(kind)), ("ref", Py::str(id))]);
    let parent = carried_parent(rec, exp)?;
    let mut r = Reading::new(rec);
    let waiting = r.waiting(&exp.id)?;
    let own = r.own(&exp.id)?;
    let mut sources = Vec::new();
    for c in waiting.required.iter().filter(|c| c.moving()) {
        sources.push(source("child", &c.expectation));
    }
    // A child that returned with resume_on_return after this work last resumed will resume it
    // when the run ends.
    let resumed_at = own
        .iter()
        .filter(|a| a.is(RESUMED))
        .map(|a| a.at)
        .fold(0.0_f64, f64::max);
    for c in &waiting.required {
        if c.state == "returned" && c.resume_on_return && c.ended_at.unwrap_or(0.0) > resumed_at {
            sources.push(source("child", &c.expectation));
        }
    }
    for w in waiting.awaited.iter().filter(|w| !w.ended) {
        sources.push(source("work", &w.expectation));
    }
    for d in waiting.decisions.iter().filter(|d| !d.answered) {
        sources.push(source("decision", &d.expectation));
    }
    for i in waiting.inputs.iter().filter(|i| !i.answered) {
        sources.push(source("input", &i.expectation));
    }
    // An unreported helper counts only until its deadline.
    let handed = reports_handed(&own)?;
    for d in &waiting.detached {
        let counts = match &d.report {
            Some(report) => !handed.contains(&report.id),
            None => now <= d.deadline,
        };
        if counts {
            sources.push(source("detached", &d.operation));
        }
    }
    if let Some(parent) = parent {
        sources.push(source("parent", &parent));
    }
    if let Some(action) = owner_wait.filter(|a| !a.is_empty()) {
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

/// `completion._carried_parent`: the request this one returns to, while somebody still carries
/// it and the owner has not stopped it.
fn carried_parent(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Option<String>> {
    let Some(parent) = exp.caused_by.clone().filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    if !says(exp, "returns_to")? {
        return Ok(None);
    }
    if rec.expectation(Some(&parent))?.is_none() {
        return Ok(None);
    }
    let state = Reading::new(rec).state(&parent)?;
    if !state.satisfied_by.is_empty() || state.withdrawn.truthy() {
        return Ok(None);
    }
    if !state.carrier.as_deref().is_some_and(|c| !c.is_empty()) {
        return Ok(None);
    }
    if crate::session_work::parked_over(rec, &parent)?.is_some() {
        return Ok(None);
    }
    Ok(Some(parent))
}

/// One thing `completion._rules` says of a claim of met, in its order (rules 1 to 3).
pub(crate) enum Hold {
    /// Keeps the claim pending.
    Reason(String),
    /// Said beside it, and holds nothing.
    Note(String),
    /// What the runtime refused during a run that went on from it: a note where an independent
    /// review passed, else a reason.
    Refused(String),
    /// A review of this work that ended after the claim: a reason unless a review passed.
    ReviewEnded(String),
}

/// `completion.refused_in(end)`: what the runtime's own rules refused in the run `end` ended.
fn refused_in(end: &Act) -> R<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let denied = match end.detail_get("runtime_evidence")? {
        Some(evidence @ Py::Dict(_)) => evidence.get("denied").cloned(),
        _ => None,
    };
    let Some(denied) = denied.filter(Py::truthy) else {
        return Ok(out);
    };
    let Py::List(denied) = denied else {
        return fwd("denied actions that aren't a list");
    };
    for d in &denied {
        if !d.is_dict() {
            continue;
        }
        let action = match d.get("action") {
            Some(Py::Str(action)) if !action.is_empty() => action,
            Some(v) if v.truthy() => return fwd("a denied action `str()` would spell"),
            _ => continue,
        };
        let mut words: String = action.chars().take(40).collect();
        if let Some(Py::Str(command)) = d.get("command")
            && !command.trim_matches(crate::leases::is_py_space).is_empty()
        {
            words.push_str(&format!(" `{}`", crate::outcomes::claim_line(command, 120)));
        }
        if !out.contains(&words) {
            out.push(words);
        }
    }
    out.truncate(10);
    Ok(out)
}

/// `completion._rules` rules 1 to 3 for a claim of met by `execution`, in Python's order. `seq`
/// is the claim's place in the record, or `None` for one about to be written by a run that is
/// still going: it is then the newest write, and a run that already ended is the run end's to
/// reconcile, which forwards.
pub(crate) fn claim_holds(
    rec: &mut Rec<'_, '_>,
    exp: &Act,
    execution: Option<&str>,
    seq: Option<i64>,
    now: f64,
) -> R<Vec<Hold>> {
    let at = seq.unwrap_or(i64::MAX);
    let execution = execution.filter(|e| !e.is_empty());
    let mut holds = Vec::new();
    let unseen = match execution {
        Some(execution) => crate::mars::recovery::unseen_follow_ups(rec, exp, execution)?,
        None => Vec::new(),
    };
    let delegated: Vec<Act> = rec
        .children(&exp.id)?
        .into_iter()
        .filter(|a| a.is("work-delegated") && a.about.truthy())
        .collect();
    let mut r = Reading::new(rec);
    let own = r.own(&exp.id)?;
    // 1. the claimant's own run ended normally, and no run of this work started after the claim.
    if own.iter().any(|a| a.is(STARTED) && a.seq > at) {
        holds.push(Hold::Reason(
            "a later run started after the claim; it must make its own claim".to_owned(),
        ));
    }
    let mine: Vec<&Act> = own
        .iter()
        .filter(|a| {
            a.is(STARTED) && execution.is_some() && a.execution.as_deref() == execution && a.seq < at
        })
        .collect();
    if seq.is_none() && mine.is_empty() {
        return fwd("a claim by an execution with no run of this work");
    }
    if let Some(run) = mine.iter().max_by_key(|a| a.seq) {
        // `cv.run_end(run)`: by the start act, never by the execution id; the first written.
        let end = r
            .rec
            .children(&run.id)?
            .into_iter()
            .filter(is_end)
            .min_by_key(|a| a.seq);
        match end {
            None => holds.push(Hold::Reason("its run has not ended yet".to_owned())),
            Some(_) if seq.is_none() => {
                return fwd("a claim made after its run ended, which the end reconciles");
            }
            Some(end) => {
                let refused = refused_in(&end)?;
                if end.is(FAILED) {
                    let cancelled =
                        end.because.as_deref().is_some_and(|b| b.contains("terminal 'cancelled'"));
                    holds.push(Hold::Reason(if cancelled {
                        "its run was cancelled after the claim".to_owned()
                    } else if !refused.is_empty() {
                        format!(
                            "its run ended on a permission refusal after the claim: {}",
                            refused.join(", ")
                        )
                    } else {
                        "its run failed after the claim".to_owned()
                    }));
                } else if !refused.is_empty() {
                    holds.push(Hold::Refused(refused.join(", ")));
                }
            }
        }
    }
    // 1b. an owner follow-up the claimant's run was never given.
    if !unseen.is_empty() {
        holds.push(Hold::Reason(format!(
            "an owner follow-up arrived after this run began: {}",
            unseen.join(", ")
        )));
    }
    // 2. no decision or input it asked for is open, and no helper is unreported or unread.
    let waiting = r.waiting(&exp.id)?;
    let handed = reports_handed(&own)?;
    for d in &waiting.detached {
        match &d.report {
            // Past its deadline it continues nothing, so it holds nothing.
            None if now > d.deadline => {}
            None => holds.push(Hold::Reason(format!(
                "detached operation {} has no report yet",
                d.operation
            ))),
            Some(report) if !handed.contains(&report.id) => {
                if !mine.iter().any(|a| a.seq > report.seq) {
                    holds.push(Hold::Reason(format!(
                        "detached report {} has not been handed to its carrier",
                        report.id
                    )));
                }
            }
            Some(_) => {}
        }
    }
    for d in waiting.decisions.iter().filter(|d| !d.answered) {
        holds.push(Hold::Reason(format!("decision {} is open", d.expectation)));
    }
    for i in waiting.inputs.iter().filter(|i| !i.answered) {
        holds.push(Hold::Reason(format!("input {} is awaited", i.expectation)));
    }
    // 3. no child it waits on is unended, and no work it delegated is still running.
    let mut declared: HashSet<String> = HashSet::new();
    let mut halted: Vec<String> = Vec::new();
    for c in &waiting.required {
        declared.insert(c.expectation.clone());
        if c.moving() {
            holds.push(Hold::Reason(format!("child {} has not ended", c.expectation)));
        } else if c.state == "interrupted" {
            halted.push(c.expectation.clone());
        }
    }
    for w in waiting.awaited.iter().filter(|w| !w.ended) {
        holds.push(Hold::Reason(format!("awaited work {} has not ended", w.expectation)));
    }
    let mut running: Vec<String> = Vec::new();
    let mut children: Vec<(String, bool, Child)> = Vec::new();
    for a in &delegated {
        let child = match a.about_first()? {
            Some(Py::Str(child)) => child.clone(),
            _ => return fwd("a delegation naming something that isn't an id"),
        };
        let s = r.child(&child)?;
        if s.moving() {
            if !declared.contains(&child) && !running.contains(&child) {
                running.push(child.clone());
            }
        } else if s.state == "interrupted" {
            halted.push(child.clone());
        } else if s.claimed_met_by.is_empty() {
            holds.push(Hold::Note(format!("child {child} not met")));
        }
        children.push((child, says(a, "return_expected")?, s));
    }
    if !running.is_empty() {
        holds.push(Hold::Reason(format!(
            "delegated work still running: {}",
            running.join(", ")
        )));
    }
    // 3b. a review of this work, returning to its carrier, that ended after the claim.
    for (child, returns, s) in &children {
        if !returns || s.moving() {
            continue;
        }
        let Some(ended_by) = &s.ended_by else {
            continue;
        };
        let reviews_this = match r.expectation(child)?.detail_get("repository")? {
            Some(repo @ Py::Dict(_)) => repo.get("review_of").and_then(Py::as_str) == Some(&exp.id),
            _ => false,
        };
        if !reviews_this {
            continue;
        }
        if r.rec.act(Some(ended_by))?.is_some_and(|end| end.seq > at) {
            holds.push(Hold::ReviewEnded(format!(
                "review {child} of this work ended after this claim and recorded no pass: its \
                 carrier judges the review before the work is met"
            )));
        }
    }
    if !halted.is_empty() {
        let mut once: Vec<String> = Vec::new();
        for child in halted {
            if !once.contains(&child) {
                once.push(child);
            }
        }
        holds.push(Hold::Reason(format!(
            "delegated work stopped for a consent change and not restarted: {}",
            once.join(", ")
        )));
    }
    Ok(holds)
}

/// Whether handed-out work is still moving: `_child_state(id)["state"]` is running or not ended.
pub(crate) fn child_moving(rec: &mut Rec<'_, '_>, id: &str) -> R<bool> {
    Ok(Reading::new(rec).child(id)?.moving())
}

/// One child work needs back, as a review's readiness reads it (`waiting_on(..)["required"]`).
pub(crate) struct Handed {
    pub(crate) expectation: String,
    pub(crate) carrier: Option<String>,
    pub(crate) state: String,
    pub(crate) ended_by: Option<String>,
    pub(crate) ended_at: Option<f64>,
}

/// `cv.waiting_on(parent)["required"]`: the children delegated to be handed back, in order.
pub(crate) fn required_children(rec: &mut Rec<'_, '_>, parent: &str) -> R<Vec<Handed>> {
    Ok(Reading::new(rec)
        .waiting(parent)?
        .required
        .into_iter()
        .map(|c| Handed {
            expectation: c.expectation,
            carrier: c.carrier,
            state: c.state,
            ended_by: c.ended_by,
            ended_at: c.ended_at,
        })
        .collect())
}

/// `cv._child_state(expectation)`, as far as a review's readiness reads it.
pub(crate) fn child_now(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Handed> {
    let c = Reading::new(rec).child(expectation)?;
    Ok(Handed {
        expectation: c.expectation,
        carrier: c.carrier,
        state: c.state,
        ended_by: c.ended_by,
        ended_at: c.ended_at,
    })
}

/// The ids a resumption or a showing already handed over, under `key`.
fn handed(acts: &[Act], kinds: &[&str], key: &str) -> R<HashSet<String>> {
    let mut out = HashSet::new();
    for a in acts.iter().filter(|a| kinds.contains(&a.act.as_str())) {
        out.extend(id_list(a.detail_get(key)?)?);
    }
    Ok(out)
}

/// `Conversations.claim_resumption(parent, event=event)`: record, at most once per completion,
/// that this work resumes. The `work-resumed` act's id, or `None` with nothing written when the
/// work is still waiting, already answered, already running, or has nothing new to resume for.
pub(crate) fn claim(
    rec: &mut Rec<'_, '_>,
    parent: &str,
    event: Py,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Option<String>> {
    let Some(exp) = rec.expectation(Some(parent))? else {
        return Ok(None);
    };
    // Work the owner stopped does not resume.
    if crate::session_work::parked_over(rec, parent)?.is_some() {
        return Ok(None);
    }
    let mut r = Reading::new(rec);
    let state = r.state(parent)?;
    if !state.satisfied_by.is_empty() || !state.live.is_empty() {
        return Ok(None);
    }
    let waiting = r.waiting(parent)?;
    let own = state.mine.clone();
    // The owner's follow-ups it has not been given.
    let known = handed(&own, &[RESUMED, FOLLOW_UP_SHOWN], "follow_ups")?;
    let mut follow_ups: Vec<Act> = r
        .rec
        .children(parent)?
        .into_iter()
        .filter(|a| a.is(FOLLOW_UP_ATTACHED))
        .collect();
    follow_ups.sort_by_key(|a| a.seq);
    let told: Vec<String> = follow_ups
        .into_iter()
        .map(|a| a.id)
        .filter(|id| !known.contains(id))
        .collect();
    if !told.is_empty() && !own.iter().any(|a| a.is(STARTED) || is_end(a)) {
        // Its first run has not started: when that ends the follow-up is handed over.
        return Ok(None);
    }
    if waiting.required.is_empty()
        && waiting.awaited.is_empty()
        && waiting.inputs.is_empty()
        && waiting.forms.is_empty()
        && waiting.detached.is_empty()
        && told.is_empty()
    {
        return Ok(None);
    }
    let asked: HashSet<&str> = waiting
        .decisions
        .iter()
        .filter(|d| !d.answered)
        .map(|d| d.expectation.as_str())
        .collect();
    // Awaited work the owner stopped is over for whoever waited on it, and its stop is the change
    // the waiter is told of (`after_change(OwnerStopped)`).
    let stopped_awaited = r.stopped_awaited(&waiting)?;
    let holding: Vec<String> = waiting
        .outstanding
        .iter()
        .filter(|x| !asked.contains(x.as_str()))
        .filter(|x| !stopped_awaited.iter().any(|(s, _)| s == *x))
        .cloned()
        .collect();
    // A continuation is this work running.
    let continuing = r.line(parent)?;
    for c in &continuing {
        if !r.state(c)?.live.is_empty() || r.continuation_pending(c)? {
            return Ok(None);
        }
    }
    let mut line = own.clone();
    for c in &continuing {
        line.extend(r.own(c)?);
    }
    // Resumed and not yet started is this work about to run.
    if let Some(last) = line.iter().filter(|a| a.is(RESUMED)).map(|a| a.seq).max()
        && !line
            .iter()
            .any(|a| (a.is(STARTED) || is_end(a)) && a.seq > last)
    {
        return Ok(None);
    }
    // What the last run was given, by when.
    let (mut since, mut after_resume) = (0.0_f64, false);
    let mut by_at: Vec<&Act> = line.iter().collect();
    by_at.sort_by(|a, b| a.at.total_cmp(&b.at));
    for a in by_at {
        if a.is(RESUMED) {
            since = since.max(a.at);
            after_resume = true;
        } else if a.is(STARTED) {
            if !after_resume {
                since = since.max(a.at);
            }
            after_resume = false;
        }
    }
    let after = |at: Option<f64>| at.is_some_and(|at| at != 0.0 && at > since);
    let alone: Vec<String> = waiting
        .required
        .iter()
        .filter(|c| c.resume_on_return && !c.moving() && after(c.ended_at))
        .map(|c| c.expectation.clone())
        .collect();
    let handed_reports: HashSet<String> = {
        let mut out = HashSet::new();
        for a in line.iter().filter(|a| a.is(RESUMED)) {
            match a.detail_get("detached_reports")? {
                None => {}
                Some(Py::List(reports)) => {
                    for report in reports {
                        match report.get("report").and_then(|r| r.get("id")) {
                            Some(Py::Str(id)) => {
                                out.insert(id.clone());
                            }
                            _ => return fwd("a handed-over report this can't read"),
                        }
                    }
                }
                Some(_) => return fwd("handed-over reports that aren't a list"),
            }
        }
        out
    };
    let mut fresh_reports: Vec<&Detached> = Vec::new();
    for d in &waiting.detached {
        let Some(report) = &d.report else { continue };
        if r.stopped_by_owner(&d.arm)? || handed_reports.contains(&report.id) {
            continue;
        }
        fresh_reports.push(d);
    }
    let mut event = event;
    if let Some(first) = fresh_reports.first() {
        event = pyjson::dict([
            ("kind", Py::str("detached-reported")),
            ("operation", Py::str(&first.operation)),
            (
                "report",
                Py::str(&first.report.as_ref().expect("a fresh report").id),
            ),
            ("arming_post", opt(&first.arm.turn)),
            ("expectation", Py::str(parent)),
        ]);
    }
    if !holding.is_empty() && alone.is_empty() && told.is_empty() && fresh_reports.is_empty() {
        return Ok(None);
    }
    // Something new since this work last ran or was last resumed.
    let inputs_handed: HashSet<String> = {
        let mut out = HashSet::new();
        for a in line.iter().filter(|a| a.is(RESUMED)) {
            match a.detail_get("inputs")? {
                None => {}
                Some(v) if !v.truthy() => {}
                Some(Py::List(inputs)) => {
                    for i in inputs {
                        match i.get("expectation") {
                            Some(Py::Str(id)) => {
                                out.insert(id.clone());
                            }
                            _ => return fwd("a handed-over input this can't read"),
                        }
                    }
                }
                Some(_) => return fwd("handed-over inputs that aren't a list"),
            }
        }
        out
    };
    let fresh_input = waiting.inputs.iter().any(|i| {
        i.answered
            && i.marked_ready.as_deref().is_some_and(|m| !m.is_empty())
            && !inputs_handed.contains(&i.expectation)
            && after(i.ready_at)
    });
    let given = handed(&line, &[RESUMED], "forms")?;
    let closed_form = waiting
        .forms
        .iter()
        .any(|f| f.closed && !given.contains(&f.form) && after(f.closed_at));
    let kids_given = handed(&line, &[RESUMED], "child_forms")?;
    let kids_closed = waiting
        .child_forms
        .iter()
        .any(|(form, closed, at)| *closed && !kids_given.contains(form) && after(*at));
    if !(waiting.required.iter().any(|c| after(c.ended_at))
        || waiting.awaited.iter().any(|w| after(w.ended_at))
        || stopped_awaited.iter().any(|(_, at)| after(Some(*at)))
        || fresh_input
        || closed_form
        || kids_closed
        || !told.is_empty()
        || !fresh_reports.is_empty())
    {
        return Ok(None);
    }
    // A follow-up is a person continuing the work, which is what a recovered or interrupted
    // result waits for. The holds read this work's own line.
    if told.is_empty()
        && (r.recovery_hold(&waiting, &line) || r.interruption_hold(&waiting, &line)?)
    {
        return Ok(None);
    }
    let Some(carrier) = state.carrier.clone() else {
        return Ok(None);
    };
    let authority = r.authority(parent)?;
    let mut because = if !told.is_empty() {
        let mut said = "the owner gave a follow-up on this work".to_owned();
        if !holding.is_empty() {
            said.push_str("; other work it waits on is still outstanding");
        }
        said
    } else if !holding.is_empty() {
        "work delegated to be acted on alone returned, and other work it waits on is still \
         outstanding"
            .to_owned()
    } else if asked.is_empty() && !stopped_awaited.is_empty() {
        "the owner stopped work this work waited on; nothing else it declared it was waiting on \
         is outstanding"
            .to_owned()
    } else if asked.is_empty() {
        "nothing this work declared it was waiting on is outstanding".to_owned()
    } else {
        "nothing it waits on is outstanding but a question it asked, which stays open".to_owned()
    };
    because.push_str("; whether what came back is adequate is for its carrier to judge");

    let mut detail = pyjson::dict([("parent", Py::str(parent)), ("event", event)]);
    if !fresh_reports.is_empty() {
        let mut reports = Vec::new();
        for d in &fresh_reports {
            reports.push(d.py()?);
        }
        detail.set("detached_reports", Py::List(reports));
    }
    if !holding.is_empty() {
        detail.set("outstanding", ids(&holding));
    }
    if !asked.is_empty() {
        let mut open: Vec<String> = asked.iter().map(|id| (*id).to_owned()).collect();
        open.sort();
        detail.set("open_questions", ids(&open));
    }
    if !alone.is_empty() {
        detail.set("alone", ids(&alone));
    }
    if !told.is_empty() {
        detail.set("follow_ups", ids(&told));
    }
    detail.set(
        "required",
        Py::List(waiting.required.iter().map(Child::py).collect()),
    );
    detail.set(
        "decisions",
        Py::List(waiting.decisions.iter().map(Decision::py).collect()),
    );
    detail.set(
        "awaited",
        Py::List(waiting.awaited.iter().map(Awaited::py).collect()),
    );
    if !waiting.inputs.is_empty() {
        let mut inputs = Vec::new();
        for i in &waiting.inputs {
            let (words, proposals) = r.input_handover(&i.set)?;
            inputs.push(pyjson::dict([
                ("expectation", Py::str(&i.expectation)),
                ("set", i.set.clone()),
                ("marked_ready", opt(&i.marked_ready)),
                ("answers", i.answers.clone()),
                ("withdrawn", i.withdrawn.clone()),
                ("words", words),
                ("proposals", proposals),
            ]));
        }
        detail.set("inputs", Py::List(inputs));
    }
    if !waiting.forms.is_empty() {
        detail.set(
            "forms",
            Py::List(
                waiting
                    .forms
                    .iter()
                    .filter(|f| f.closed)
                    .map(|f| Py::str(&f.form))
                    .collect(),
            ),
        );
    }
    if !waiting.child_decisions.is_empty() {
        detail.set("child_decisions", Py::List(waiting.child_decisions.clone()));
        let mut closed: Vec<String> = Vec::new();
        for (form, is_closed, _) in &waiting.child_forms {
            if *is_closed && !closed.contains(form) {
                closed.push(form.clone());
            }
        }
        detail.set("child_forms", ids(&closed));
    }
    detail.set("carrier", Py::str(&carrier));
    detail.set(
        "authority",
        pyjson::dict([
            ("source", authority.source),
            ("origin", authority.origin),
            ("act", opt(&authority.act)),
            ("operations", ids(&authority.operations)),
        ]),
    );
    // Said, rather than left to be inferred: this act establishes no child as having done its work.
    detail.set("satisfied", Py::None);

    let id = new_id("opr");
    r.rec.tx.append_act(&ActRecord {
        id: id.clone(),
        at: now,
        actor: "mentis".into(),
        act: RESUMED.into(),
        conversation: exp.conversation.clone(),
        turn: exp.turn.clone(),
        execution: None,
        runtime: None,
        because: Some(because),
        caused_by: Some(parent.to_owned()),
        about: Some(Py::List(vec![Py::str(&carrier)])),
        detail: Some(detail),
    })?;
    r.rec.forget();
    Ok(Some(id))
}

/// One claim in its own writer transaction, as every caller outside a job makes it. `Ok(Err(why))`
/// is a shape this port does not read: nothing was written.
pub fn claim_once(
    writer: &Writer,
    root: &std::path::Path,
    parent: &str,
    event: Py,
    at: f64,
    id: String,
) -> Result<Result<Option<String>, String>, String> {
    let (root, parent) = (root.to_path_buf(), parent.to_owned());
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            let mut minted = Some(id);
            let mut take = |_: &str| minted.take().expect("one act per claim");
            match claim(&mut rec, &parent, event, at, &mut take) {
                Ok(act) => Ok(Ok(act)),
                Err(Stop::Forward(why)) => Ok(Err(why.to_owned())),
                Err(Stop::Write(error)) => Err(error),
            }
        })
        .map_err(|error| format!("the resumption claim failed: {error}"))
}

/// `completion._rules(cv, expectation, claim)` for a claim the record holds, as the native run
/// end reads it: `(reasons, notes)`, or `Err(why)` for a shape the one waiting model leaves
/// unread (the run end then falls back to its older reading). Reads only.
#[allow(clippy::type_complexity)]
pub fn claim_rules(
    writer: &Writer,
    root: &std::path::Path,
    claim: &str,
    now: f64,
) -> Result<Result<(Vec<String>, Vec<String>), String>, String> {
    let (root, claim) = (root.to_path_buf(), claim.to_owned());
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            let read = (|| -> R<(Vec<String>, Vec<String>)> {
                let Some(claim) = rec.act(Some(&claim))? else {
                    return fwd("a claim the record does not hold");
                };
                let Some(exp) = rec.expectation(claim.caused_by.as_deref())? else {
                    return fwd("a claim about something that is not a request");
                };
                crate::outcomes::claim_reasons(
                    &mut rec,
                    &exp,
                    claim.actor.as_deref(),
                    claim.execution.as_deref(),
                    Some(claim.seq),
                    now,
                )
            })();
            match read {
                Ok(got) => Ok(Ok(got)),
                Err(Stop::Forward(why)) => Ok(Err(why.to_owned())),
                Err(Stop::Write(error)) => Err(error),
            }
        })
        .map_err(|error| format!("the claim's rules could not be read: {error}"))
}

/// What the run resumed by `resumed_act` is told (`resume_dispatch`'s `work`), or why it is not
/// read, in a writer job of its own (the oracle's door; admission reads it in its own).
pub fn told(
    writer: &Writer,
    root: &std::path::Path,
    parent: &str,
    resumed_act: &str,
) -> Result<Result<Told, String>, String> {
    let (root, parent, resumed_act) = (root.to_path_buf(), parent.to_owned(), resumed_act.to_owned());
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            match words::words(&mut rec, &parent, &resumed_act) {
                Ok(told) => Ok(Ok(told)),
                Err(Stop::Forward(why)) => Ok(Err(why.to_owned())),
                Err(Stop::Write(error)) => Err(error),
            }
        })
        .map_err(|error| format!("the resumption's words could not be read: {error}"))
}

/// What the run carrying `expectation` is told of the post it replies to and of the posts its
/// delegated work answers to (`threads.reply_target_block`, `posts_lines(referenced_posts)`), or
/// why they are not read (the oracle's door).
pub fn told_posts(
    writer: &Writer,
    root: &std::path::Path,
    expectation: &str,
) -> Result<Result<(String, String), String>, String> {
    let (root, expectation) = (root.to_path_buf(), expectation.to_owned());
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            let read = words::reply_target_block(&mut rec, &expectation)
                .and_then(|replying| Ok((replying, words::posts(&mut rec, &expectation)?)));
            match read {
                Ok(told) => Ok(Ok(told)),
                Err(Stop::Forward(why)) => Ok(Err(why.to_owned())),
                Err(Stop::Write(error)) => Err(error),
            }
        })
        .map_err(|error| format!("what the run is told of posts could not be read: {error}"))
}

/// What the run carrying `expectation` is told it may read, given what it is told (`_offer`),
/// or why it is not read (the oracle's door).
pub fn told_offer(
    writer: &Writer,
    root: &std::path::Path,
    expectation: &str,
    delivered: Vec<String>,
) -> Result<Result<String, String>, String> {
    let (root, expectation) = (root.to_path_buf(), expectation.to_owned());
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            match crate::artifacts::offer_note(&mut rec, &expectation, delivered) {
                Ok(told) => Ok(Ok(told)),
                Err(Stop::Forward(why)) => Ok(Err(why.to_owned())),
                Err(Stop::Write(error)) => Err(error),
            }
        })
        .map_err(|error| format!("what the run may read could not be read: {error}"))
}

/// A question's state, as answering or withdrawing it reads it (`expectation_state`).
pub(crate) struct QuestionState {
    /// `expected_of`: who it was asked of.
    pub(crate) of: Option<String>,
    /// `response_present`.
    pub(crate) closed: bool,
    /// The reply that answered a form's question.
    pub(crate) answered: Option<Py>,
    /// The act that withdrew it.
    pub(crate) withdrawn: Option<Py>,
    /// Why it stopped being asked: `(the lapsing act, its because)`.
    pub(crate) lapsed: Option<(Py, Py)>,
}

pub(crate) fn question_state(rec: &mut Rec<'_, '_>, expectation: &str) -> R<QuestionState> {
    let state = Reading::new(rec).state(expectation)?;
    let of = |value: &Py, key: &str| {
        (*value != Py::None).then(|| value.get(key).cloned().unwrap_or(Py::None))
    };
    Ok(QuestionState {
        of: state.carrier,
        closed: state.present,
        answered: of(&state.answer, "reply"),
        withdrawn: of(&state.withdrawn, "act"),
        lapsed: (state.lapsed != Py::None).then(|| {
            let said = |key: &str| state.lapsed.get(key).cloned().unwrap_or(Py::None);
            (said("act"), said("because"))
        }),
    })
}

/// `posting.asks_back`: whether an answer in the owner's own words reads as a question back.
fn asks_back(words: &str) -> bool {
    const ASKING: [&str; 7] = ["how", "what", "why", "which", "where", "can", "could"];
    let words: Vec<&str> = words
        .split(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
        .filter(|w| !w.is_empty())
        .collect();
    let (Some(first), Some(last)) = (words.first(), words.last()) else {
        return false;
    };
    let first = first.trim_matches([',', ':', ';', '.', '!']).to_lowercase();
    last.ends_with('?') || ASKING.contains(&first.as_str())
}

/// How much of the owner's own words a restate quotes (`OWNER_SAID_MAX` in `posting.py`).
const OWNER_SAID_MAX: usize = 2000;

/// The owner's own words as a restate quotes them (`posting._owner_words`): trimmed, and cut at
/// [`OWNER_SAID_MAX`] characters with the cut said, naming the reply Turn that holds the rest.
pub(crate) fn owner_words(words: &str, reply: Option<&str>) -> String {
    let words = words.trim();
    let total = words.chars().count();
    if total <= OWNER_SAID_MAX {
        return words.to_owned();
    }
    let kept: String = words.chars().take(OWNER_SAID_MAX).collect();
    match reply.filter(|reply| !reply.is_empty()) {
        Some(reply) => format!(
            "{kept}\u{2026} [cut at {OWNER_SAID_MAX} of {total} characters; resolve {reply} for the rest]"
        ),
        None => format!("{kept}\u{2026} [cut at {OWNER_SAID_MAX} of {total} characters]"),
    }
}

/// `posting.resume_closed_form`: if the question's decision form is now closed, resume the work
/// that asked it -- or, for a delegated asker that has already returned, the work it returns to --
/// once, through the one claim. `(work resumed, its act)`.
pub(crate) fn resume_closed_form(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Option<(String, String)>> {
    let Some(exp) = rec.act(Some(expectation))? else {
        return Ok(None);
    };
    let Some(form) = exp.detail_text("form")? else {
        return Ok(None);
    };
    let Some(act) = rec.act(Some(&form))?.filter(|a| a.is(DECISION_FORM)) else {
        return Ok(None);
    };
    let Some(request) = act.caused_by.clone().filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    let mut reading = Reading::new(rec);
    let read = reading.form(&act)?;
    if !read.closed {
        return Ok(None);
    }
    let returns_to = match reading.rec.act(Some(&request))? {
        Some(asker) if says(&asker, "returns_to")? => {
            asker.caused_by.clone().filter(|c| !c.is_empty())
        }
        _ => None,
    };
    let returned = returns_to.is_some() && reading.child(&request)?.state == "returned";
    let target = match returns_to {
        Some(parent) if returned => parent,
        _ => request.clone(),
    };
    // The questions the owner could not act on as asked (`unanswerable_as_asked`).
    let mut restate = Vec::new();
    for question in &read.questions {
        let because = question
            .withdrawn
            .get("because")
            .and_then(Py::as_str)
            .map(str::trim)
            .filter(|said| !said.is_empty());
        let said = |why: &str, words: &str, reply: Option<&str>| {
            pyjson::dict([
                ("question", Py::str(&question.expectation)),
                ("why", Py::str(why)),
                ("owner_said", Py::str(owner_words(words, reply))),
            ])
        };
        if let Some(because) = because {
            let reply = question.withdrawn.get("reply").and_then(Py::as_str);
            restate.push(said("withdrawn", because, reply));
        } else if question.answer.get("words").is_some_and(Py::truthy)
            && let Some(reply) = question.answer.get("reply").and_then(Py::as_str)
        {
            let Some(entry) = reading.rec.entry(reply)? else {
                continue;
            };
            let Some(Py::List(parts)) = entry.body.get("parts") else {
                return fwd("an answer whose parts Python reads");
            };
            let words: String = parts
                .iter()
                .filter(|part| {
                    matches!(
                        part.get("type").and_then(Py::as_str),
                        Some("text" | "topic" | "turn" | "conversation" | "acquired" | "object")
                    )
                })
                .filter_map(|part| part.get("text").and_then(Py::as_str))
                .collect();
            if asks_back(&words) {
                restate.push(said("asked-back", &words, Some(reply)));
            }
        }
    }
    let mut event = pyjson::dict([
        ("kind", Py::str("decision-form-closed")),
        ("form", Py::str(&form)),
        ("expectation", Py::str(expectation)),
        ("asked_by", Py::str(&request)),
        ("question", Py::str(expectation)),
        (
            "resumes",
            Py::str(if returned { "parent" } else { "asker" }),
        ),
    ]);
    if !restate.is_empty() {
        event.set("restate", Py::List(restate));
    }
    Ok(claim(rec, &target, event, now, new_id)?.map(|claimed| (target, claimed)))
}

/// What a run's end resumed, and what it could not read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AfterRun {
    /// (the work resumed, its `work-resumed` act): each is dispatched again, to whoever carries
    /// it now, by the caller once this is durable.
    pub resumed: Vec<(String, String)>,
    /// (the work, why): candidates this port could not read, each recorded as a
    /// `problem-noticed` act under the work.
    pub unread: Vec<(String, String)>,
    /// (the work, its `work-resumed` act, the refusal's words): a resumption claimed whose
    /// dispatch Python's `_resume` raises on (`resume_dispatch` reading the words of a managed
    /// request that may not be carried). As in Python, the claim stands, that work is not
    /// dispatched, and nothing after it is asked: the raise leaves `resume_if_ready`. Nothing is
    /// recorded of it (Python prints the traceback); the caller says it.
    pub raised: Option<(String, String, String)>,
}

/// `dispatch.resume_if_ready(st, expectation)`: resume whatever was waiting on this run, if it no
/// longer waits on anything. Three kinds of candidate: the work this run's request was raised
/// under, the request itself, and any work that declared it waits on this request. A candidate
/// that does not resume may have stopped by this run ending, so what waits on it is asked in
/// turn, and the request it continues.
///
/// One writer transaction per candidate, as Python's one `atomic()` per claim: the act is the
/// guard, whoever else is ending at the same moment.
pub fn after_run(
    writer: &Writer,
    root: &std::path::Path,
    expectation: &str,
    now: &mut dyn FnMut() -> f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> Result<AfterRun, String> {
    after_with(writer, root, expectation, &RUN_ENDED, now, new_id)
}

/// What a resumption's `event` calls each kind of candidate.
struct Kinds {
    /// The work the changed request was raised under.
    over: &'static str,
    /// The changed request itself.
    own: &'static str,
    /// Work that declared it waits on the changed request.
    awaited: &'static str,
    /// What changed, said in the event beside the request (`None` for a run's end, as Python says
    /// it).
    change: Option<&'static str>,
}

const RUN_ENDED: Kinds = Kinds {
    over: "child-ended",
    own: "own-run-ended",
    awaited: "awaited-run-ended",
    change: None,
};

/// Why a request's standing changed outside a run's end (see [`after_change`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// A claim of met held pending was reconciled to met (`completion::reconcile_pending`): a
    /// review verdict or an owner's answer released it after its run had ended.
    ClaimReconciled,
    /// The owner stopped it (`NativeOwnerStop`): nothing under it starts or resumes again.
    OwnerStopped,
}

impl Change {
    fn kinds(self) -> &'static Kinds {
        const RECONCILED: Kinds = Kinds {
            over: "child-changed",
            own: "own-changed",
            awaited: "awaited-changed",
            change: Some("claim-reconciled"),
        };
        const STOPPED: Kinds = Kinds {
            over: "child-changed",
            own: "own-changed",
            awaited: "awaited-changed",
            change: Some("owner-stopped"),
        };
        match self {
            Change::ClaimReconciled => &RECONCILED,
            Change::OwnerStopped => &STOPPED,
        }
    }
}

/// THE DEPENDENCY CHANGED WITHOUT A RUN ENDING: resume whatever was waiting on `expectation`, as a
/// run's end does ([`after_run`]), when its standing changed by an act outside any run -- a claim
/// of met reconciled later, or the owner's stop. Called once per such act by the writer of that
/// act, never on a timer: the same candidates as a run's end, each judged by the one claim
/// ([`claim`]), so work that still waits on something else, or has nothing new, stays suspended
/// and nothing is written for it. Native only: Python's dispatcher has no such act to answer.
pub fn after_change(
    writer: &Writer,
    root: &std::path::Path,
    expectation: &str,
    change: Change,
    now: &mut dyn FnMut() -> f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> Result<AfterRun, String> {
    after_with(writer, root, expectation, change.kinds(), now, new_id)
}

fn after_with(
    writer: &Writer,
    root: &std::path::Path,
    expectation: &str,
    kinds: &'static Kinds,
    now: &mut dyn FnMut() -> f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> Result<AfterRun, String> {
    let mut out = AfterRun::default();
    if expectation.is_empty() {
        return Ok(out);
    }
    let first = {
        let (root, ended) = (root.to_path_buf(), expectation.to_owned());
        writer
            .run(move |tx| {
                let mut rec = Rec::new(tx, &root);
                let Some(own) = rec.act(Some(&ended)).map_err(stop)? else {
                    return Ok(None);
                };
                let mut r = Reading::new(&mut rec);
                let waiters = match r.awaited_by(&ended) {
                    Ok(waiters) => Ok(waiters),
                    Err(Stop::Forward(why)) => Err(why.to_owned()),
                    Err(Stop::Write(error)) => return Err(error),
                };
                Ok(Some((own.caused_by, waiters)))
            })
            .map_err(|error| format!("reading what awaited {expectation} failed: {error}"))?
    };
    let Some((over, waiters)) = first else {
        return Ok(out);
    };
    let mut candidates: std::collections::VecDeque<(String, &'static str, String)> =
        std::collections::VecDeque::new();
    if let Some(over) = over.filter(|o| !o.is_empty()) {
        candidates.push_back((over, kinds.over, expectation.to_owned()));
    }
    candidates.push_back((expectation.to_owned(), kinds.own, expectation.to_owned()));
    match waiters {
        Ok(waiters) => {
            for w in waiters {
                candidates.push_back((w, kinds.awaited, expectation.to_owned()));
            }
        }
        Err(why) => {
            // Losing every waiter at once: said in the record, because nothing polls.
            notice(
                writer,
                expectation,
                "reading which work awaited this one failed, so any work waiting on it was not \
                 resumed and nothing will retry: continuing it is somebody's act",
                &why,
                now(),
                new_id("opr"),
            )?;
            out.unread.push((expectation.to_owned(), why));
        }
    }
    let mut asked: HashSet<String> = HashSet::new();
    // An id is minted only for an act that is written: one a claim did not use is the next one's.
    let mut spare: Option<String> = None;
    while let Some((parent, kind, ended)) = candidates.pop_front() {
        if parent.is_empty() || !asked.insert(parent.clone()) {
            continue;
        }
        let at = now();
        let id = spare.take().unwrap_or_else(|| new_id("opr"));
        let kept = id.clone();
        let (root, work, ended_work) = (root.to_path_buf(), parent.clone(), ended.clone());
        let asked_of = writer
            .run(move |tx| {
                let mut rec = Rec::new(tx, &root);
                let mut event = pyjson::dict([
                    ("kind", Py::str(kind)),
                    ("expectation", Py::str(&ended_work)),
                ]);
                if let Some(change) = kinds.change {
                    event.set("change", Py::str(change));
                }
                let mut minted = Some(id);
                let mut take = |_: &str| minted.take().expect("one act per claim");
                match claim(&mut rec, &work, event, at, &mut take) {
                    Ok(Some(act)) => match words::raised(&mut rec, &work, &act) {
                        Ok(None) => Ok(Asked::Resumed(act)),
                        Ok(Some(raised)) => Ok(Asked::Raised(act, raised.error)),
                        // Its words are not read here: dispatched, and told as its record.
                        Err(Stop::Forward(_)) => Ok(Asked::Resumed(act)),
                        Err(Stop::Write(error)) => Err(error),
                    },
                    Ok(None) => {
                        // It did not resume: has it stopped by this run ending?
                        let mut r = Reading::new(&mut rec);
                        match next_candidates(&mut r, &work, kinds) {
                            Ok(next) => Ok(Asked::Not(next)),
                            Err(Stop::Forward(why)) => Ok(Asked::Unread(why.to_owned())),
                            Err(Stop::Write(error)) => Err(error),
                        }
                    }
                    Err(Stop::Forward(why)) => Ok(Asked::Unread(why.to_owned())),
                    Err(Stop::Write(error)) => Err(error),
                }
            })
            .map_err(|error| format!("asking whether {parent} resumes failed: {error}"))?;
        match asked_of {
            Asked::Resumed(act) => out.resumed.push((parent, act)),
            Asked::Raised(act, error) => {
                out.raised = Some((parent, act, error));
                break;
            }
            Asked::Not(next) => {
                spare = Some(kept);
                candidates.extend(next);
            }
            Asked::Unread(why) => {
                notice(
                    writer,
                    &parent,
                    "whether this work resumes could not be read when something it waits on \
                     ended, so it was not resumed and nothing will retry: continuing it is \
                     somebody's act",
                    &why,
                    now(),
                    kept,
                )?;
                out.unread.push((parent, why));
            }
        }
    }
    Ok(out)
}

enum Asked {
    Resumed(String),
    Raised(String, String),
    Not(Vec<(String, &'static str, String)>),
    Unread(String),
}

/// What is asked in turn of work that did not resume and has stopped: what waits on it, and the
/// request it continues.
fn next_candidates(
    r: &mut Reading<'_, '_, '_>,
    parent: &str,
    kinds: &'static Kinds,
) -> R<Vec<(String, &'static str, String)>> {
    let mut next = Vec::new();
    if r.rec.expectation(Some(parent))?.is_none() || !r.stopped(parent)?.0 {
        return Ok(next);
    }
    for w in r.awaited_by(parent)? {
        next.push((w, kinds.awaited, parent.to_owned()));
    }
    let over = r.rec.act(Some(parent))?.and_then(|a| a.caused_by);
    if let Some(over) = over.filter(|o| !o.is_empty())
        && r.continuations_of(&over)?.iter().any(|c| c == parent)
    {
        next.push((over, kinds.over, parent.to_owned()));
    }
    Ok(next)
}

fn stop(stop: Stop) -> WriteError {
    match stop {
        Stop::Write(error) => error,
        Stop::Forward(detail) => WriteError::Refused {
            detail: format!("native resumption could not read {detail}"),
        },
    }
}

/// Say in the record that work was not resumed, because nothing will come back for it.
fn notice(
    writer: &Writer,
    work: &str,
    because: &'static str,
    why: &str,
    at: f64,
    id: String,
) -> Result<(), String> {
    let (work, why) = (work.to_owned(), why.to_owned());
    writer
        .run(move |tx| {
            let root = std::path::Path::new("");
            let mut rec = Rec::new(tx, root);
            let Some(own) = rec.act(Some(&work)).map_err(stop)? else {
                return Ok(());
            };
            rec.tx.append_act(&ActRecord {
                id,
                at,
                actor: own.actor.clone().unwrap_or_else(|| "mentis".into()),
                act: "problem-noticed".into(),
                conversation: own.conversation.clone(),
                turn: own.turn.clone(),
                execution: None,
                runtime: None,
                because: Some(because.into()),
                caused_by: Some(work.clone()),
                about: None,
                detail: Some(pyjson::dict([
                    ("error", Py::str(format!("NotReadNatively: {why}"))),
                    ("awaited_expectation", Py::str(&work)),
                ])),
            })?;
            Ok(())
        })
        .map_err(|error| format!("the unread resumption was not recorded: {error}"))
}

/// `posting.already_carried` for a request being recorded in this writer job: what the same person
/// already has being carried in the Conversation, as the words appended to the new request's
/// task. A shape it does not read yet is said and left out: it never refuses the request.
pub(crate) fn carried_note(
    rec: &mut crate::artifacts::Rec<'_, '_>,
    conversation: &str,
    author: &str,
    expectation: &str,
    turn: &str,
    continues: Option<&str>,
) -> String {
    let mut scope = crate::artifacts::InTxn {
        tx: &mut rec.tx,
        n: 0,
    };
    match mentis_ops::compose::already_carried(
        &mut scope,
        conversation,
        author,
        expectation,
        Some(turn),
        continues,
    ) {
        Ok(said) => said,
        Err(why) => {
            eprintln!(
                "native dispatch of {expectation}: what its author already has being carried is \
                 not told: {why}"
            );
            String::new()
        }
    }
}

#[cfg(test)]
mod owner_words_tests {
    use super::{OWNER_SAID_MAX, owner_words};

    #[test]
    fn short_words_are_quoted_whole_and_long_ones_are_cut_with_the_cut_said() {
        assert_eq!(owner_words("  Why?  ", Some("ent-reply")), "Why?");
        let exact = "é".repeat(OWNER_SAID_MAX);
        assert_eq!(owner_words(&exact, Some("ent-reply")), exact);
        let long = format!("{}TAIL", "é".repeat(OWNER_SAID_MAX));
        assert_eq!(
            owner_words(&long, Some("ent-reply")),
            format!(
                "{}\u{2026} [cut at 2000 of 2004 characters; resolve ent-reply for the rest]",
                "é".repeat(OWNER_SAID_MAX)
            )
        );
        assert_eq!(
            owner_words(&long, None),
            format!(
                "{}\u{2026} [cut at 2000 of 2004 characters]",
                "é".repeat(OWNER_SAID_MAX)
            )
        );
    }
}
