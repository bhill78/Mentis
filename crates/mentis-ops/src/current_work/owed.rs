//! `work.owed_by` (`operational/work.py:1456`) over the kept obligations, as `GET /api/owed`
//! answers it: what this Participant owes across the Brain -- expectations whose current carrier
//! is them and that nobody has answered. Not who was addressed.

use std::sync::Arc;

use mentis_record::ReadScope;

use crate::OpError;
use crate::governance::records::Records;
use crate::pyjson::{Py, dict, loads};
use crate::stored::{Stored, python_says};

use super::obligations::Obligation;

pub const NOTE: &str =
    "expectations of this participant that nobody has answered. Being addressed is not owing.";

fn py(stored: &Stored) -> Result<Py, OpError> {
    loads(stored.text()).ok_or_else(|| python_says("a value this cannot read"))
}

/// `len(st["options"] or ())`.
fn how_many(options: &Stored) -> Result<i64, OpError> {
    let value = py(options)?;
    if !value.truthy() {
        return Ok(0);
    }
    Ok(match &value {
        Py::List(items) => items.len() as i64,
        Py::Dict(fields) => fields.len() as i64,
        Py::Str(text) => text.chars().count() as i64,
        _ => return Err(python_says("options that have no length")),
    })
}

/// `owed_by(cv, participant, limit=limit, owed=kept.rows)`, where `owed` is the kept model's
/// `owed(participant=participant)`: write order, then newest first by the request's own time.
pub fn owed_by(
    scope: &mut dyn ReadScope,
    participant: &str,
    owed: &[Arc<Obligation>],
    limit: i64,
) -> Result<Py, OpError> {
    let mut records = Records::new(scope);
    let mut rows: Vec<(f64, Py)> = Vec::with_capacity(owed.len());
    for kept in owed {
        let Some(st) = kept.state() else {
            return Err(python_says("an obligation this does not word"));
        };
        if st.response_present {
            continue;
        }
        let name = match st.conversation.as_deref() {
            Some(cid) if !cid.is_empty() => records.conversation_name(cid)?,
            _ => Py::None,
        };
        let number = match st.turn.as_deref() {
            Some(turn) if !turn.is_empty() => records.turn_number(turn)?,
            _ => Py::None,
        };
        let asked_by_alias = records.alias_or_none(st.requested_by.as_deref())?;
        rows.push((
            kept.at,
            dict([
                ("expectation", Py::str(&st.expectation)),
                ("expects", py(&st.expects)?),
                ("conversation", Py::opt_str(st.conversation.as_deref())),
                ("conversation_name", name),
                ("turn", Py::opt_str(st.turn.as_deref())),
                ("number", number),
                ("asked_by", Py::opt_str(st.requested_by.as_deref())),
                ("asked_by_alias", asked_by_alias),
                ("because", Py::opt_str(st.because.as_deref())),
                ("options", Py::int(how_many(&st.options)?)),
                ("at", Py::Float(kept.at)),
                (
                    "form",
                    match &st.form {
                        Some(form) => py(form)?,
                        None => Py::None,
                    },
                ),
                (
                    "question",
                    match &st.question {
                        Some(question) => py(question)?,
                        None => Py::None,
                    },
                ),
            ]),
        ));
    }
    // `rows.sort(key=lambda r: -r["at"])`: stable, newest first
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    let total = rows.len() as i64;
    let limit = limit.max(0);
    let shown: Vec<Py> = rows
        .into_iter()
        .take(limit as usize)
        .map(|(_, row)| row)
        .collect();
    Ok(dict([
        ("participant", Py::str(participant)),
        ("owed", Py::List(shown)),
        ("total", Py::int(total)),
        ("omitted", Py::int((total - limit).max(0))),
        ("note", Py::str(NOTE)),
    ]))
}
