//! R5.1's reads at the agent door: `find` and `check_rendering`, as `_result` answers them. **Equal bytes
//! or forward,** as `worker_reads`' are. They are apart from those because they need the window's
//! engines, and because each is only an argument check over `mentis_ops`.
//!
//! **A read under pressure is busy, never forwarded** (owner, 2026-11-29): it is tried again within the
//! agent lane's patience (`crate::pressure`) and then answered `503`. A record Rust can't read forwards
//! (availability), and so does whatever Python coerces (compatibility).

use mentis_ops::find::FindAsk;
use mentis_ops::pyjson::Py;
use mentis_ops::python::PythonInt;
use mentis_ops::recall::{Place, RecallArgs, recall};
use mentis_ops::render_report::check_rendering;
use mentis_ops::window::Window;
use mentis_ops::{OpError, ReadClass};
use mentis_record::RecordReader;
use serde_json::{Map, Value};

use crate::worker_reads::Read;

/// What this door may answer beside `worker_reads::MOVED`.
///
/// `recall` decides its argument refusals here and is composed by `mentis_ops::recall`. What that
/// can't read as Python would forwards whole; a native partial answer must never hide material
/// from the caller.
pub const MOVED: [&str; 3] = ["find", "check_rendering", "recall"];

/// Identity already checked by the front door for this read, deliberately separate from tool
/// arguments.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadIdentity {
    /// The grant's execution: the run `check_rendering` warns of a choice it has not asked.
    pub execution: Option<String>,
}

/// `worker.PAGE`: `int(args.get("limit") or PAGE)`.
const PAGE: usize = 40;

fn forward(what: &str) -> OpError {
    OpError::NotOwned { why: what.into() }
}

fn find_args(args: &Map<String, Value>) -> Result<FindAsk, OpError> {
    let q = match args.get("q") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(q)) => q.clone(),
        Some(_) => return Err(forward("a question that isn't text")),
    };
    let limit = match args.get("limit") {
        None | Some(Value::Null) => PAGE,
        Some(Value::Number(n)) => match n.as_u64() {
            Some(0) => PAGE,
            Some(n) => usize::try_from(n).map_err(|_| forward("a limit past a page"))?,
            None => return Err(forward("a limit `int` would have to read")),
        },
        Some(_) => return Err(forward("a limit `int` would have to read")),
    };
    Ok(FindAsk {
        q,
        limit,
        here: None,
    })
}

fn recall_args(args: &Map<String, Value>) -> Result<Result<RecallArgs, Py>, OpError> {
    // `work = str(work or "").strip()`.  Rust owns the spellings which need no Python coercion;
    // all others continue to Python with the whole request.
    let work = match args.get("work") {
        None | Some(Value::Null) => "",
        Some(Value::String(work)) => mentis_ops::python::strip(work),
        Some(_) => return Err(forward("recall work Python would coerce")),
    };
    if work.is_empty() {
        return Ok(Err(mentis_ops::pyjson::dict([
            ("refused", Py::Bool(true)),
            ("asked", Py::str("recall")),
            ("why_not", Py::str("recall needs a description of the work")),
        ])));
    }
    // `if persona not in (None, "")`.
    let persona = match args.get("persona") {
        None | Some(Value::Null) => None,
        Some(Value::String(persona)) if persona.is_empty() => None,
        Some(Value::String(persona)) => Some(persona.clone()),
        Some(_) => return Err(forward("a persona Python would spell")),
    };
    // `if conversation:`.
    let conversation = match args.get("conversation") {
        None => Place::Brain,
        Some(Value::String(said)) if !said.is_empty() => Place::At(said.clone()),
        Some(value) if !truthy(value) => Place::Brain,
        Some(_) => Place::Unnamed,
    };
    Ok(Ok(RecallArgs {
        work: work.to_owned(),
        conversation,
        persona,
        full: args.get("full").is_some_and(truthy),
        limit: recall_limit(args.get("limit"))?,
    }))
}

/// `bool(value)`.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

/// `cap = 12 if limit in (None, "") else int(limit)`, at least 1 and at most 50: the bound, or
/// the refusal's words.
fn recall_limit(limit: Option<&Value>) -> Result<Result<usize, String>, OpError> {
    let asked: i128 = match limit {
        None | Some(Value::Null) => 12,
        Some(Value::Bool(value)) => i128::from(*value),
        Some(Value::Number(n)) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(n), _, _) => i128::from(n),
            (None, Some(n), _) => i128::from(n),
            // `int(2.7)` is 2: toward zero.
            (None, None, Some(n)) if n.abs() < 1e18 => n.trunc() as i128,
            _ => return Err(forward("a limit `int` would have to read")),
        },
        Some(Value::String(said)) if said.is_empty() => 12,
        Some(Value::String(said)) => match mentis_ops::python::int(said) {
            PythonInt::Value(n) => n,
            PythonInt::NotInt => {
                let shown = mentis_ops::python::repr(said)
                    .ok_or_else(|| forward("a limit Python would represent differently"))?;
                return Ok(Err(format!("`limit` is a whole number, not {shown}")));
            }
            PythonInt::Unsure => return Err(forward("a limit `int` would have to read")),
        },
        Some(_) => return Err(forward("a limit `int` would have to read")),
    };
    if asked < 1 {
        return Ok(Err("`limit` is at least 1".to_owned()));
    }
    Ok(Ok(usize::try_from(asked.min(50)).unwrap_or(50)))
}

fn answered(
    op: &str,
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    window: &Window,
    identity: &ReadIdentity,
) -> Result<Py, OpError> {
    match op {
        "check_rendering" => check_rendering(
            args,
            window,
            record,
            ReadClass::Agent,
            identity.execution.as_deref(),
        ),
        "recall" => match recall_args(args)? {
            Err(refusal) => Ok(refusal),
            Ok(args) => recall(record, ReadClass::Agent, args, Some(window)),
        },
        _ => Err(forward("not one of these")),
    }
}

/// One of [`MOVED`], as the agent door asks it. Blocking.
pub fn read(
    op: &str,
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    window: &Window,
    identity: &ReadIdentity,
) -> Read {
    if op == "find" {
        let asked = match find_args(args) {
            Ok(asked) => asked,
            Err(_) => return Read::NotOwned,
        };
        return crate::source_reads::find(record, window, ReadClass::Agent, &asked);
    }
    let got = crate::pressure::patiently(crate::pressure::patience(), || {
        answered(op, args, record, window, identity)
    });
    match got {
        Ok(value) => Read::Body(value.dumps().into_bytes()),
        Err(error) if crate::pressure::under_pressure(&error) => Read::Busy,
        Err(OpError::Record(_)) => Read::Unavailable,
        Err(_) => Read::NotOwned,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn find_s_arguments_are_what_python_doesn_t_have_to_coerce() {
        let got = find_args(&map(serde_json::json!({"q": "word", "limit": 3}))).unwrap();
        assert_eq!((got.q.as_str(), got.limit), ("word", 3));
        let got = find_args(&map(serde_json::json!({"limit": 0}))).unwrap();
        assert_eq!((got.q.as_str(), got.limit), ("", PAGE));
        for odd in [
            serde_json::json!({"q": 1}),
            serde_json::json!({"limit": "3"}),
            serde_json::json!({"limit": 1.5}),
            serde_json::json!({"limit": -1}),
            serde_json::json!({"limit": true}),
        ] {
            assert!(find_args(&map(odd.clone())).is_err(), "{odd}");
        }
    }

    #[test]
    fn recall_owns_only_argument_refusals_that_need_no_record() {
        for args in [
            serde_json::json!({}),
            serde_json::json!({"work": null}),
            serde_json::json!({"work": "  "}),
        ] {
            assert_eq!(
                recall_args(&map(args)).unwrap().unwrap_err().dumps(),
                "{\"refused\": true, \"asked\": \"recall\", \"why_not\": \"recall needs a description of the work\"}"
            );
        }
        // The bound's refusal is said after the record's own (the Persona, the Conversation), as
        // Python says it, so it travels with the arguments.
        let limit = |limit: Value| {
            recall_args(&map(serde_json::json!({"work": "x", "limit": limit})))
                .unwrap()
                .unwrap()
                .limit
        };
        for asked in [0, -1, -20] {
            assert_eq!(limit(asked.into()), Err("`limit` is at least 1".to_owned()));
        }
        assert_eq!(limit("0".into()), Err("`limit` is at least 1".to_owned()));
        assert_eq!(
            limit("many".into()),
            Err("`limit` is a whole number, not 'many'".to_owned())
        );
        for (asked, bound) in [
            (Value::Null, 12),
            ("".into(), 12),
            (1.into(), 1),
            (" 7 ".into(), 7),
            (2.9.into(), 2),
            (true.into(), 1),
            (500.into(), 50),
        ] {
            assert_eq!(limit(asked), Ok(bound));
        }
        for coerced in [
            serde_json::json!({"work": 3}),
            serde_json::json!({"work": "x", "limit": [1]}),
            serde_json::json!({"work": "x", "persona": 3}),
        ] {
            assert!(recall_args(&map(coerced)).is_err());
        }
    }
}
