//! Record-derived authentication holds for automatic native selection.
//!
//! Parity of shape with [`super::quota`], different scope: a quota window is account-wide, so a
//! quota hold is keyed by runtime, but a credential lives on one machine. A `delivery-failed`
//! whose `runtime_evidence.error_kind` is `auth_required` therefore holds its (node, runtime) --
//! read from the exact start's `detail.node`, absent meaning `local` -- and says nothing about
//! the same runtime on another node.
//!
//! A hold ends when it expires (the owner's 60-minute cooldown for a failure that reports no
//! reset, as [`super::quota::COOLDOWN`]) or when a later run on the same (node, runtime) reported
//! its work done: the owner signed in and a run proved it. Nothing is scheduled or written here;
//! expiry is evaluated on every read.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{Txn, WriteError};
use mentis_record::{Flow, Param, Value};

/// A (node, runtime) automatic selection must not choose until.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Hold {
    pub node: String,
    pub runtime: String,
    pub until: f64,
    pub since: f64,
    pub basis: String,
    pub why: String,
}

struct Row {
    id: String,
    act: String,
    at: f64,
    runtime: String,
    detail: Py,
    start_at: Option<f64>,
    start_detail: Option<Py>,
}

pub(crate) fn read(tx: &mut Txn<'_>, now: f64) -> Result<Vec<Hold>, WriteError> {
    let mut rows = Vec::new();
    tx.query(
        super::quota::READ,
        &[Param::Real(now - super::quota::LOOKBACK)],
        &mut |row| {
            let id = row.value(0)?.text().map(str::to_owned);
            let act = row.value(1)?.text().map(str::to_owned);
            let at = real(row.value(2)?);
            let runtime = row.value(3)?.text().map(str::to_owned);
            let detail = row.value(4)?.text().and_then(pyjson::loads);
            let start_at = real(row.value(5)?);
            let start_detail = match row.value(6)? {
                Value::Null => None,
                value => value.text().and_then(pyjson::loads),
            };
            match (id, act, at, runtime, detail) {
                (Some(id), Some(act), Some(at), Some(runtime), Some(detail @ Py::Dict(_)))
                    if !runtime.is_empty() =>
                {
                    rows.push(Row {
                        id,
                        act,
                        at,
                        runtime,
                        detail,
                        start_at,
                        start_detail,
                    });
                }
                _ => {}
            }
            Ok(Flow::Continue)
        },
    )?;
    // The newest position at which each (node, runtime) proved itself: a run that reported its
    // work done clears the failures before it on exactly its node and runtime.
    let mut since: std::collections::BTreeMap<(String, String), f64> = Default::default();
    for row in &rows {
        if row.act != "result-returned"
            || row.detail.get("terminal").and_then(Py::as_str) != Some("reported_done")
        {
            continue;
        }
        let (Some(started), Some(node)) = (row.start_at, started_node(row.start_detail.as_ref())) else {
            continue;
        };
        since
            .entry((node, row.runtime.clone()))
            .and_modify(|held| *held = held.max(started))
            .or_insert(started);
    }
    let mut holds: std::collections::BTreeMap<(String, String), Hold> = Default::default();
    for row in &rows {
        if row.act != "delivery-failed" {
            continue;
        }
        let evidence = row
            .detail
            .get("runtime_evidence")
            .filter(|value| matches!(value, Py::Dict(_)));
        if evidence
            .and_then(|value| value.get("error_kind"))
            .and_then(Py::as_str)
            != Some("auth_required")
        {
            continue;
        }
        let node = started_node(row.start_detail.as_ref()).unwrap_or_else(|| super::LOCAL.into());
        if since
            .get(&(node.clone(), row.runtime.clone()))
            .is_some_and(|started| *started > row.at)
        {
            continue;
        }
        let until = row.at + super::quota::COOLDOWN;
        if until <= now {
            continue;
        }
        let hold = Hold {
            node: node.clone(),
            runtime: row.runtime.clone(),
            until,
            since: row.at,
            basis: row
                .detail
                .get("run")
                .and_then(Py::as_str)
                .unwrap_or_default()
                .to_owned(),
            why: format!(
                "{} on execution node {node} could not authenticate (a recorded delivery failure); \
                 held from automatic selection until {until}",
                row.runtime
            ),
        };
        let key = (node, row.runtime.clone());
        if holds.get(&key).is_none_or(|kept| hold.until > kept.until) {
            holds.insert(key, hold);
        }
    }
    Ok(holds.into_values().collect())
}

/// The node the failure's or success's own start ran on; absent is `local` (DEPLOYMENT-TOPOLOGIES).
fn started_node(detail: Option<&Py>) -> Option<String> {
    match detail?.get("node") {
        None | Some(Py::None) => Some(super::LOCAL.into()),
        Some(Py::Str(node)) if !node.is_empty() => Some(node.clone()),
        Some(_) => None,
    }
}

fn real(value: Value<'_>) -> Option<f64> {
    match value {
        Value::Real(value) => Some(value),
        Value::Integer(value) => Some(value as f64),
        _ => None,
    }
}


