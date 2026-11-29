//! R5.1's reads at the agent door: `find` and `check_rendering`, as `_result` answers them. **Equal bytes
//! or forward,** as `worker_reads`' are. They are apart from those because they need the window's
//! engines, and because each is only an argument check over `mentis_ops`.
//!
//! **A read under pressure is busy, never forwarded** (owner, 2026-11-29): it is tried again within the
//! agent lane's patience (`crate::pressure`) and then answered `503`. A record Rust can't read forwards
//! (availability), and so does whatever Python coerces (compatibility).

use mentis_ops::find::{FindAsk, find};
use mentis_ops::pyjson::Py;
use mentis_ops::recall::{RecallArgs, recall};
use mentis_ops::render_report::check_rendering;
use mentis_ops::window::Window;
use mentis_ops::{OpError, ReadClass};
use mentis_record::RecordReader;
use serde_json::{Map, Value};

use crate::worker_reads::Read;

/// What this door may answer beside `worker_reads::MOVED`.
///
/// `recall` starts here with refusals decided entirely by its arguments, then gives the bounded
/// native composer the valid Conversation-scoped shapes it can answer completely. Richer
/// composition forwards whole; a native partial answer must never hide material from the caller.
pub const MOVED: [&str; 3] = ["find", "check_rendering", "recall"];

/// Identity already checked by the front door for this read.
///
/// This is deliberately separate from tool arguments: reads such as `brief` are composed for the
/// Participant the admitted grant names, never for a Participant supplied by the caller.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadIdentity {
    pub participant: Option<String>,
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
    // `work = str(work or "").strip()`.  Rust owns only the spellings which need no Python
    // coercion; all other non-empty values continue to Python with the whole request.
    let work = match args.get("work") {
        None | Some(Value::Null) => "",
        Some(Value::String(work)) => work.trim(),
        Some(_) => return Err(forward("recall work Python would coerce")),
    };
    if work.is_empty() {
        return Ok(Err(mentis_ops::pyjson::dict([
            ("refused", Py::Bool(true)),
            ("asked", Py::str("recall")),
            ("why_not", Py::str("recall needs a description of the work")),
        ])));
    }

    // `int(limit)`, then the lower bound. Floats, booleans and nonempty strings retain Python's
    // coercion path; exact positive integers reach the bounded native composer.
    if let Some(Value::Number(limit)) = args.get("limit")
        && let Some(limit) = limit.as_i64()
        && limit < 1
    {
        return Ok(Err(mentis_ops::pyjson::dict([
            ("refused", Py::Bool(true)),
            ("asked", Py::str("recall")),
            ("why_not", Py::str("`limit` is at least 1")),
        ])));
    }
    let limit = match args.get("limit") {
        None | Some(Value::Null) => 12,
        Some(Value::String(s)) if s.is_empty() => 12,
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| forward("recall limit Python would coerce"))?
            .min(50),
        Some(_) => return Err(forward("recall limit Python would coerce")),
    };
    let conversation = match args.get("conversation") {
        Some(Value::String(cid)) if !cid.is_empty() => cid.trim().to_owned(),
        _ => return Err(forward("brain-scope recall composition not moved yet")),
    };
    if args.get("persona").is_some_and(|value| !value.is_null()) {
        return Err(forward("persona recall composition not moved yet"));
    }
    let full = match args.get("full") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(full)) => *full,
        Some(_) => return Err(forward("recall full Python would coerce")),
    };
    Ok(Ok(RecallArgs {
        work: work.to_owned(),
        conversation,
        full,
        limit,
    }))
}

fn answered(
    op: &str,
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    window: &Window,
    _identity: &ReadIdentity,
) -> Result<Py, OpError> {
    match op {
        "find" => find(record, ReadClass::Agent, &find_args(args)?),
        "check_rendering" => check_rendering(args, window, record, ReadClass::Agent),
        "recall" => match recall_args(args)? {
            Err(refusal) => Ok(refusal),
            Ok(args) => recall(record, ReadClass::Agent, args),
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
        for limit in [0, -1, -20] {
            assert_eq!(
                recall_args(&map(serde_json::json!({"work": "x", "limit": limit})))
                    .unwrap()
                    .unwrap_err()
                    .dumps(),
                "{\"refused\": true, \"asked\": \"recall\", \"why_not\": \"`limit` is at least 1\"}"
            );
        }
        for valid_or_coerced in [
            serde_json::json!({"work": "x"}),
            serde_json::json!({"work": "x", "limit": 1}),
            serde_json::json!({"work": 3}),
            serde_json::json!({"work": "x", "limit": "0"}),
            serde_json::json!({"work": "x", "limit": true}),
        ] {
            assert!(recall_args(&map(valid_or_coerced)).is_err());
        }
    }
}
