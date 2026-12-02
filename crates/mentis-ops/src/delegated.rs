//! `runs._delegated`: the Mentis-delegated work a run's request is still waiting on, read as
//! `Conversations.waiting_on` (`conversation/__init__.py:5112`) reads it, so what `/api/working`
//! shows is what resumption waits for.
//!
//! Only the parts `_delegated` says are read: the required children (`_child_state`), the decisions
//! (less a run's permission question, `_permission_form`), the inputs, and the awaited work
//! (`awaits`, `awaited_state`) that is outstanding. Every expectation among them is read in one
//! batch ([`crate::expectation_states`]), with the acts under them; which runs are live is the
//! record's open starts and the front's live handles, by `expectation_state`'s rule.
//!
//! **Python's `except Exception: return None`.** Where Python would raise on the record, this
//! forwards rather than say either "nothing" or something: Python's answer is then the one given.
//! Awaited work that is neither claimed met nor a delegated child still running or returned ends a
//! wait when it has stopped (`_stop_walk`): walked iteratively and unboundedly over indexed reads.

use std::collections::{HashMap, HashSet, VecDeque};

use mentis_record::{Id, ReadScope};

use crate::OpError;
use crate::acts::Act;
use crate::consent::Kids;
use crate::expectation_states::{self, ExpectationState};
use crate::forms;
use crate::overlay::ActiveExecution;
use crate::pyjson::{Py, dict};
use crate::stored::{Object, python_says};

/// What ends a run, `RUN_ENDS`.
const RUN_ENDS: [&str; 3] = ["result-returned", "delivery-failed", "result-recovered"];

/// The most statements one request's reading runs: its children, its decision forms, the batch of
/// states ([`expectation_states::ExpectationStates`]' eight), the awaited acts and the names.
pub const STATEMENTS: u32 = 1 + 1 + 8 + 1 + mentis_rules::STATEMENTS;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Input,
    Decision,
    Required,
}

/// `expectation_state(...)["live_execution"]` is not empty: the record's open starts, or a live
/// handle naming this expectation, or one naming none of this carrier in this Conversation.
fn live(state: &ExpectationState, active: &[ActiveExecution]) -> bool {
    if !state.durable_open.is_empty() {
        return true;
    }
    let responder = state.expected_of.as_deref().filter(|who| !who.is_empty());
    active.iter().any(|e| {
        e.for_expectation.as_deref() == Some(state.expectation.as_str())
            || (e.for_expectation.is_none()
                && responder == Some(e.participant.as_str())
                && e.conversation == state.conversation)
    })
}

/// `_child_state(...)["state"]` as far as waiting reads it: `Some("running")`, `Some("not-ended")`,
/// or `None` for a child whose run has ended. What Python reads besides, and would raise at, is
/// checked here too.
fn child_state(
    state: &ExpectationState,
    own: &[&Act],
    active: &[ActiveExecution],
) -> Result<Option<&'static str>, OpError> {
    // `returned_artifacts`: `a["about"][0] for a in _children(expectation) if ... and a["about"]`
    for act in own {
        if act.caused_by.as_deref() == Some(state.expectation.as_str())
            && act.is("artifact-returned")
            && act.about()?.truthy() != Some(false)
        {
            let about = act.about()?;
            if about.items().is_none() && !about.text().starts_with('"') {
                return Err(python_says(
                    "a returned artifact whose `about` isn't a list",
                ));
            }
        }
    }
    let mut last: Option<&Act> = None;
    let mut moved: Option<f64> = None;
    for act in own {
        if act
            .act
            .as_deref()
            .is_some_and(|name| RUN_ENDS.contains(&name))
            && last.is_none_or(|held| act.at > held.at)
        {
            last = Some(act);
        }
        if act.is("work-reassigned") && moved.is_none_or(|held| act.at > held) {
            moved = Some(act.at);
        }
    }
    if live(state, active) {
        return Ok(Some("running"));
    }
    let Some(last) = last else {
        return Ok(Some("not-ended"));
    };
    if moved.is_some_and(|at| at > last.at) {
        return Ok(Some("not-ended"));
    }
    if !last.is("result-returned") && !last.is("result-recovered") {
        // `last["detail"].get("terminal")`
        Object::exactly(last.detail()?.text())?;
    }
    Ok(None)
}

/// The record's word for a child's state, not a liveness claim.
fn said(state: &str) -> &str {
    match state {
        "running" => "run open, no end recorded",
        "not-ended" => "not started",
        other => other,
    }
}

/// `awaits(expectation)`: awaited work ids declared under these children, in declared order.
fn awaits_of(children: &[Act]) -> Result<Vec<String>, OpError> {
    let mut awaited: Vec<String> = Vec::new();
    for act in children {
        if !act.is("work-awaited") {
            continue;
        }
        let about = act.about()?;
        if about.truthy() == Some(false) {
            continue;
        }
        let first = about
            .items()
            .and_then(|items| items.into_iter().next())
            .ok_or_else(|| python_says("an awaited act whose `about` isn't a list"))?;
        let id = first
            .string()?
            .ok_or_else(|| python_says("awaited work that isn't a reference"))?;
        if !awaited.contains(&id) {
            awaited.push(id);
        }
    }
    Ok(awaited)
}

/// Iterative, unbounded `_stop_walk` (`conversation/__init__.py:5826`) over indexed reads.
struct StopWalk<'a> {
    scope: &'a mut dyn ReadScope,
    kids: &'a mut Kids,
    active: &'a [ActiveExecution],
    states: HashMap<String, ExpectationState>,
    under_by_cause: HashMap<String, Vec<Act>>,
    seen_under: HashSet<String>,
    acts: HashMap<String, Option<Act>>,
    lines: HashMap<String, Vec<String>>,
}

impl<'a> StopWalk<'a> {
    fn new(
        scope: &'a mut dyn ReadScope,
        kids: &'a mut Kids,
        active: &'a [ActiveExecution],
        states: Vec<ExpectationState>,
        under: Vec<Act>,
        known_acts: Vec<Act>,
    ) -> Self {
        let states = states
            .into_iter()
            .map(|s| (s.expectation.clone(), s))
            .collect();
        let mut under_by_cause: HashMap<String, Vec<Act>> = HashMap::new();
        let mut seen_under = HashSet::new();
        for act in under {
            if seen_under.insert(act.id.clone())
                && let Some(cause) = act.caused_by.clone()
            {
                under_by_cause.entry(cause).or_default().push(act);
            }
        }
        let acts = known_acts
            .into_iter()
            .map(|a| (a.id.clone(), Some(a)))
            .collect();
        Self {
            scope,
            kids,
            active,
            states,
            under_by_cause,
            seen_under,
            acts,
            lines: HashMap::new(),
        }
    }

    fn ensure_state(&mut self, id: &str) -> Result<(), OpError> {
        if self.states.contains_key(id) {
            return Ok(());
        }
        let (states, under) = expectation_states::states_and_under(self.scope, &[id.to_owned()])?;
        for s in states {
            self.states.insert(s.expectation.clone(), s);
        }
        for act in under {
            if self.seen_under.insert(act.id.clone())
                && let Some(cause) = act.caused_by.clone()
            {
                self.under_by_cause.entry(cause).or_default().push(act);
            }
        }
        if !self.states.contains_key(id) {
            return Err(python_says("no such expectation"));
        }
        Ok(())
    }

    fn state(&mut self, id: &str) -> Result<&ExpectationState, OpError> {
        self.ensure_state(id)?;
        self.states
            .get(id)
            .ok_or_else(|| python_says("no such expectation"))
    }

    fn act_of(&mut self, id: &str) -> Result<Option<Act>, OpError> {
        if let Some(found) = self.acts.get(id) {
            return Ok(found.clone());
        }
        let list = mentis_rules::id_list([id]);
        let found = forms::read_acts(self.scope, forms::BY_ID, &list)?
            .into_iter()
            .next();
        self.acts.insert(id.to_owned(), found.clone());
        Ok(found)
    }

    fn own_acts(&mut self, id: &str) -> Result<Vec<Act>, OpError> {
        self.ensure_state(id)?;
        let tree: HashMap<&str, Vec<&Act>> = self
            .under_by_cause
            .iter()
            .map(|(k, v)| (k.as_str(), v.iter().collect()))
            .collect();
        Ok(forms::own_acts(id, &tree).into_iter().cloned().collect())
    }

    fn child_state_of(&mut self, id: &str) -> Result<Option<&'static str>, OpError> {
        let own = self.own_acts(id)?;
        let refs: Vec<&Act> = own.iter().collect();
        let st = self
            .states
            .get(id)
            .ok_or_else(|| python_says("no such expectation"))?;
        child_state(st, &refs, self.active)
    }

    fn closed_acts(&mut self, id: &str) -> Result<(bool, bool), OpError> {
        let own = self.own_acts(id)?;
        let mut met = false;
        let mut withdrawn = false;
        for act in own.iter().filter(|act| act.is("expectation-met")) {
            if act.detail_object()?.is_truthy("withdrawn")? {
                withdrawn = true;
            } else {
                met = true;
            }
        }
        Ok((met, withdrawn))
    }

    fn returns_to(&mut self, id: &str) -> Result<bool, OpError> {
        let act = self
            .act_of(id)?
            .ok_or_else(|| python_says("no such expectation"))?;
        Object::or_empty(act.detail()?.text())?.is_truthy("returns_to")
    }

    /// `continuation_pending(continuation)`: recorded or resumed, not started or ended since.
    fn continuation_pending(&mut self, id: &str) -> Result<bool, OpError> {
        let st = self.state(id)?;
        if !st.satisfied_by.is_empty() || st.withdrawn.is_some() {
            return Ok(false);
        }
        let own = self.own_acts(id)?;
        let mut moved: HashSet<String> = HashSet::new();
        let mut resumed: HashSet<String> = HashSet::new();
        for act in &own {
            if act.is("execution-started")
                || act
                    .act
                    .as_deref()
                    .is_some_and(|name| RUN_ENDS.contains(&name))
            {
                moved.insert(act.id.clone());
            } else if act.is("work-resumed") {
                resumed.insert(act.id.clone());
            }
        }
        if moved.is_empty() {
            return Ok(true);
        }
        if resumed.is_empty() {
            return Ok(false);
        }
        // `forms::BY_ID` orders by `seq`, matching Python's `_write_order`.
        let list = mentis_rules::id_list(moved.iter().chain(&resumed).map(String::as_str));
        let ordered = forms::read_acts(self.scope, forms::BY_ID, &list)?;
        let last_moved = ordered
            .iter()
            .enumerate()
            .filter(|(_, act)| moved.contains(&act.id))
            .map(|(i, _)| i)
            .max();
        let Some(last_moved) = last_moved else {
            return Ok(true);
        };
        Ok(ordered
            .iter()
            .enumerate()
            .any(|(i, act)| i > last_moved && resumed.contains(&act.id)))
    }

    /// `detached.operations(cv, id)` has any unreported arm, checking the fields Python indexes.
    fn detached_unreported(&mut self, id: &str) -> Result<bool, OpError> {
        let own = self.own_acts(id)?;
        let mut reports: HashMap<String, &Act> = HashMap::new();
        for act in own.iter().filter(|act| act.is("detached-reported")) {
            let detail = Object::exactly(act.detail()?.text())?;
            let op = detail
                .text("operation")?
                .ok_or_else(|| python_says("a detached report naming no operation"))?;
            reports.insert(op, act);
        }
        let mut unreported = false;
        for act in own.iter().filter(|act| act.is("detached-armed")) {
            let detail = Object::exactly(act.detail()?.text())?;
            if detail.get("what").is_none() || detail.get("result_location").is_none() {
                return Err(python_says("a detached arm missing its fields"));
            }
            if let Some(report) = reports.get(&act.id) {
                let rdetail = Object::exactly(report.detail()?.text())?;
                if rdetail.text("result")?.is_none() {
                    return Err(python_says("a detached report naming no result"));
                }
            } else {
                unreported = true;
            }
        }
        Ok(unreported)
    }

    /// `_pausing_below(expectation)`: unreported detached arms, unanswered decisions/inputs, or
    /// still-moving `returns_to` children.
    fn pausing_below(&mut self, id: &str) -> Result<bool, OpError> {
        if self.detached_unreported(id)? {
            return Ok(true);
        }
        let children: Vec<Act> = self.kids.of(self.scope, id)?.to_vec();
        for act in &children {
            if !act.is("expectation-recorded") {
                continue;
            }
            let detail = Object::exactly(act.detail()?.text())?;
            if detail.says("expects", "decision")? || detail.says("expects", "input")? {
                if !self.state(&act.id)?.response_present {
                    return Ok(true);
                }
            } else if detail.is_truthy("returns_to")? && self.child_state_of(&act.id)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `authority_of(id)["origin"]`: only when exactly one `authority-granted` by `actor` exists.
    fn authority_origin(&mut self, id: &str, actor: Option<&str>) -> Result<Option<String>, OpError> {
        let children: Vec<Act> = self.kids.of(self.scope, id)?.to_vec();
        let granted: Vec<&Act> = children
            .iter()
            .filter(|a| a.is("authority-granted") && a.actor.as_deref() == actor)
            .collect();
        let [only] = granted.as_slice() else {
            return Ok(None);
        };
        let detail = Object::exactly(only.detail()?.text())?;
        if let Some(ops) = detail.get("operations")
            && ops.truthy() == Some(true)
            && ops.items().is_none()
        {
            return Err(python_says("an authority whose operations aren't a list"));
        }
        Ok(detail
            .get("origin")
            .and_then(|v| v.string().ok().flatten()))
    }

    /// `continuations_of(parent)`: expectations raised under `parent` by its own requester whose
    /// recorded authority origin is `parent`.
    fn continuations_of(&mut self, parent: &str) -> Result<Vec<String>, OpError> {
        let Some(exp) = self.act_of(parent)? else {
            return Ok(Vec::new());
        };
        let children: Vec<Act> = self.kids.of(self.scope, parent)?.to_vec();
        let mut out = Vec::new();
        for act in children {
            if act.is("expectation-recorded")
                && act.actor == exp.actor
                && self
                    .authority_origin(&act.id, act.actor.as_deref())?
                    .as_deref()
                    == Some(parent)
            {
                out.push(act.id);
            }
        }
        Ok(out)
    }

    /// `_continuation_line(parent)`: every continuation at any depth, nearest first.
    fn continuation_line(&mut self, parent: &str) -> Result<Vec<String>, OpError> {
        if let Some(line) = self.lines.get(parent) {
            return Ok(line.clone());
        }
        let mut out = Vec::new();
        let mut seen = HashSet::from([parent.to_owned()]);
        let mut frontier = VecDeque::from([parent.to_owned()]);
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

    /// `_stop_facts(expectation)`: `(plainly still moving, whose stopping it depends on)`.
    fn stop_facts(&mut self, id: &str) -> Result<(bool, Vec<String>), OpError> {
        let own = self.child_state_of(id)?;
        let (_, gone) = self.closed_acts(id)?;
        if own == Some("running")
            || (own == Some("not-ended") && !gone)
            || self.continuation_pending(id)?
            || self.pausing_below(id)?
        {
            return Ok((true, Vec::new()));
        }
        let children: Vec<Act> = self.kids.of(self.scope, id)?.to_vec();
        let awaited = awaits_of(&children)?;
        let mut needs = Vec::new();
        for w in awaited {
            let (met, withdrawn) = self.closed_acts(&w)?;
            if met {
                continue;
            }
            if self.returns_to(&w)? && !withdrawn {
                if self.child_state_of(&w)?.is_some() {
                    return Ok((true, Vec::new()));
                }
            } else {
                needs.push(w);
            }
        }
        let active = self.active;
        for c in self.continuation_line(id)? {
            let is_live = live(self.state(&c)?, active);
            if is_live || self.continuation_pending(&c)? {
                return Ok((true, Vec::new()));
            }
            let (met, withdrawn) = self.closed_acts(&c)?;
            if met || withdrawn {
                let _ = self.child_state_of(&c)?;
            } else {
                needs.push(c);
            }
        }
        Ok((false, needs))
    }

    /// `_stop_walk(root)[root][0]`: whether `root` has stopped.
    fn stopped(&mut self, root: &str) -> Result<bool, OpError> {
        let mut answers: HashMap<String, bool> = HashMap::new();
        let mut facts: HashMap<String, (bool, Vec<String>)> = HashMap::new();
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
            let (blocked, needs) = facts[&e].clone();
            if blocked {
                answers.insert(e.clone(), false);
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
            let is_stopped = needs
                .iter()
                .all(|n| answers.get(n).copied().unwrap_or(false));
            answers.insert(e.clone(), is_stopped);
            visiting.remove(&e);
            stack.pop();
        }
        Ok(answers[root])
    }
}

/// `_delegated(cv, expectation)`: `None` when nothing it declared is outstanding.
pub(crate) fn delegated(
    scope: &mut dyn ReadScope,
    kids: &mut Kids,
    request: Option<&str>,
    active: &[ActiveExecution],
) -> Result<Py, OpError> {
    let Some(request) = request.filter(|request| !request.is_empty()) else {
        return Ok(Py::None);
    };
    let children: Vec<Act> = kids.of(scope, request)?.to_vec();

    // what it declared, in write order, and the forms its decisions name
    let mut asked: Vec<(Kind, &Act, Option<String>)> = Vec::new();
    for act in &children {
        if act.is("expectation-recorded") {
            // `a["detail"].get(...)`: a detail that isn't a dict raises
            let detail = Object::exactly(act.detail()?.text())?;
            if detail.says("expects", "input")? {
                asked.push((Kind::Input, act, None));
            } else if detail.says("expects", "decision")? {
                let form = if detail.is_truthy("form")? {
                    Some(
                        detail
                            .text("form")?
                            .ok_or_else(|| python_says("a form that isn't a reference"))?,
                    )
                } else {
                    None
                };
                asked.push((Kind::Decision, act, form));
            } else if detail.is_truthy("returns_to")? {
                asked.push((Kind::Required, act, None));
            }
        }
    }
    let awaited = awaits_of(&children)?;

    // A RUN'S PERMISSION QUESTION IS THE RUN'S, NOT THE WORK'S (`_permission_form`)
    let named: Vec<&str> = asked
        .iter()
        .filter_map(|(_, _, form)| form.as_deref())
        .collect();
    let mut permission: HashSet<String> = HashSet::new();
    if !named.is_empty() {
        let list = mentis_rules::id_list(named.iter().copied());
        for form in forms::read_acts(scope, forms::BY_ID, &list)? {
            if form.is("decision-form") && form.detail_object()?.is_truthy("permission")? {
                permission.insert(form.id.clone());
            }
        }
    }
    asked.retain(|(kind, _, form)| {
        *kind != Kind::Decision || !form.as_ref().is_some_and(|f| permission.contains(f))
    });
    if asked.is_empty() {
        // nothing but awaited work: never anything to say, whatever it is
        return Ok(Py::None);
    }

    let ids: Vec<String> = asked
        .iter()
        .map(|(_, act, _)| act.id.clone())
        .chain(awaited.iter().cloned())
        .collect();
    let (states, under) = expectation_states::states_and_under(scope, &ids)?;
    let mut outstanding: Vec<Py> = Vec::new();
    let mut required: Vec<(Option<String>, &'static str)> = Vec::new();
    let mut decisions: Vec<Option<String>> = Vec::new();
    let mut inputs: Vec<Option<String>> = Vec::new();
    {
        let by_id: HashMap<&str, &ExpectationState> =
            states.iter().map(|s| (s.expectation.as_str(), s)).collect();
        let mut tree: HashMap<&str, Vec<&Act>> = HashMap::new();
        for act in &under {
            if let Some(cause) = act.caused_by.as_deref() {
                tree.entry(cause).or_default().push(act);
            }
        }
        let state_of = |id: &str| {
            by_id
                .get(id)
                .copied()
                .ok_or_else(|| python_says("no such expectation"))
        };

        let mut late: Vec<Py> = Vec::new();
        for (kind, act, _) in &asked {
            let s = state_of(&act.id)?;
            match kind {
                Kind::Required => {
                    let own = forms::own_acts(&act.id, &tree);
                    if let Some(state) = child_state(s, &own, active)? {
                        required.push((s.expected_of.clone(), state));
                        outstanding.push(Py::str(act.id.as_str()));
                    }
                }
                Kind::Decision if !s.response_present => {
                    decisions.push(s.expected_of.clone());
                    late.push(Py::str(act.id.as_str()));
                }
                Kind::Input if !s.response_present => {
                    inputs.push(s.expected_of.clone());
                }
                _ => {}
            }
        }
        // `required`, then decisions, then inputs, then awaited work
        outstanding.extend(late);
        for (kind, act, _) in &asked {
            if *kind == Kind::Input && !state_of(&act.id)?.response_present {
                outstanding.push(Py::str(act.id.as_str()));
            }
        }
    }
    // awaited work adds to `outstanding` and to no words: read only when there are words to say
    if required.is_empty() && decisions.is_empty() && inputs.is_empty() {
        return Ok(Py::None);
    }
    if !awaited.is_empty() {
        let list = mentis_rules::id_list(awaited.iter().map(String::as_str));
        let awaited_acts = forms::read_acts(scope, forms::BY_ID, &list)?;
        let mut walk = StopWalk::new(scope, kids, active, states, under, awaited_acts);
        for w in &awaited {
            let (met, withdrawn) = walk.closed_acts(w)?;
            let ended = if met {
                true
            } else if walk.returns_to(w)? && !withdrawn {
                walk.child_state_of(w)?.is_none()
            } else {
                walk.stopped(w)?
            };
            if !ended {
                outstanding.push(Py::str(w.as_str()));
            }
        }
    }

    let who: Vec<Id> = required
        .iter()
        .map(|(who, _)| who)
        .chain(&decisions)
        .chain(&inputs)
        .filter_map(|who| who.clone().filter(|who| !who.is_empty()))
        .map(Id)
        .collect();
    let names = crate::lists::aliases_of(scope, &who)?;
    let name = |who: &Option<String>| match who.as_deref().filter(|who| !who.is_empty()) {
        Some(who) => names.get(who).cloned().unwrap_or_else(|| who.to_owned()),
        None => "nobody".to_owned(),
    };
    let mut words: Vec<String> = required
        .iter()
        .map(|(who, state)| format!("{} ({})", name(who), said(state)))
        .collect();
    words.extend(
        decisions
            .iter()
            .map(|who| format!("a decision owed by {}", name(who))),
    );
    words.extend(
        inputs
            .iter()
            .map(|who| format!("input owed by {}, not yet marked ready", name(who))),
    );
    Ok(dict([
        ("outstanding", Py::List(outstanding)),
        (
            "words",
            Py::Str(format!(
                "waiting on Mentis-delegated work: {}",
                words.join(", ")
            )),
        ),
        ("source", Py::str("recorded")),
    ]))
}
