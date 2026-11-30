bash: line 1: rustfmt: command not found
//! `continues_work` on an ask: `bool(cv.continuation_candidates(post, requester=, carrier=))`
//! (`conversation/__init__.py`), the question the reply path asks before it hands work back.
//!
//! Only whether there is a candidate is asked here, so the first one that passes answers it; the
//! order and the `seen` set are Python's, because a request looked at directly (where it needs
//! organising authority) is not looked at again as the work an ask was raised under (where it
//! doesn't). Everything read is on the post, the Turn it answers and the requests named there.

use std::collections::HashSet;

use mentis_record::{Flow, Param, ReadScope};

use crate::acts::Act;
use crate::asked::is_finding;
use crate::pyjson::Py;
use crate::stored::python_says;
use crate::views::{expectation_states, once, py_body};
use crate::window::reads;
use crate::{OpError, act_columns};

const ON_TURN: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE turn = ?1 AND act = 'expectation-recorded' ORDER BY seq"
);

const BY_ID: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE id = ?1 ORDER BY seq LIMIT 1"
);

/// `operational(caused_by=)`'s authority records: what the request may organise.
const GRANTED: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE caused_by = ?1 AND act = 'authority-granted' ORDER BY seq"
);

/// The statements, for the door-wide plan guard.
pub const STATEMENTS: [&str; 3] = [ON_TURN, BY_ID, GRANTED];

fn rows(
    scope: &mut dyn ReadScope,
    statement: &'static str,
    key: &str,
) -> Result<Vec<Act>, OpError> {
    let mut out = Vec::new();
    scope.query(statement, &[Param::Text(key)], &mut |row| {
        out.push(Act::read(row, 0)?);
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

fn detail(act: &Act) -> Result<Py, OpError> {
    py_body(act.detail()?.text())
}

/// Whether `authority_of(expectation)["operations"]` is non-empty: exactly one record by the
/// requester, naming something.
fn organises(scope: &mut dyn ReadScope, exp: &Act) -> Result<bool, OpError> {
    let granted: Vec<Act> = rows(scope, GRANTED, &exp.id)?
        .into_iter()
        .filter(|act| act.actor == exp.actor)
        .collect();
    let [only] = granted.as_slice() else {
        return Ok(false);
    };
    match detail(only)?.get("operations") {
        None => Ok(false),
        Some(value) if !value.truthy() => Ok(false),
        Some(Py::List(_)) => Ok(true),
        Some(_) => Err(python_says("an authority whose operations aren't a list")),
    }
}

/// Whether a reply on `post` by `requester` would continue work `carrier` still carries.
pub(crate) fn continues_work(
    scope: &mut dyn ReadScope,
    post: &str,
    requester: &str,
    carrier: Option<&str>,
) -> Result<bool, OpError> {
    let mut turns = vec![post.to_owned()];
    for link in reads::links_from(scope, reads::REPLIES_TO, &[post])? {
        turns.push(link.to);
    }
    let mut seen = HashSet::new();
    for turn in once(turns) {
        for asked in rows(scope, ON_TURN, &turn)? {
            if passes(scope, &mut seen, &asked.id, requester, carrier, false)? {
                return Ok(true);
            }
            let Some(cause) = asked.caused_by.clone().filter(|cause| !cause.is_empty()) else {
                continue;
            };
            if steps_up(scope, &asked)?
                && passes(scope, &mut seen, &cause, requester, carrier, true)?
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// `consider`: an open request `requester` made that `carrier` carries now.
fn passes(
    scope: &mut dyn ReadScope,
    seen: &mut HashSet<String>,
    expectation: &str,
    requester: &str,
    carrier: Option<&str>,
    under: bool,
) -> Result<bool, OpError> {
    if !seen.insert(expectation.to_owned()) {
        return Ok(false);
    }
    let Some(exp) = rows(scope, BY_ID, expectation)?.into_iter().next() else {
        return Ok(false);
    };
    if !exp.is("expectation-recorded") || exp.actor.as_deref() != Some(requester) {
        return Ok(false);
    }
    let Some(state) = expectation_states(scope, vec![expectation.to_owned()])?
        .into_iter()
        .next()
    else {
        return Err(python_says("a request with no state"));
    };
    if !state.satisfied_by.is_empty() || state.expected_of.as_deref() != carrier {
        return Ok(false);
    }
    Ok(under || organises(scope, &exp)?)
}

/// `steps_up`: whether an expectation was raised under the work as part of it.
fn steps_up(scope: &mut dyn ReadScope, act: &Act) -> Result<bool, OpError> {
    let detail = detail(act)?;
    if matches!(
        detail.get("expects").and_then(Py::as_str),
        Some("decision" | "input")
    ) {
        return Ok(true);
    }
    if !detail.get("returns_to").is_some_and(Py::truthy) || is_finding(scope, act)? {
        return Ok(false);
    }
    Ok(expectation_states(scope, vec![act.id.clone()])?
        .first()
        .is_none_or(|state| state.satisfied_by.is_empty()))
}
