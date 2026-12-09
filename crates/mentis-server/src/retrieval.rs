//! WHAT A RUN RETRIEVED THROUGH MENTIS'S TOOLS (delivery observability, design O3 / AR-3), as the
//! worker door answered it: per call the operation, the record ids its arguments name, the
//! answer's status, size and digest, and who answered (`native`, `python` when the door handed it
//! on, `busy`, `refused`). Kept in memory per execution, bounded, and folded into the run's end
//! act (`retrieval`); a run that never ends loses it, and its readers say so.
//!
//! What this is NOT: the size is what the server PRODUCED, not what the runtime received (the MCP
//! bridge and the runtime may cut or spill a tool's output); a forwarded call's answer is produced
//! by Python past this door and is recorded with its size unobserved. Runtime receipt and
//! consultation are established from the runtime's own transcript, never claimed here. Nothing of
//! any argument or answer text is kept: ids, sizes, digests, fixed words.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

use mentis_record::pyjson::{self, Py};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// Calls kept per execution; later ones are counted, not listed.
pub const CALLS_KEPT: usize = 200;
/// Executions held at once; the oldest is dropped (and counted) past this.
const EXECUTIONS_HELD: usize = 4096;
/// Ids kept per call, and their length.
const TARGETS_KEPT: usize = 8;
const TARGET_CHARS: usize = 64;

/// One call, as the door saw it.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub execution: Option<String>,
    pub op: String,
    pub targets: Vec<String>,
    pub status: Option<u16>,
    pub bytes: Option<usize>,
    pub sha256: Option<String>,
}

impl Seen {
    pub fn new(execution: Option<&str>, op: &str, args: &Map<String, Value>) -> Seen {
        Seen {
            execution: execution.filter(|x| !x.is_empty()).map(str::to_owned),
            op: op.chars().take(TARGET_CHARS).collect(),
            targets: targets(args),
            ..Seen::default()
        }
    }

    /// The answer the door produced for it.
    pub fn answered(&mut self, status: u16, body: &str) {
        self.status = Some(status);
        self.bytes = Some(body.len());
        self.sha256 = Some(
            Sha256::digest(body.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        );
    }
}

/// The record ids a call's arguments name: string values (top level, or in a list) that are
/// record ids, in order, each once.
fn targets(args: &Map<String, Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut take = |text: &str| {
        let id = ["ent-", "opr-", "dlv-", "art-", "exe-"]
            .iter()
            .any(|prefix| text.starts_with(prefix))
            && text.len() <= TARGET_CHARS
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '#');
        if id && out.len() < TARGETS_KEPT && !out.iter().any(|known| known == text) {
            out.push(text.to_owned());
        }
    };
    for value in args.values() {
        match value {
            Value::String(text) => take(text),
            Value::Array(items) => items.iter().filter_map(Value::as_str).for_each(&mut take),
            _ => {}
        }
    }
    out
}

#[derive(Default)]
struct Aggregate {
    calls: Vec<Py>,
    overflow: u64,
    native: u64,
    python: u64,
    busy: u64,
    refused: u64,
    bytes_produced: u64,
}

#[derive(Default)]
struct Held {
    runs: HashMap<String, Aggregate>,
    order: VecDeque<String>,
    dropped: u64,
}

fn held() -> &'static Mutex<Held> {
    static HELD: OnceLock<Mutex<Held>> = OnceLock::new();
    HELD.get_or_init(Default::default)
}

/// Who answered: `native` (Rust answered it), `python` (the door handed it on), `busy` (Rust
/// owns it and could not do it just now), `refused` (answered 4xx by the door).
pub fn record(seen: Seen, answered_by: &'static str) {
    let Some(execution) = seen.execution.clone() else {
        return;
    };
    let answered_by = match (answered_by, seen.status) {
        ("native", Some(status)) if (400..500).contains(&status) => "refused",
        (other, _) => other,
    };
    let Ok(mut held) = held().lock() else {
        return;
    };
    let held = &mut *held;
    if !held.runs.contains_key(&execution) {
        if held.order.len() >= EXECUTIONS_HELD
            && let Some(oldest) = held.order.pop_front()
        {
            held.runs.remove(&oldest);
            held.dropped += 1;
        }
        held.order.push_back(execution.clone());
    }
    let run = held.runs.entry(execution).or_default();
    match answered_by {
        "native" => run.native += 1,
        "python" => run.python += 1,
        "busy" => run.busy += 1,
        _ => run.refused += 1,
    }
    run.bytes_produced += seen.bytes.unwrap_or(0) as u64;
    if run.calls.len() >= CALLS_KEPT {
        run.overflow += 1;
        return;
    }
    run.calls.push(pyjson::dict([
        ("op", Py::str(&seen.op)),
        (
            "targets",
            Py::List(seen.targets.iter().map(Py::str).collect()),
        ),
        ("status", seen.status.map_or(Py::None, Py::int)),
        ("bytes", seen.bytes.map_or(Py::None, Py::int)),
        ("sha256", Py::opt_str(seen.sha256.as_deref())),
        ("answered_by", Py::str(answered_by)),
    ]));
}

/// The run's retrieval aggregate, for its end act, and forgotten here.
pub fn take(execution: &str) -> Py {
    let taken = held().lock().ok().and_then(|mut held| {
        held.order.retain(|known| known != execution);
        held.runs.remove(execution)
    });
    let run = taken.unwrap_or_default();
    pyjson::dict([
        ("observed_at", Py::str("worker door")),
        ("calls", Py::List(run.calls)),
        ("calls_kept", Py::int(CALLS_KEPT)),
        ("overflow", Py::int(run.overflow)),
        (
            "answered_by",
            pyjson::dict([
                ("native", Py::int(run.native)),
                ("python", Py::int(run.python)),
                ("busy", Py::int(run.busy)),
                ("refused", Py::int(run.refused)),
            ]),
        ),
        ("bytes_produced", Py::int(run.bytes_produced)),
        (
            "meaning",
            Py::str("answers the server produced; not proof the runtime received or read them"),
        ),
    ])
}

/// What an end written without the run's process (startup recovery, the liveness pass) says of
/// its retrieval: the aggregate lived in the process that ended.
pub fn lost() -> Py {
    pyjson::dict([
        ("observed_at", Py::str("worker door")),
        ("lost", Py::Bool(true)),
        (
            "meaning",
            Py::str(
                "the run's retrieval aggregate was held by a process that ended before the run did",
            ),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn calls_are_bounded_and_counted_and_taken_once() {
        let execution = "exe-retrieval-test-bounded";
        let args = json!({"id": "ent-0123456789ab", "ids": ["opr-aa", "not an id"], "text": "ent- with spaces"});
        let Value::Object(args) = args else {
            unreachable!()
        };
        for n in 0..(CALLS_KEPT + 5) {
            let mut seen = Seen::new(Some(execution), "resolve", &args);
            seen.answered(if n == 0 { 403 } else { 200 }, "{\"ok\":true}");
            record(seen, "native");
        }
        record(Seen::new(Some(execution), "brief", &args), "python");
        record(Seen::new(Some(execution), "recall", &args), "busy");
        let taken = take(execution);
        let calls = taken.get("calls").and_then(Py::as_list).unwrap();
        assert_eq!(calls.len(), CALLS_KEPT);
        assert_eq!(taken.get("overflow"), Some(&Py::int(7)));
        assert_eq!(
            calls[0].get("answered_by").and_then(Py::as_str),
            Some("refused")
        );
        assert_eq!(
            calls[0].get("targets"),
            Some(&Py::List(vec![
                Py::str("ent-0123456789ab"),
                Py::str("opr-aa")
            ]))
        );
        let by = taken.get("answered_by").unwrap();
        assert_eq!(by.get("python"), Some(&Py::int(1)));
        assert_eq!(by.get("busy"), Some(&Py::int(1)));
        assert_eq!(by.get("refused"), Some(&Py::int(1)));
        // Taken once: a second take is empty.
        let again = take(execution);
        assert_eq!(again.get("calls"), Some(&Py::List(Vec::new())));
    }

    #[test]
    fn a_call_without_an_execution_is_not_kept() {
        record(Seen::new(None, "resolve", &Map::new()), "native");
        record(Seen::new(Some(""), "resolve", &Map::new()), "native");
    }
}
