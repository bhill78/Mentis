//! `GET /api/runs/<run>/execution`: how one run executed, and the permission questions answered
//! for it (docs/execution.md).
//!
//! The body is `{"run": <id>, "execution": <the Execution Mode report>, "history": [...]}`:
//!
//! - `execution`: the run's Execution Mode as its start recorded it (`execution_mode` on
//!   `execution-started`) and as MARS reported applying it (`mars/consent.execution_mode` on the
//!   opened session, held while the run is held here, else recorded on its end as
//!   `runtime_evidence.consent_applied`): `mode`, `source`, `mechanism`, `isolation`,
//!   `permission_enforcement`, `acknowledged` and `applied_by_mars` (Python's
//!   `execution.mode.report`).
//! - `history`: every permission question answered for the run (its `operation-answered` acts, each
//!   `{id, at, ...detail}`: `form`, `answer`, `by`, `operation`...), in record order. Since
//!   2026-12-10 Mentis opens no such question, so the list only shows what earlier releases asked.
//!
//! It replaces `GET /api/runs/<run>/consent`; run consent and its `POST` were retired on 2026-12-10.
//! A read: nothing is written.

use std::path::Path;

use mentis_ops::overlay::RunObservation;
use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{WriteError, Writer};
use serde_json::Value;

use crate::artifacts::{Rec, Stop};

/// A refusal: the status and `{"error": ...}` words.
pub type Refused = (u16, String);

/// The body of a refusal, as Python's `_BadRequest` words it.
pub fn refusal_body(status: u16, words: &str) -> String {
    let mut body = serde_json::Map::new();
    body.insert("error".into(), Value::String(words.to_owned()));
    if status == 400 {
        body.insert("kind".into(), Value::String("_BadRequest".into()));
    }
    Value::Object(body).to_string()
}

fn rd(stop: Stop) -> WriteError {
    match stop {
        Stop::Write(error) => error,
        Stop::Forward(why) => WriteError::Refused {
            detail: format!("the record could not be read natively: {why}"),
        },
    }
}

fn read_error(error: impl std::fmt::Display) -> Refused {
    (500, format!("the record could not be read: {error}"))
}

/// What MARS reported applying for a run this process holds (`mars/consent` on its opened
/// session, a MARS protocol name), if it holds the run and MARS reported it.
pub fn held_report(row: Option<&RunObservation>) -> Py {
    row.and_then(|row| row.consent_applied.as_ref())
        .and_then(|stored| pyjson::loads(stored.text()))
        .unwrap_or(Py::None)
}

struct Read {
    history: Vec<Py>,
    start_detail: Py,
    /// What the run's end recorded MARS applied (`runtime_evidence.consent_applied`).
    ended_report: Py,
    ack_at: Option<f64>,
}

fn read(writer: &Writer, root: &Path, run: &str) -> Result<Option<Read>, Refused> {
    let (run_id, root_path) = (run.to_owned(), root.to_owned());
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root_path);
            let Some(start) = rec
                .act(Some(&run_id))
                .map_err(rd)?
                .filter(|act| act.is("execution-started"))
            else {
                return Ok(None);
            };
            let acts = rec.children(&run_id).map_err(rd)?;
            let mut history = Vec::new();
            for act in acts.iter().filter(|act| act.is("operation-answered")) {
                let mut row = dict([("id", Py::str(act.id.as_str())), ("at", Py::Float(act.at))]);
                if let Py::Dict(fields) = &act.detail {
                    for (key, value) in fields {
                        row.set(key, value.clone());
                    }
                }
                history.push(row);
            }
            let ended_report = acts
                .iter()
                .find(|act| {
                    mentis_ops::working_views::RUN_ENDS
                        .iter()
                        .any(|end| act.is(end))
                })
                .and_then(|end| end.detail.get("runtime_evidence"))
                .and_then(|evidence| evidence.get("consent_applied"))
                .cloned()
                .unwrap_or(Py::None);
            let start_detail = start.detail.clone();
            let ack = start_detail
                .get("execution_mode")
                .and_then(|mode| mode.get("ack_act"))
                .and_then(Py::as_str)
                .map(str::to_owned);
            let ack_at = match ack {
                Some(ack) => rec.act(Some(&ack)).map_err(rd)?.map(|act| act.at),
                None => None,
            };
            Ok(Some(Read {
                history,
                start_detail,
                ended_report,
                ack_at,
            }))
        })
        .map_err(read_error)
}

/// `GET`: the run's Execution Mode report and its answered permission questions. `held` is what
/// MARS reported applying while this process holds the run ([`held_report`]).
pub fn get(writer: &Writer, root: &Path, run: &str, held: &Py) -> Result<String, Refused> {
    let Some(got) = read(writer, root, run)? else {
        return Err((
            400,
            format!(
                "{} is not a recorded run",
                pyjson::repr(run).unwrap_or_else(|| format!("'{run}'"))
            ),
        ));
    };
    let applied = if held.truthy() {
        held.clone()
    } else {
        got.ended_report.clone()
    };
    let body = dict([
        ("run", Py::str(run)),
        ("execution", mode_report(&got, &applied)),
        ("history", Py::List(got.history)),
    ]);
    Ok(body.dumps())
}

/// `execution.mode.report(cv, run, applied)`.
fn mode_report(got: &Read, applied: &Py) -> Py {
    let recorded = got
        .start_detail
        .get("execution_mode")
        .filter(|mode| mode.is_dict())
        .cloned()
        .unwrap_or_else(|| dict::<0>([]));
    let mars = applied
        .get("execution_mode")
        .filter(|mode| mode.is_dict())
        .cloned()
        .unwrap_or_else(|| dict::<0>([]));
    let or = |first: Option<&Py>, second: Option<&Py>| -> Option<Py> {
        match first {
            Some(value) if value.truthy() => Some(value.clone()),
            _ => second.cloned(),
        }
    };
    let mode = or(recorded.get("effective"), mars.get("name")).unwrap_or(Py::None);
    let source = match recorded.get("source") {
        Some(source) if source.truthy() => source.clone(),
        _ => {
            if mode.truthy() {
                Py::str("runtime-default")
            } else {
                Py::None
            }
        }
    };
    let isolation = match or(mars.get("isolation"), recorded.get("isolation")) {
        Some(isolation) if isolation.truthy() => isolation,
        _ => Py::str(match mode.as_str() {
            Some("sandboxed") => "sandbox",
            Some("unrestricted-host") => "host",
            _ => "none-reported",
        }),
    };
    let acknowledged = match recorded.get("ack_act") {
        Some(ack) if ack.truthy() => dict([
            ("act", ack.clone()),
            ("at", got.ack_at.map_or(Py::None, Py::Float)),
        ]),
        _ => Py::None,
    };
    dict([
        ("mode", mode.clone()),
        ("source", source),
        (
            "mechanism",
            or(mars.get("mechanism"), recorded.get("mechanism")).unwrap_or(Py::None),
        ),
        ("isolation", isolation),
        (
            "permission_enforcement",
            or(
                mars.get("permission_enforcement"),
                recorded.get("permission_enforcement"),
            )
            .unwrap_or(Py::None),
        ),
        ("acknowledged", acknowledged),
        (
            "applied_by_mars",
            Py::Bool(mars.truthy() && mars.get("name") == Some(&mode)),
        ),
    ])
}
