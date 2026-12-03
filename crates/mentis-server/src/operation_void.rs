//! The owner's `POST /api/operations/void`: settle an unanswered decision submission.
//!
//! The lookup and, when absent, the void marker are one writer transaction. Thus a late
//! submission either won the writer first and is returned here, or finds the marker and can never
//! write. This is Python's `conversation.anchors.void`, restricted by the HTTP route to the
//! recorded owner's own `decision:` keys.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{Txn, WriteError, Writer};
use mentis_record::{Flow, Param, Value};

use crate::artifacts::{R, Rec, Stop, fwd, text_col};
use crate::turns::{act_at, owner};

const KEYED: &str = "operation-keyed";
const VOIDED: &str = "voided-by-its-author";

/// Indexed by `idx_operational_actor`, as the existing Fluid operation-key lookup is.
const PRIOR: &str = "SELECT id, at, detail FROM operational INDEXED BY idx_operational_actor \
    WHERE actor = ?1 AND act = 'operation-keyed' AND json_extract(detail, '$.op') = ?2 ORDER BY seq";

pub const STATEMENTS: [&str; 1] = [PRIOR];

#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    Answered(Py),
    Forward(&'static str),
}

fn json_py(value: &serde_json::Value) -> Option<Py> {
    pyjson::loads(&value.to_string())
}

fn attributed(rec: &mut Rec<'_, '_>, body: &serde_json::Value) -> R<Result<String, Py>> {
    let raw = body.get("author");
    if let Some(serde_json::Value::String(author)) = raw {
        let author = author.trim_matches(crate::leases::is_py_space);
        if !author.is_empty() {
            if rec.entry(author)?.is_none() {
                return Ok(Err(dict([
                    (
                        "error",
                        Py::str(
                            "the record holds nothing by that id, so it cannot say who this act is by. An attribution it cannot resolve is traceable to nobody.",
                        ),
                    ),
                    ("field", Py::str("author")),
                    ("given", Py::str(author)),
                ])));
            }
            return Ok(Ok(author.to_owned()));
        }
    }
    Ok(Err(dict([
        (
            "error",
            Py::str(
                "this writes to the record, so it needs to say who it is by. Name the Participant in `author`: there is no honest default for who did something.",
            ),
        ),
        ("field", Py::str("author")),
        ("given", raw.and_then(json_py).unwrap_or(Py::None)),
    ])))
}

struct Prior {
    at: Py,
    detail: Py,
}

fn prior(rec: &mut Rec<'_, '_>, actor: &str, op: &str) -> R<Option<Prior>> {
    let mut found = None;
    let mut unreadable = false;
    rec.tx
        .query(PRIOR, &[Param::Text(actor), Param::Text(op)], &mut |row| {
            let at = match row.value(1)? {
                Value::Real(value) => Py::Float(value),
                Value::Integer(value) => Py::Float(value as f64),
                _ => {
                    unreadable = true;
                    return Ok(Flow::Continue);
                }
            };
            match text_col(row, 2)?.and_then(|raw| pyjson::loads(&raw)) {
                Some(detail) => {
                    found = Some(Prior { at, detail });
                    Ok(Flow::Stop)
                }
                None => {
                    unreadable = true;
                    Ok(Flow::Continue)
                }
            }
        })?;
    if found.is_none() && unreadable {
        return fwd("an operation key's record this can't read");
    }
    Ok(found)
}

fn decide(
    rec: &mut Rec<'_, '_>,
    body: &serde_json::Value,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<(Decision, bool)> {
    let by = match attributed(rec, body)? {
        Ok(by) => by,
        Err(refusal) => return Ok((Decision::Answered(refusal), false)),
    };
    if owner(rec)?.as_deref() != Some(by.as_str()) {
        return Ok((
            Decision::Answered(dict([
                (
                    "error",
                    Py::str("only the owner's own unanswered decision answer can be given up here"),
                ),
                ("author", Py::str(&by)),
            ])),
            false,
        ));
    }
    let op = match body.get("op") {
        Some(serde_json::Value::String(op)) if op.starts_with("decision:") => op.as_str(),
        other => {
            return Ok((
                Decision::Answered(dict([
                    (
                        "error",
                        Py::str(
                            "only an answer sent from a decision form can be given up here (its key begins `decision:`)",
                        ),
                    ),
                    ("op", other.and_then(json_py).unwrap_or(Py::None)),
                ])),
                false,
            ));
        }
    };
    if op.trim_matches(crate::leases::is_py_space).is_empty() || op.chars().count() > 200 {
        return Ok((
            Decision::Answered(dict([(
                "error",
                Py::str("an operation key is a non-empty string of at most 200 characters"),
            )])),
            false,
        ));
    }
    if let Some(got) = prior(rec, &by, op)? {
        let voided = got.detail.get("digest").and_then(Py::as_str) == Some(VOIDED);
        let mut out = dict([
            ("author", Py::str(&by)),
            ("op", Py::str(op)),
            ("recorded", Py::Bool(!voided)),
            ("voided", Py::Bool(voided)),
        ]);
        if !voided {
            out.set(
                "result",
                got.detail
                    .get("result")
                    .cloned()
                    .unwrap_or_else(|| dict([])),
            );
            out.set("at", got.at);
        }
        return Ok((Decision::Answered(out), false));
    }
    act_at(
        rec,
        now,
        new_id,
        &by,
        KEYED,
        None,
        None,
        None,
        Py::None,
        None,
        Vec::new(),
        dict([
            ("op", Py::str(op)),
            ("digest", Py::str(VOIDED)),
            (
                "result",
                dict([
                    (
                        "error",
                        Py::str(
                            "this was withdrawn by its author before anything was recorded under it; nothing was written",
                        ),
                    ),
                    ("voided", Py::Bool(true)),
                ]),
            ),
        ]),
    )?;
    Ok((
        Decision::Answered(dict([
            ("author", Py::str(&by)),
            ("op", Py::str(op)),
            ("recorded", Py::Bool(false)),
            ("voided", Py::Bool(true)),
        ])),
        true,
    ))
}

pub fn run(
    writer: &Writer,
    body: serde_json::Value,
    root: PathBuf,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
) -> Result<Decision, WriteError> {
    let rolled_back: Arc<Mutex<Option<Decision>>> = Arc::default();
    let said = rolled_back.clone();
    let ran = writer.run(move |tx: &mut Txn<'_>| {
        let mut rec = Rec::new(tx, &root);
        match decide(&mut rec, &body, now, &mut *new_id) {
            Ok((done, true)) => Ok(done),
            Ok((done, false)) => {
                *said.lock().unwrap_or_else(PoisonError::into_inner) = Some(done);
                Err(WriteError::Refused {
                    detail: "operation void: nothing to write".into(),
                })
            }
            Err(Stop::Forward(why)) => {
                let done = Decision::Forward(why);
                *said.lock().unwrap_or_else(PoisonError::into_inner) = Some(done);
                Err(WriteError::Refused {
                    detail: "operation void: not owned".into(),
                })
            }
            Err(Stop::Write(error)) => Err(error),
        }
    });
    match rolled_back
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    {
        Some(decision) => Ok(decision),
        None => ran,
    }
}
