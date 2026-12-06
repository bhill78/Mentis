//! A findings decision (a reconsideration) its asker withdrew is closed, natively as in Python.
//!
//! DAY-TO-DAY 2026-12-06: `withdraw_decision` closes a question with a lapse by its asker, and a
//! reconsideration's `response_present` ignored that lapse, so Needs You kept counting a question
//! the list (which skips lapsed asks) no longer showed. The asker's own lapse closes it -- as
//! lapsed, answering nothing -- and anybody else's does not. Each native state matches Python's,
//! and the native Needs You page holds exactly what Python's does.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use mentis_ops::expectation_states::{ExpectationStates, ExpectationStatesArgs};
use mentis_ops::needs_you::{NeedsYou, NeedsYouArgs, NeedsYouMode};
use mentis_ops::working_views::Registry;
use mentis_ops::{OpError, ReadClass, ReadRequest};
use mentis_record::{Brain, BrainOpener};
use serde_json::Value;

const PYTHON: &str = r###"
import json, sys
from types import SimpleNamespace
import mentis.api as api
from mentis.conversation import text
from mentis.conversation.owner import _owner
from mentis.fluid import home

corpus = api.open_corpus(sys.argv[1])
cv = api.brain(corpus).conversations
owner = _owner(cv)
asker = cv.resolve_participant("@caretaker", about="asks the owner about findings")
other = cv.resolve_participant("@bystander", about="did not ask")
cid = cv.open_conversation("Findings")
for who in (owner, asker, other):
    cv.join(who, cid)
first = cv.say(cid, owner, [text("Do the work.")])
work = cv.expect(first, of=asker, kind="result", by=owner, conversation=cid)

def findings_decision(n):
    post = cv.say(cid, asker, [text("Finished. %d things found along the way." % n)])
    return cv.expect(post, of=owner, kind="decision", by=asker, conversation=cid, caused_by=work,
                     because="what to do with work found along the way",
                     detail={"question": "What should happen to them?",
                             "options": [{"label": "Keep all deferred",
                                          "consequence": "nothing runs"}],
                             "reconsideration": {"findings": ["opr-f%d" % n],
                                                 "originating_turn": first}})

def lapse(q, by):
    a = cv._act(q)
    cv.record_act(actor=by, act="expectation-met", conversation=cid, turn=a["turn"], caused_by=q,
                  because="taken back",
                  detail={"lapsed": {"reason": "withdrawn-by-asker", "by": by,
                                     "superseded_by": []}})

by_asker, by_other, untouched = findings_decision(1), findings_decision(2), findings_decision(3)
lapse(by_asker, asker)
lapse(by_other, other)
ids = [by_asker, by_other, untouched]
states = {i: cv.expectation_state(i) for i in ids}
st = SimpleNamespace(corpus=corpus, cv=cv)
page = home.needs_you(st, before=None, limit=30, at="CURSOR")
corpus.close()
print(json.dumps({"ids": ids,
                  "present": {i: s["response_present"] for i, s in states.items()},
                  "lapsed": {i: s["lapsed"] is not None for i, s in states.items()},
                  "page": page["items"], "total": page["total"]}))
"###;

fn world() -> &'static (std::path::PathBuf, Value) {
    static WORLD: OnceLock<(std::path::PathBuf, Value)> = OnceLock::new();
    WORLD.get_or_init(|| {
        let root =
            support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "findings-withdrawn");
        let done = support::python()
            .arg("-c")
            .arg(PYTHON)
            .arg(&root)
            .output()
            .expect("Python starts");
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        (root, serde_json::from_slice(&done.stdout).unwrap())
    })
}

fn request<A>(args: A) -> ReadRequest<A> {
    ReadRequest {
        args,
        cursor: None,
        limit: Some(30),
        deadline: Instant::now() + Duration::from_secs(30),
    }
}

#[test]
fn python_closes_only_the_findings_decision_its_asker_withdrew() {
    let (_, said) = world();
    let ids: Vec<String> = serde_json::from_value(said["ids"].clone()).unwrap();
    assert_eq!(said["present"][&ids[0]], true, "the asker's lapse closes it");
    assert_eq!(said["lapsed"][&ids[0]], true, "closed as lapsed, not answered");
    assert_eq!(said["present"][&ids[1]], false, "a bystander's lapse does not");
    assert_eq!(said["present"][&ids[2]], false);
    let page: Vec<String> = serde_json::from_value(said["page"].clone()).unwrap();
    assert!(!page.contains(&ids[0]), "{page:?}");
    assert!(page.contains(&ids[1]) && page.contains(&ids[2]), "{page:?}");
    assert_eq!(said["total"], 2);
}

#[test]
fn native_states_and_needs_you_page_agree_with_python() {
    let (root, said) = world();
    let ids: Vec<String> = serde_json::from_value(said["ids"].clone()).unwrap();
    let reader = Brain::open(root).unwrap();
    let got = mentis_ops::run(
        &ExpectationStates,
        &reader,
        ReadClass::Foreground,
        &request(ExpectationStatesArgs { ids: ids.clone() }),
    )
    .unwrap_or_else(|e| panic!("reconsideration states are answered natively: {e:?}"));
    for row in &got.rows {
        assert_eq!(
            Value::Bool(row.response_present),
            said["present"][&row.expectation],
            "response_present of {}",
            row.expectation
        );
    }
    assert_eq!(got.rows.len(), 3);

    let page = mentis_ops::run(
        &NeedsYou,
        &reader,
        ReadClass::Foreground,
        &request(NeedsYouArgs {
            mode: NeedsYouMode::Page { before: None },
            views: Arc::new(Registry::new(1)),
            overlay: mentis_ops::overlay::Overlay::default(),
        }),
    );
    match page {
        Ok(mut answer) => {
            let value = answer.rows.pop().unwrap().0;
            let items: Value = serde_json::from_str(&value.dumps()).unwrap();
            assert_eq!(items["items"], said["page"], "native Needs You page");
            assert_eq!(items["total"], said["total"]);
        }
        // A page the native read declines is Python's to answer, and Python's is checked above.
        Err(OpError::NotOwned { .. }) => {}
        Err(other) => panic!("{other:?}"),
    }
}
