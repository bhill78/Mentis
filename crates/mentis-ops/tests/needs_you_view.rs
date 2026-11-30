//! The owner's needs-you working view on a real Brain: Python's own commands record requests of
//! the owner and of others, reassign them both ways, at equal times and out of time order; at
//! every step the view carries what `_read_carriers` says the owner carries, the needs-you answer
//! is the one a view built afresh gives, nothing is read when nothing moved, and every statement
//! the view runs is an indexed search, never a scan of `operational`.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Instant;

use mentis_ops::needs_you::{
    CARRYING_SINCE, EXPECTATIONS_NAMED, NeedsYou, NeedsYouArgs, NeedsYouMode, OwnerAsks,
};
use mentis_ops::working_views::Registry;
use mentis_ops::{ReadClass as OpClass, ReadRequest};
use mentis_record::{Brain, BrainOpener, Flow, Param, ReadClass, RecordReader, Value};
use serde_json::Value as Json;

const PYTHON: &str = r#"
import json, sys
import mentis.api as api
from mentis.spine import migrations
from mentis.conversation.owner import _owner
brain, what = sys.argv[1], sys.argv[2]
if migrations.plan(brain).get("migrations"):
    migrations.apply(brain, allow_breaking=True)
corpus = api.open_corpus(brain)
cv = api.brain(corpus).conversations
owner = _owner(cv)
other = "ent-needs-you-other"
state = brain + "/needs-you-view.json"
try:
    asks = json.load(open(state))
except FileNotFoundError:
    asks = {}
def ask(of):
    return cv.record_act(actor=other, act="expectation-recorded", conversation="conv-ny",
                         about=[of] if of else [])
def assign(exp, to, at=None):
    return cv.record_act(actor=other, act="expectation-assigned", caused_by=exp,
                         about=[to] if to else [], **({"at": at} if at else {}))
step = what.split(":", 1)[1] if what.startswith("write:") else None
if step == "1":
    asks["a"] = ask(owner)
    asks["b"] = ask(other)
    asks["c"] = ask(None)
elif step == "2":
    assign(asks["b"], owner)
    assign(asks["a"], other)
    assign(asks["c"], None)          # names nobody: not a carrier
elif step == "3":
    assign(asks["a"], owner)
    asks["d"] = ask(owner)
    assign(asks["b"], other)
if step:
    json.dump(asks, open(state, "w"))
else:
    rows = cv.history(act="expectation-recorded")
    carried = cv._read_carriers(rows)
    print(json.dumps({"owner": owner,
                      "mine": [r["id"] for r in rows if carried.get(r["id"]) == owner]}))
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

fn needs_you(brain: &dyn RecordReader, views: Arc<Registry<OwnerAsks>>) -> String {
    let answer = mentis_ops::run(
        &NeedsYou,
        brain,
        OpClass::Foreground,
        &ReadRequest {
            args: NeedsYouArgs {
                mode: NeedsYouMode::Items,
                views,
                overlay: mentis_ops::overlay::Overlay::from_decoded_poll_for_server(
                    None, None, None,
                ),
            },
            cursor: None,
            limit: None,
            deadline: Instant::now() + mentis_record::READ_SCOPE_LIMIT,
        },
    );
    // A request with no Turn is Python's to present, and the op says so: compared as said.
    match answer {
        Ok(answer) => answer.rows[0].0.dumps(),
        Err(error) => format!("{error:?}"),
    }
}

#[test]
fn the_view_carries_what_python_says_the_owner_carries_at_every_step() {
    let brain_dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "needs-you-view");
    let views = Arc::new(Registry::<OwnerAsks>::new(4));
    for step in ["1", "2", "3"] {
        python(&brain_dir, &format!("write:{step}"));
        let said: Json = serde_json::from_str(&python(&brain_dir, "read")).unwrap();
        let owner = said["owner"]
            .as_str()
            .expect("the seed names an owner")
            .to_owned();
        let brain = Brain::open(&brain_dir).unwrap();
        let mut scope = brain.read_scope(ReadClass::Background).unwrap();
        let mine = views
            .with(&owner, scope.as_mut(), |view, _| view.mine())
            .unwrap();
        let python_mine: Vec<String> = said["mine"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(mine, python_mine, "step {step}");
        // Nothing moved since: the shared view reads nothing.
        let before = scope.statements();
        views.with(&owner, scope.as_mut(), |_, _| ()).unwrap();
        assert_eq!(scope.statements(), before, "step {step}");
        drop(scope);
        // The answer from the kept view is the answer from a view built afresh.
        assert_eq!(
            needs_you(&brain, views.clone()),
            needs_you(&brain, Arc::new(Registry::new(1))),
            "step {step}"
        );
    }
    assert_eq!(views.len(), 1, "one owner, one view");
}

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
fn every_statement_the_view_runs_searches_by_an_index_and_scans_no_act() {
    let brain_dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "needs-you-plan");
    let brain = Brain::open(&brain_dir).unwrap();
    let cases: [(&str, &[Param<'_>], &str); 2] = [
        (
            CARRYING_SINCE,
            &[Param::Integer(0)],
            // By rowid, or, on a Brain with migration 0003, by `idx_operational_act` and its
            // seq range, sorting only what it finds.
            "INTEGER PRIMARY KEY (rowid>?)|idx_operational_act (act=? AND seq>?)",
        ),
        (
            EXPECTATIONS_NAMED,
            &[Param::Text(r#"["opr-x"]"#)],
            "sqlite_autoindex_operational_1 (id=?)",
        ),
    ];
    for (sql, params, index) in cases {
        let steps = plan(&brain, sql, params);
        assert!(
            steps
                .iter()
                .all(|step| !step.starts_with("SCAN operational")),
            "{sql}: {steps:#?}"
        );
        assert!(
            steps
                .iter()
                .any(|step| step.starts_with("SEARCH operational USING")
                    && index.split('|').any(|one| step.contains(one))),
            "{sql}: {steps:#?}"
        );
    }
}
