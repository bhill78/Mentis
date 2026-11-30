//! Record-derived quota holds for automatic native selection.
//!
//! Python's oracle reads rate-limited `delivery-failed` ends for seven days, resolves each end's
//! exact start, and clears a hold only when a later successfully reported run began after it.
//! Nothing is scheduled or written here; expiry is evaluated on every admission read.

use std::collections::BTreeMap;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{Txn, WriteError};
use mentis_record::{Flow, Param, Value};
use mentis_ops::working::LocalTime;

use crate::zone::HostZone;

pub const LOOKBACK: f64 = 7.0 * 24.0 * 60.0 * 60.0;
pub const COOLDOWN: f64 = 60.0 * 60.0;
pub const READ: &str = "SELECT a.id, a.act, a.at, a.runtime, a.detail, s.at, s.detail \
     FROM operational a LEFT JOIN operational s ON s.id = a.caused_by \
     WHERE a.act IN ('delivery-failed', 'result-returned') AND a.at >= ?1 \
     ORDER BY a.seq DESC";

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Hold {
    pub runtime: String,
    pub model: Option<String>,
    pub until: f64,
    pub since: f64,
    pub basis: String,
    pub why: String,
}

#[derive(Debug)]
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
    tx.query(READ, &[Param::Real(now - LOOKBACK)], &mut |row| {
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
            // Python ignores ends without a usable runtime/detail for quota purposes.
            _ => {}
        }
        Ok(Flow::Continue)
    })?;
    let mut since_any: BTreeMap<String, f64> = BTreeMap::new();
    let mut since_model: BTreeMap<(String, String), f64> = BTreeMap::new();
    for row in &rows {
        if row.act != "result-returned"
            || row.detail.get("terminal").and_then(Py::as_str) != Some("reported_done")
        {
            continue;
        }
        let Some(started) = row.start_at else {
            continue;
        };
        since_any
            .entry(row.runtime.clone())
            .and_modify(|held| *held = held.max(started))
            .or_insert(started);
        if let Some(model) = started_model(row.start_detail.as_ref()) {
            since_model
                .entry((row.runtime.clone(), model))
                .and_modify(|held| *held = held.max(started))
                .or_insert(started);
        }
    }

    let mut scopes: BTreeMap<(String, Option<String>), Hold> = BTreeMap::new();
    for row in rows {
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
            != Some("rate_limited")
        {
            continue;
        }
        let model = started_model(row.start_detail.as_ref()).or_else(|| {
            evidence
                .and_then(|value| value.get("model"))
                .and_then(Py::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        });
        let cleared = model.as_ref().map_or_else(
            || since_any.get(&row.runtime).copied(),
            |model| {
                since_model
                    .get(&(row.runtime.clone(), model.clone()))
                    .copied()
            },
        );
        if cleared.is_some_and(|started| started > row.at) {
            continue;
        }
        let reset = evidence
            .and_then(|value| value.get("resets_at"))
            .and_then(number);
        let until = reset.unwrap_or(row.at + COOLDOWN);
        if until <= now {
            continue;
        }
        let hold = Hold {
            runtime: row.runtime.clone(),
            model: model.clone(),
            until,
            since: row.at,
            basis: row.id,
            // Python's words (`web.quota`): the evidence readers classify a refusal by them.
            why: format!(
                "{} hit its quota at {}; held from automatic selection until {} {}",
                row.runtime,
                clock(row.at, None),
                clock(until, Some(row.at)),
                if reset.is_some() {
                    "(reported reset)"
                } else {
                    "(60-minute cooldown, no reset reported)"
                }
            ),
        };
        let key = (row.runtime, model);
        if scopes.get(&key).is_none_or(|kept| hold.until > kept.until) {
            scopes.insert(key, hold);
        }
    }
    Ok(scopes.into_values().collect())
}

fn started_model(detail: Option<&Py>) -> Option<String> {
    let detail = detail.filter(|value| matches!(value, Py::Dict(_)))?;
    ["effective_model", "selected_model"]
        .into_iter()
        .find_map(|key| {
            detail
                .get(key)
                .and_then(Py::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        })
}

/// `quota._clock`: HH:MM local time, with the date when it falls on another day than `day_of`.
fn clock(at: f64, day_of: Option<f64>) -> String {
    let local = |at: f64| HostZone.civil(at.floor() as i64);
    let when = local(at);
    let time = format!("{:02}:{:02}", when.hour, when.minute);
    let another_day = day_of.map(local).is_some_and(|other| {
        (other.year, other.month, other.day) != (when.year, when.month, when.day)
    });
    if another_day {
        format!(
            "{:04}-{:02}-{:02} {time}",
            when.year, when.month, when.day
        )
    } else {
        time
    }
}

fn real(value: Value<'_>) -> Option<f64> {
    match value {
        Value::Real(value) => Some(value),
        Value::Integer(value) => Some(value as f64),
        _ => None,
    }
}

fn number(value: &Py) -> Option<f64> {
    match value {
        Py::Int(value) => value.parse().ok(),
        Py::Float(value) if value.is_finite() => Some(*value),
        _ => None,
    }
}
