//! A Workflow change never widens what work may do (owner ruling 2026-10-29), held where work is
//! executed: `mentis/conversation/workflow_change.py`'s `authority_snapshot`, `authority_widened`,
//! `authority_line` and `pending_carrier_change`, read from the record.
//!
//! What work may do is its granted operations and its Task Gravity (`follow_up`). Run consent was
//! retired on 2026-12-10 (docs/execution.md): a snapshot no longer carries it, and a historical
//! snapshot's `consent`, or an owner's historical `consent-set`, is not read.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{WriteError, Writer};

use crate::artifacts::{Act, R, Rec, Stop, py_repr};
use crate::turns::{FollowUp, line_up, owner};

const CHANGE: &str = "workflow_change";
const ASSIGNED: &str = "expectation-assigned";

/// Everything one request's Workflow changes decide, as one answer: `widened`, `line`,
/// `pending` (the act) and the `snapshot` compared.
pub fn standing(writer: &Writer, expectation: &str) -> Result<Py, String> {
    let expectation = expectation.to_owned();
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, std::path::Path::new(""));
            let read = |stop: Stop| match stop {
                Stop::Write(error) => error,
                Stop::Forward(why) => WriteError::Refused { detail: why.into() },
            };
            let widened = authority_widened(&mut rec, &expectation).map_err(read)?;
            let line = authority_line(&mut rec, &expectation).map_err(read)?;
            let pending = pending_carrier_change(&mut rec, &expectation).map_err(read)?;
            let snapshot = authority_snapshot(&mut rec, &expectation).map_err(read)?;
            Ok(pyjson::dict([
                ("widened", Py::opt_str(widened.as_deref())),
                ("line", Py::opt_str(line.as_deref())),
                ("pending", Py::opt_str(pending.as_deref())),
                ("snapshot", snapshot),
            ]))
        })
        .map_err(|error| format!("the request's Workflow changes could not be read: {error}"))
}

/// The Workflow changes recorded on one request, oldest first.
fn changes(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<Act>> {
    let mut found = Vec::new();
    for act in rec.children(expectation)? {
        if act.is(ASSIGNED) && act.detail_get(CHANGE)?.is_some() {
            found.push(act);
        }
    }
    found.sort_by(|left, right| left.at.total_cmp(&right.at));
    Ok(found)
}

fn said<'a>(value: &'a Py, key: &str) -> &'a str {
    value.get(key).and_then(Py::as_str).unwrap_or("")
}

fn change_of(act: &Act) -> R<Py> {
    Ok(act.detail_get(CHANGE)?.cloned().unwrap_or(Py::None))
}

/// `_owner_authorised_since`: whether the owner, after `at`, said what this work may do: granted
/// it authority, or changed its Workflow themselves, here or above.
fn owner_authorised_since(rec: &mut Rec<'_, '_>, expectation: &str, at: f64) -> R<bool> {
    let Some(owner) = owner(rec)? else {
        return Ok(false);
    };
    for level in line_up(rec, expectation)? {
        for act in rec.children(&level.id)? {
            if act.actor.as_deref() != Some(owner.as_str()) || act.at <= at {
                continue;
            }
            let own_change = said(&change_of(&act)?, "role") == "owner";
            if act.is("authority-granted") || own_change {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The carrier's Workflow change the owner has not authorised past, on this request or one above
/// it. While one is pending, the work's authority may not widen past what it had before.
pub(crate) fn pending_carrier_change(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
) -> R<Option<String>> {
    for level in line_up(rec, expectation)? {
        let mut carrier = None;
        for act in changes(rec, &level.id)? {
            if said(&change_of(&act)?, "role") == "carrier" {
                carrier = Some(act);
            }
        }
        if let Some(last) = carrier
            && !owner_authorised_since(rec, &level.id, last.at)?
        {
            return Ok(Some(last.id));
        }
    }
    Ok(None)
}

/// What the work may do now, from the owner's records only: its operations and Task Gravity.
pub(crate) fn authority_snapshot(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Py> {
    let (operations, _) = crate::turns::authority_of(rec, expectation)?;
    let follow_up = match crate::turns::follow_up_for(rec, expectation)? {
        FollowUp::Ask => Py::str("ask"),
        FollowUp::Unrestricted => Py::str("unrestricted"),
        FollowUp::Depth(depth) => pyjson::dict([("depth", Py::Int(depth.to_string()))]),
    };
    Ok(pyjson::dict([
        (
            "operations",
            Py::List(operations.into_iter().map(Py::str).collect()),
        ),
        ("follow_up", follow_up),
    ]))
}

fn follow_reach(value: Option<&Py>) -> f64 {
    match value {
        Some(Py::Str(word)) if word == "unrestricted" => f64::INFINITY,
        Some(held @ Py::Dict(_)) => match held.get("depth") {
            Some(Py::Int(digits)) => digits.parse().unwrap_or(0.0),
            Some(Py::Float(depth)) => *depth,
            _ => 0.0,
        },
        _ => 0.0,
    }
}

fn texts(value: &Py, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Py::as_list)
        .unwrap_or_default()
        .iter()
        .filter_map(Py::as_str)
        .map(str::to_owned)
        .collect()
}

fn listed(items: Vec<String>) -> R<String> {
    py_repr(&Py::List(items.into_iter().map(Py::Str).collect()))
}

fn added(before: &Py, now: &Py, key: &str) -> Vec<String> {
    let held = texts(before, key);
    let mut new: Vec<String> = texts(now, key)
        .into_iter()
        .filter(|item| !held.contains(item))
        .collect();
    new.sort();
    new.dedup();
    new
}

/// `_wider`: every way `now` lets the work do more than `before`, in words: added operations and
/// a wider Task Gravity. A historical snapshot's `consent` is not compared.
fn wider(before: &Py, now: &Py) -> R<Vec<String>> {
    let mut out = Vec::new();
    let operations = added(before, now, "operations");
    if !operations.is_empty() {
        out.push(format!("organising operations {}", listed(operations)?));
    }
    if follow_reach(now.get("follow_up")) > follow_reach(before.get("follow_up")) {
        out.push(format!(
            "follow-up {} -> {}",
            py_repr(before.get("follow_up").unwrap_or(&Py::None))?,
            py_repr(now.get("follow_up").unwrap_or(&Py::None))?
        ));
    }
    Ok(out)
}

/// Why a run of this request must not start: its Workflow was changed, and it would now be
/// allowed more than the work could do then, with nothing the owner recorded since saying so.
pub(crate) fn authority_widened(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<String>> {
    // The baseline is the first change since the owner last said what the work may do.
    let mut baseline = None;
    for act in changes(rec, expectation)? {
        let before = change_of(&act)?.get("authority").cloned();
        let Some(before) = before.filter(Py::truthy) else {
            continue;
        };
        if !owner_authorised_since(rec, expectation, act.at)? {
            baseline = Some((act.id, before));
            break;
        }
    }
    let Some((change, before)) = baseline else {
        return Ok(None);
    };
    let wider = wider(&before, &authority_snapshot(rec, expectation)?)?;
    if wider.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "this request's Workflow was changed ({change}), and the run would now be allowed more than the work could do then: {}. A Workflow change never widens what work may do; only the owner can, and nothing the owner recorded since the change says so",
        wider.join("; ")
    )))
}

/// What a run of a request whose Workflow changed is told about it. `None` when it never changed.
pub(crate) fn authority_line(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<String>> {
    let Some(last) = changes(rec, expectation)?.pop() else {
        return Ok(None);
    };
    let change = change_of(&last)?;
    let mut names = |key: &str| -> R<String> {
        let mut out = Vec::new();
        for reference in texts(&change, key) {
            let name = rec.entry(&reference)?.and_then(|entry| {
                entry
                    .body
                    .get("name")
                    .and_then(Py::as_str)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
            });
            out.push(name.unwrap_or(reference));
        }
        Ok(if out.is_empty() {
            "none".into()
        } else {
            out.join(", ")
        })
    };
    let (from, to) = (names("from")?, names("to")?);
    let actor = last.actor.clone().unwrap_or_default();
    let by = crate::contribute::alias(rec, &actor)?;
    let role = match change.get("role") {
        Some(Py::Str(role)) => role.clone(),
        _ => "None".into(),
    };
    let because = last
        .because
        .clone()
        .filter(|because| !because.is_empty())
        .unwrap_or_else(|| "no reason recorded".into());
    Ok(Some(format!(
        "This request's Workflow was changed from {from} to {to} by {by} ({role}): {because}. The change authorises nothing. What this work may do is what it could before, and Mentis will not run it with more. Work the owner has not asked for is still theirs to approve (request_decision)."
    )))
}
