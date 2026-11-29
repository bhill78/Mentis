//! The open-runs working view on a real Brain: Python's own commands write runs that open, end,
//! end by a later run on their handle, and move between conversations; at every step the view says
//! what `Conversations.open_runs` says for each conversation, reads only the acts since its
//! position, and every statement it runs is an indexed search, never a scan of `operational`.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use mentis_ops::working_views::{
    ACT_PLACE, AllOpenRuns, ENDS_ON_SINCE, OpenRuns, RUN_ACTS_SINCE, Registry, STARTS_SINCE,
};
use mentis_record::{Brain, BrainOpener, Flow, Param, ReadClass, RecordReader, Value};
use serde_json::Value as Json;

/// Python, on `brain`: `write <step>` records that step's acts with `record_act`; `open` prints
/// every conversation's open run ids, by `Conversations.open_runs`, as JSON.
const PYTHON: &str = r#"
import json, sys
import mentis.api as api
from mentis.spine import migrations
brain, what = sys.argv[1], sys.argv[2]
if migrations.plan(brain).get("migrations"):
    migrations.apply(brain, allow_breaking=True)
corpus = api.open_corpus(brain)
cv = api.brain(corpus).conversations
actor = "ent-view-actor"
def start(key, conversation, handle):
    return cv.record_act(actor=actor, act="execution-started", conversation=conversation,
                         execution=handle, runtime="claude")
def end(act, conversation, handle, run):
    return cv.record_act(actor=actor, act=act, conversation=conversation, execution=handle,
                         caused_by=run)
state = brain + "/view-runs.json"
try:
    runs = json.load(open(state))
except FileNotFoundError:
    runs = {}
step = what.split(":", 1)[1] if what.startswith("write:") else None
if step == "1":
    runs["a"] = start("a", "conv-1", "inst-1")
    runs["b"] = start("b", "conv-1", "inst-2")
    runs["x"] = start("x", "conv-2", "inst-3")
elif step == "2":
    end("result-returned", "conv-1", "inst-1", runs["a"])
    runs["b2"] = start("b2", "conv-2", "inst-2")
elif step == "3":
    # a later run on handle 2 ends, in the other conversation: b is behind it
    end("delivery-failed", "conv-2", "inst-2", runs["b2"])
    runs["c"] = start("c", "conv-1", "inst-1")
    # an end with no start named closes what is before it on its handle
    end("result-recovered", "conv-2", "inst-3", None)
if step:
    json.dump(runs, open(state, "w"))
else:
    said = {c: sorted(r["id"] for r in cv.open_runs() if r.get("conversation") == c)
            for c in ("conv-1", "conv-2")}
    said["all"] = sorted(r["id"] for r in cv.open_runs())
    print(json.dumps(said))
"#;

fn python(brain: &std::path::Path, what: &str) -> String {
    let done = support::python()
        .arg("-c")
        .arg(PYTHON)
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

fn rust_open(registry: &Registry<OpenRuns>, brain: &dyn RecordReader, conversation: &str) -> Vec<String> {
    let mut scope = brain.read_scope(ReadClass::Background).unwrap();
    let mut ids: Vec<String> = registry
        .with(&conversation.to_owned(), scope.as_mut(), |view, _| {
            view.starts().map(|start| start.id.clone()).collect()
        })
        .unwrap();
    ids.sort();
    ids
}

#[test]
fn the_view_says_what_open_runs_says_at_every_step_reading_only_what_came_since() {
    let brain_dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "views");
    let registry = Registry::<OpenRuns>::new(16);
    let everywhere = Registry::<AllOpenRuns>::new(1);
    for step in ["1", "2", "3"] {
        python(&brain_dir, &format!("write:{step}"));
        let said: Json = serde_json::from_str(&python(&brain_dir, "open")).unwrap();
        let brain = Brain::open(&brain_dir).unwrap();
        for conversation in ["conv-1", "conv-2"] {
            let python_says: Vec<String> = said[conversation]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap().to_owned())
                .collect();
            assert_eq!(
                rust_open(&registry, &brain, conversation),
                python_says,
                "step {step}, {conversation}"
            );
        }
        let mut scope = brain.read_scope(ReadClass::Background).unwrap();
        let mut all: Vec<String> = everywhere
            .with(&(), scope.as_mut(), |view, _| {
                view.starts().map(|start| start.id.clone()).collect()
            })
            .unwrap();
        all.sort();
        let python_all: Vec<String> = said["all"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(all, python_all, "step {step}, every conversation");
        // Nothing moved since: the shared view reads nothing at all.
        let mut scope = brain.read_scope(ReadClass::Background).unwrap();
        let before = scope.statements();
        registry
            .with(&"conv-1".to_owned(), scope.as_mut(), |_, _| ())
            .unwrap();
        assert_eq!(scope.statements(), before, "step {step}");
    }
    assert_eq!(registry.len(), 2);
}

/// How SQLite says it runs `sql`, on this Brain.
fn plan(brain: &dyn RecordReader, sql: &str, params: &[Param<'_>]) -> Vec<String> {
    let explain: &'static str = Box::leak(format!("EXPLAIN QUERY PLAN {sql}").into_boxed_str());
    let mut scope = brain.read_scope(ReadClass::Background).unwrap();
    let mut steps = Vec::new();
    scope
        .query(explain, params, &mut |row| {
            if let Value::Text(step) = row.value(3)? {
                steps.push(String::from_utf8(step.to_vec()).unwrap());
            }
            Ok(Flow::Continue)
        })
        .unwrap();
    steps
}

#[test]
fn every_statement_the_view_runs_searches_by_an_index_and_scans_nothing() {
    let brain_dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "views-plan");
    let brain = Brain::open(&brain_dir).unwrap();
    let cases: [(&str, &[Param<'_>], &str); 4] = [
        (
            RUN_ACTS_SINCE,
            &[Param::Integer(0)],
            // By rowid, or, on a Brain with migration 0003, by `idx_operational_act` and its
            // seq range, sorting only what it finds.
            "INTEGER PRIMARY KEY (rowid>?)|idx_operational_act (act=? AND seq>?)",
        ),
        (
            STARTS_SINCE,
            &[Param::Text("conv-1"), Param::Integer(0)],
            "idx_operational_conversation (conversation=? AND seq>?)",
        ),
        (
            ENDS_ON_SINCE,
            &[Param::Text("inst-1"), Param::Integer(0)],
            "idx_operational_execution (execution=?",
        ),
        (
            ACT_PLACE,
            &[Param::Text("opr-x")],
            "sqlite_autoindex_operational_1 (id=?)",
        ),
    ];
    for (sql, params, index) in cases {
        let steps = plan(&brain, sql, params);
        assert!(
            steps.iter().all(|step| !step.starts_with("SCAN")),
            "{sql}: {steps:#?}"
        );
        assert!(
            steps
                .iter()
                .any(|step| step.starts_with("SEARCH operational USING")
                    && index.split('|').any(|one| step.contains(one))),
            "{sql}: {steps:#?}"
        );
        assert!(
            steps.iter().all(|step| !step.contains("TEMP B-TREE"))
                || steps.iter().any(|step| step.contains("idx_operational_act (act=?")),
            "{sql}: {steps:#?}"
        );
    }
}
