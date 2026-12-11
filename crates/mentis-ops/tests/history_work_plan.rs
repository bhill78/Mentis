//! `history work=` reads a line of work at a cost that follows the work, never the Brain: every
//! step of its statement is driven from the work (review N3 of Caretaker C2). The plan is printed
//! (`-- --nocapture`) for the evidence.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use mentis_ops::history::OF_WORK;
use mentis_record::{Brain, BrainOpener, Flow, Param, ReadClass, RecordReader, Value};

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
fn work_plan_is_scoped_by_the_work() {
    let dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "work-plan");
    let brain = Brain::open(&dir).unwrap();
    let steps = plan(&brain, OF_WORK, &[Param::Text("opr-x")]);
    for step in &steps {
        println!("{step}");
    }
    // Only the work's own temporary results are scanned; the record is only ever searched, by
    // id, `caused_by` or execution -- never by act kind across the whole Brain.
    for step in &steps {
        assert!(!step.starts_with("SCAN operational"), "{steps:#?}");
        assert!(!step.contains("idx_operational_act"), "{steps:#?}");
    }
    for index in [
        "idx_operational_caused_by (caused_by=?)",
        "idx_operational_execution (execution=?)",
    ] {
        assert!(steps.iter().any(|s| s.contains(index)), "{index}: {steps:#?}");
    }
}

#[test]
fn launches_plan_is_scoped_by_the_page_s_executions() {
    // `provenance` (D2): how each execution on the page was started, read by execution only.
    let dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "launches-plan");
    let brain = Brain::open(&dir).unwrap();
    let steps = plan(
        &brain,
        mentis_ops::history::LAUNCHES,
        &[Param::Text("[\"exe-1\", \"exe-2\"]")],
    );
    for step in &steps {
        println!("{step}");
    }
    for step in &steps {
        assert!(!step.starts_with("SCAN operational"), "{steps:#?}");
        assert!(!step.contains("idx_operational_act"), "{steps:#?}");
    }
    assert!(
        steps.iter().any(|s| s.contains("idx_operational_execution (execution=?)")),
        "{steps:#?}"
    );
}
