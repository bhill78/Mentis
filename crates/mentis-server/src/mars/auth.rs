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
        let (Some(started), Some(node)) = (row.start_at, started_node(&row.start_detail)) else {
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
        let node = started_node(&row.start_detail).unwrap_or_else(|| super::LOCAL.into());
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

#[cfg(test)]
mod tests {
    use super::*;
    use mentis_record::write::{ActRecord, Writer, WriterConfig};
    use tempfile::tempdir;

    fn disposable_brain(dir: &std::path::Path) {
        let db = dir.join("corpus.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE corpus (corpus_id TEXT PRIMARY KEY);
             INSERT INTO corpus VALUES ('test-corpus');
             CREATE TABLE operational (
                 id TEXT PRIMARY KEY,
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 at REAL NOT NULL,
                 actor TEXT NOT NULL,
                 act TEXT NOT NULL,
                 conversation TEXT,
                 turn TEXT,
                 execution TEXT,
                 runtime TEXT,
                 caused_by TEXT,
                 because TEXT,
                 about TEXT,
                 detail TEXT
             );",
        )
        .unwrap();
    }

    #[test]
    fn auth_hold_is_scoped_to_node_and_runtime() {
        let dir = tempdir().unwrap();
        disposable_brain(dir.path());
        let (writer, task) = Writer::open(dir.path(), WriterConfig::default()).unwrap();
        let now = 1000.0;

        // Insert start on node-a
        writer
            .run(|tx| {
                tx.append_act(&ActRecord {
                    id: "start-1".into(),
                    at: 900.0,
                    actor: "user".into(),
                    act: "execution-started".into(),
                    runtime: Some("claude".into()),
                    detail: Some(pyjson::dict([("node", Py::str("node-a"))])),
                    ..ActRecord::default()
                })
            })
            .unwrap();

        // Insert delivery-failed with auth_required
        writer
            .run(|tx| {
                tx.append_act(&ActRecord {
                    id: "fail-1".into(),
                    at: 910.0,
                    actor: "user".into(),
                    act: "delivery-failed".into(),
                    runtime: Some("claude".into()),
                    caused_by: Some("start-1".into()),
                    detail: Some(pyjson::dict([
                        ("run", Py::str("start-1")),
                        (
                            "runtime_evidence",
                            pyjson::dict([
                                ("error_kind", Py::str("auth_required")),
                                ("error", Py::str("Authentication required")),
                            ]),
                        ),
                    ])),
                    ..ActRecord::default()
                })
            })
            .unwrap();

        let mut holds = Vec::new();
        writer
            .run(|tx| {
                holds = read(tx, now).unwrap();
                Ok(())
            })
            .unwrap();

        assert_eq!(holds.len(), 1);
        assert_eq!(holds[0].node, "node-a");
        assert_eq!(holds[0].runtime, "claude");
        assert_eq!(holds[0].until, 910.0 + super::super::quota::COOLDOWN);

        drop(writer);
        task.join();
    }

    #[test]
    fn auth_hold_cleared_by_later_reported_done_on_same_node_and_runtime() {
        let dir = tempdir().unwrap();
        disposable_brain(dir.path());
        let (writer, task) = Writer::open(dir.path(), WriterConfig::default()).unwrap();

        // start-1 & fail-1 on node-a
        writer
            .run(|tx| {
                tx.append_act(&ActRecord {
                    id: "start-1".into(),
                    at: 900.0,
                    actor: "user".into(),
                    act: "execution-started".into(),
                    runtime: Some("claude".into()),
                    detail: Some(pyjson::dict([("node", Py::str("node-a"))])),
                    ..ActRecord::default()
                })
            })
            .unwrap();
        writer
            .run(|tx| {
                tx.append_act(&ActRecord {
                    id: "fail-1".into(),
                    at: 910.0,
                    actor: "user".into(),
                    act: "delivery-failed".into(),
                    runtime: Some("claude".into()),
                    caused_by: Some("start-1".into()),
                    detail: Some(pyjson::dict([
                        ("run", Py::str("start-1")),
                        (
                            "runtime_evidence",
                            pyjson::dict([
                                ("error_kind", Py::str("auth_required")),
                                ("error", Py::str("Authentication required")),
                            ]),
                        ),
                    ])),
                    ..ActRecord::default()
                })
            })
            .unwrap();

        // Later start-2 & success on node-a (reported_done)
        writer
            .run(|tx| {
                tx.append_act(&ActRecord {
                    id: "start-2".into(),
                    at: 920.0,
                    actor: "user".into(),
                    act: "execution-started".into(),
                    runtime: Some("claude".into()),
                    detail: Some(pyjson::dict([("node", Py::str("node-a"))])),
                    ..ActRecord::default()
                })
            })
            .unwrap();
        writer
            .run(|tx| {
                tx.append_act(&ActRecord {
                    id: "ret-2".into(),
                    at: 930.0,
                    actor: "user".into(),
                    act: "result-returned".into(),
                    runtime: Some("claude".into()),
                    caused_by: Some("start-2".into()),
                    detail: Some(pyjson::dict([("terminal", Py::str("reported_done"))])),
                    ..ActRecord::default()
                })
            })
            .unwrap();

        let mut holds = Vec::new();
        writer
            .run(|tx| {
                holds = read(tx, 950.0).unwrap();
                Ok(())
            })
            .unwrap();

        assert!(holds.is_empty(), "success cleared the hold on node-a/claude");

        drop(writer);
        task.join();
    }
}
