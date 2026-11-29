//! `/api/working`'s pieces against Python's own:
//!
//! - `run_state` over every way a run is worded (ended, recovered both ways, stopped, interrupted,
//!   failed with and without a reason, unknown, and each held state), byte for byte as
//!   `json.dumps(runs.run_state(...))`, with Python's clock in UTC;
//! - on a real Brain, the open-run count (`?count=1`) and the recently ended runs, from the
//!   working view, at every step, against `len(cv.open_runs())` and `working`'s
//!   `history(act=RUN_ENDS, newest_first=True, limit=18)` filtered to runs' ends.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use mentis_ops::pyjson::{Py, loads};
use mentis_ops::working::{Utc, run_state};
use mentis_ops::working_views::{AllOpenRuns, Registry};
use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};
use serde_json::Value as Json;

const STATES: &str = r#"
import json, sys
from mentis.operational.runs import run_state
cases = json.loads(sys.stdin.read())
print(json.dumps([json.dumps(run_state(c["start"], c.get("end"), c.get("observation"), now=c["now"]))
                  for c in cases]))
"#;

const NOW: f64 = 1_795_873_507.25;

fn cases() -> Json {
    let start = serde_json::json!({"id": "opr-s", "execution": "inst-1", "runtime": "claude",
                                   "at": NOW - 120.5});
    let yesterday = serde_json::json!({"id": "opr-y", "execution": "inst-2", "runtime": null,
                                       "at": NOW - 90_000.0});
    let end = |act: &str, extra: Json| {
        let mut e = serde_json::json!({"id": "opr-e", "act": act, "at": NOW - 5.0,
                                       "because": null, "detail": {}});
        for (k, v) in extra.as_object().unwrap() {
            e[k] = v.clone();
        }
        e
    };
    let held = |extra: Json| {
        let mut o = serde_json::json!({"opened_at": NOW - 100.0, "performing_since": NOW - 99.0,
                                       "running": true, "last_event": null, "ended_at": null,
                                       "activity": null, "activity_at": null, "stop": false,
                                       "permission": null, "permissions": []});
        for (k, v) in extra.as_object().unwrap() {
            o[k] = v.clone();
        }
        o
    };
    let asked = serde_json::json!({"form": "ent-f", "decision": "ent-d", "title": "May I?",
                                   "summary": "write a file", "kind": "permission",
                                   "asked_at": NOW - 3.0, "post": "ent-p",
                                   "conversation": "ent-c", "extra": "dropped"});
    serde_json::json!([
        {"start": start, "end": end("result-returned", serde_json::json!({})), "now": NOW},
        {"start": start, "end": end("result-recovered",
            serde_json::json!({"detail": {"response_owner": "respond"}})), "now": NOW},
        {"start": start, "end": end("result-recovered",
            serde_json::json!({"because": "its waiter died"})), "now": NOW},
        {"start": start, "end": end("delivery-failed",
            serde_json::json!({"because": "the turn ended with terminal 'cancelled'"})), "now": NOW},
        {"start": start, "end": end("delivery-failed",
            serde_json::json!({"detail": {"terminal": "interrupted"}})), "now": NOW},
        {"start": start, "end": end("delivery-failed",
            serde_json::json!({"because": format!("  the runtime\n  said  no {}", "é".repeat(200))})),
         "now": NOW},
        {"start": start, "end": end("delivery-failed", serde_json::json!({})), "now": NOW},
        {"start": yesterday, "end": end("result-returned",
            serde_json::json!({"at": NOW - 90_000.0})), "now": NOW},
        {"start": start, "now": NOW},
        {"start": yesterday, "now": NOW},
        {"start": start, "observation": held(serde_json::json!({"ended_at": NOW - 1.0})), "now": NOW},
        {"start": start, "observation": held(serde_json::json!({"performing_since": null})),
         "now": NOW},
        {"start": start, "observation": held(serde_json::json!({"running": false})), "now": NOW},
        {"start": start, "observation": held(serde_json::json!({
            "last_event": {"what": "tool call: Read", "at": NOW - 2.0},
            "activity": "Reading a file", "activity_at": NOW - 2.0, "stop": true,
            "permission": asked, "permissions": [asked, {"form": "ent-g"}]})), "now": NOW},
        {"start": start, "observation": held(serde_json::json!({})), "now": NOW},
        {"start": start, "observation": held(serde_json::json!({"stop": true,
            "ended_at": NOW - 1.0})), "now": NOW},
    ])
}

#[test]
fn run_state_words_every_case_as_python_does_byte_for_byte() {
    let cases = cases();
    let mut child = support::python()
        .arg("-c")
        .arg(STATES)
        .env("TZ", "UTC")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("Python starts");
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(cases.to_string().as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let python: Vec<String> = serde_json::from_slice(&done.stdout).unwrap();
    let cases = cases.as_array().unwrap();
    assert_eq!(python.len(), cases.len());
    for (at, (case, python)) in cases.iter().zip(python).enumerate() {
        let py = |name: &str| case.get(name).map(|v| loads(&v.to_string()).unwrap());
        let start = py("start").unwrap();
        let end = py("end");
        let observation = py("observation");
        let rust = run_state(&start, end.as_ref(), observation.as_ref(), NOW, &Utc).dumps();
        assert_eq!(rust, python, "case {at}");
    }
    // Keep the import honest: a `Py` built here and one parsed agree.
    assert_eq!(loads("null"), Some(Py::None));
}

/// Python, on `brain`: `write:<step>` records runs that open and end; `read` prints what
/// `/api/working?count=1` and `working`'s ended list say.
const BRAIN: &str = r#"
import json, sys
import mentis.api as api
from mentis.spine import migrations
from mentis.conversation import RUN_ENDS, RUN_START
brain, what = sys.argv[1], sys.argv[2]
if migrations.plan(brain).get("migrations"):
    migrations.apply(brain, allow_breaking=True)
corpus = api.open_corpus(brain)
cv = api.brain(corpus).conversations
actor = "ent-working-actor"
def start(conversation, handle):
    return cv.record_act(actor=actor, act="execution-started", conversation=conversation,
                         execution=handle, runtime="claude")
def end(act, handle, run, conversation="conv-1"):
    return cv.record_act(actor=actor, act=act, conversation=conversation, execution=handle,
                         caused_by=run)
state = brain + "/working-runs.json"
try:
    runs = json.load(open(state))
except FileNotFoundError:
    runs = {}
step = what.split(":", 1)[1] if what.startswith("write:") else None
if step == "1":
    for n in range(5):
        runs[f"r{n}"] = start("conv-1", f"inst-{n}")
    runs["bare"] = cv.record_act(actor=actor, act="execution-started", conversation="conv-2")
elif step == "2":
    for n in range(3):
        end("result-returned", f"inst-{n}", runs[f"r{n}"])
    # a dispatch that failed before any run started: an end that names no run
    end("delivery-failed", "inst-9", None)
    req = cv.record_act(actor=actor, act="expectation-recorded", conversation="conv-1")
    end("delivery-failed", "inst-8", req)
elif step == "3":
    for n in range(10, 30):
        runs[f"r{n}"] = start("conv-2", f"inst-{n}")
        end("result-recovered" if n % 3 else "delivery-failed", f"inst-{n}", runs[f"r{n}"],
            "conv-2")
if step:
    json.dump(runs, open(state, "w"))
else:
    ended = []
    for e in cv.history(act=RUN_ENDS, newest_first=True, limit=18):
        s = cv._act(e.get("caused_by"))
        if s is None or s["act"] != RUN_START:
            continue
        ended.append([e["id"], s["id"]])
        if len(ended) >= 6:
            break
    print(json.dumps({"count": len(cv.open_runs()), "ended": ended}))
"#;

fn python(brain: &std::path::Path, what: &str) -> String {
    let done = support::python()
        .arg("-c")
        .arg(BRAIN)
        .arg(brain)
        .arg(what)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

#[test]
fn the_count_and_the_recently_ended_are_pythons_at_every_step() {
    let brain_dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "working");
    let view = Registry::<AllOpenRuns>::new(1);
    for step in ["1", "2", "3"] {
        python(&brain_dir, &format!("write:{step}"));
        let said: Json = serde_json::from_str(&python(&brain_dir, "read")).unwrap();
        let brain = Brain::open(&brain_dir).unwrap();
        let mut scope = brain.read_scope(ReadClass::Background).unwrap();
        let (count, ended) = view
            .with(&(), scope.as_mut(), |view, _| {
                let ended: Vec<Json> = view
                    .recently_ended(6)
                    .into_iter()
                    .map(|(end, start)| serde_json::json!([end.id, start]))
                    .collect();
                (view.len(), ended)
            })
            .unwrap();
        assert_eq!(
            count,
            said["count"].as_u64().unwrap() as usize,
            "step {step}"
        );
        assert_eq!(Json::Array(ended), said["ended"], "step {step}");
    }
}
