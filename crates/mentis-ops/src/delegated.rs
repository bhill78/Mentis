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
//! wait only when it has stopped (`_stop_walk`): that walk is Python's, and forwards.

use std::collections::{HashMap, HashSet};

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
    let mut awaited: Vec<String> = Vec::new();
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
        } else if act.is("work-awaited") {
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
    }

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

    let mut outstanding: Vec<Py> = Vec::new();
    let mut required: Vec<(Option<String>, &'static str)> = Vec::new();
    let mut decisions: Vec<Option<String>> = Vec::new();
    let mut inputs: Vec<Option<String>> = Vec::new();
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
    // awaited work adds to `outstanding` and to no words: read only when there are words to say
    if required.is_empty() && decisions.is_empty() && inputs.is_empty() {
        return Ok(Py::None);
    }
    let mut returns_to: HashMap<String, bool> = HashMap::new();
    if !awaited.is_empty() {
        let list = mentis_rules::id_list(awaited.iter().map(String::as_str));
        for act in forms::read_acts(scope, forms::BY_ID, &list)? {
            // `self._act(awaited)["detail"] or {}`
            let to = Object::or_empty(act.detail()?.text())?.is_truthy("returns_to")?;
            returns_to.insert(act.id.clone(), to);
        }
    }
    for w in &awaited {
        let s = state_of(w)?;
        let own = forms::own_acts(w, &tree);
        let mut met = false;
        let mut withdrawn = false;
        for act in own.iter().filter(|act| act.is("expectation-met")) {
            if act.detail_object()?.is_truthy("withdrawn")? {
                withdrawn = true;
            } else {
                met = true;
            }
        }
        let wait = child_state(s, &own, active)?;
        let ended = if met {
            true
        } else if returns_to.get(w.as_str()).copied().unwrap_or(false) && !withdrawn {
            wait.is_none()
        } else {
            return Err(python_says(
                "awaited work whose wait ends when it stops (`_stop_walk`)",
            ));
        };
        if !ended {
            outstanding.push(Py::str(w.as_str()));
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
