//! What `/api/working`'s rows read of each run's request, against Python's own on a Brain Python
//! writes: at every step, for every request, Rust's answer is Python's, byte for byte as JSON, and
//! every statement it runs is an indexed search.
//!
//! - `delegated_from` (`runs._delegated_from_record`, `work._delegation_of`): a delegation under
//!   the request that caused it, a newer one under a request that picked it up, a delegator with an
//!   alias and one without, an act about something else, and requests never delegated.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use mentis_ops::working::{ACT_BY_ID, ACTS_CAUSED_BY, delegated_from};
use mentis_record::{Brain, BrainOpener, Flow, Param, ReadClass, RecordReader, Value};
use serde_json::Value as Json;

const PYTHON: &str = r#"
import json, sys
import mentis.api as api
from mentis.spine import migrations
from mentis.operational.runs import _delegated_from_record
brain, what = sys.argv[1], sys.argv[2]
if migrations.plan(brain).get("migrations"):
    migrations.apply(brain, allow_breaking=True)
corpus = api.open_corpus(brain)
cv = api.brain(corpus).conversations
state = brain + "/rows-ids.json"
try:
    ids = json.load(open(state))
except FileNotFoundError:
    ids = {}
def act(name, **kw):
    ids[name] = cv.record_act(conversation="conv-1", **kw)
step = what.split(":", 1)[1] if what.startswith("write:") else None
if step == "1":
    ids["owner"] = cv.create_participant("@Owner", about="the owner")
    ids["lead"] = cv.create_participant("@Lead", about="an agent")
    act("A", actor=ids["owner"], act="expectation-recorded", detail={"expects": "work"})
    act("B", actor=ids["lead"], act="expectation-recorded", caused_by=ids["A"],
        detail={"returns_to": ids["A"]})
    act("N", actor=ids["owner"], act="expectation-recorded", detail={})
    act("D1", actor=ids["lead"], act="work-delegated", caused_by=ids["A"], about=[ids["B"]])
elif step == "2":
    act("C", actor=ids["owner"], act="expectation-recorded", detail={})
    act("P", actor=ids["owner"], act="expectation-assigned", caused_by=ids["B"],
        detail={"picked_up_under": ids["C"]})
    act("D2", actor="ent-raw-actor", act="work-delegated", caused_by=ids["C"],
        about=["something-else", ids["B"]])
elif step == "3":
    # newer, but about another request: changes nothing for B
    act("D3", actor=ids["lead"], act="work-delegated", caused_by=ids["A"], about=[ids["N"]])
    # an assignment naming no pick-up, and one naming the same request again
    act("P2", actor=ids["owner"], act="expectation-assigned", caused_by=ids["B"], detail={})
    act("P3", actor=ids["owner"], act="expectation-assigned", caused_by=ids["B"],
        detail={"picked_up_under": ids["C"]})
if step:
    json.dump(ids, open(state, "w"))
else:
    names = [n for n in ("A", "B", "C", "N") if n in ids] + ["missing"]
    print(json.dumps({n: [ids.get(n, "opr-missing"),
                          _delegated_from_record(cv, ids.get(n, "opr-missing"))]
                      for n in names}))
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

#[test]
fn delegated_from_says_what_python_says_at_every_step() {
    let brain_dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "rows-delegated");
    for step in ["1", "2", "3"] {
        python(&brain_dir, &format!("write:{step}"));
        let said: Json = serde_json::from_str(&python(&brain_dir, "read")).unwrap();
        let brain = Brain::open(&brain_dir).unwrap();
        for (name, pair) in said.as_object().unwrap() {
            let id = pair[0].as_str().unwrap();
            let mut scope = brain.read_scope(ReadClass::Background).unwrap();
            let ours = delegated_from(scope.as_mut(), Some(id)).unwrap();
            let ours: Json = match ours {
                Some(py) => serde_json::from_str(&py.dumps()).unwrap(),
                None => Json::Null,
            };
            assert_eq!(ours, pair[1], "step {step}, request {name}");
        }
        if step == "2" {
            // the pick-up's delegation is newer than the one under the cause, and its actor has
            // no alias: named by its id
            assert_eq!(said["B"][1]["by"], "ent-raw-actor");
            assert_eq!(said["B"][1]["by_name"], "ent-raw-actor");
        }
        if step == "1" {
            assert_eq!(said["B"][1]["by_name"], "Lead", "the leading @ goes");
        }
    }
    let mut scope = Brain::open(&brain_dir)
        .unwrap()
        .read_scope(ReadClass::Background)
        .unwrap();
    assert_eq!(
        delegated_from(scope.as_mut(), None).unwrap().map(|_| ()),
        None
    );
    assert_eq!(
        delegated_from(scope.as_mut(), Some(""))
            .unwrap()
            .map(|_| ()),
        None
    );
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
fn every_statement_a_row_reads_its_request_by_searches_an_index() {
    let brain_dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "rows-plan");
    let brain = Brain::open(&brain_dir).unwrap();
    for (sql, index) in [
        (ACT_BY_ID, "sqlite_autoindex_operational_1 (id=?)"),
        (ACTS_CAUSED_BY, "idx_operational_caused_by (caused_by=?)"),
    ] {
        let steps = plan(&brain, sql, &[Param::Text("opr-x")]);
        assert!(
            steps.iter().all(|step| !step.starts_with("SCAN")),
            "{sql}: {steps:#?}"
        );
        assert!(
            steps
                .iter()
                .any(|step| step.starts_with("SEARCH operational USING") && step.contains(index)),
            "{sql}: {steps:#?}"
        );
    }
}
