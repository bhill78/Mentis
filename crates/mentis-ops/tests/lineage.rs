//! A Work's lineage totals (`mentis_ops::lineage`) beside Python's `operational.lineage`, byte
//! for byte, for every request of a lineage holding each shape the totals read
//! (`support/lineage_side.py seed`); then, after ten times as much unrelated history is grown
//! beside it, the same answers in the same number of statements: what a lineage costs follows
//! the lineage, never the record.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::path::Path;

use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};
use serde_json::Value;

fn side(args: &[&str]) -> String {
    let script = support::repo_root()
        .join("crates")
        .join("mentis-ops")
        .join("tests")
        .join("support")
        .join("lineage_side.py");
    let done = support::python().arg(script).args(args).output().expect("Python starts");
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8(done.stdout).unwrap()
}

fn python_answers(dir: &Path, ids_file: &Path) -> BTreeMap<String, String> {
    serde_json::from_str(&side(&["answer", &dir.to_string_lossy(), &ids_file.to_string_lossy()]))
        .unwrap()
}

/// (Rust's answer, the statements it took).
fn rust_answer(brain: &dyn RecordReader, id: &str) -> (String, u32) {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let got = mentis_ops::lineage::lineage(scope.as_mut(), id).unwrap();
    let statements = scope.statements() - before;
    (got.map_or_else(|| "null".to_owned(), |p| p.dumps()), statements)
}

fn compare(dir: &Path, ids: &BTreeMap<String, String>, ids_file: &Path, why: &str) -> BTreeMap<String, u32> {
    let python = python_answers(dir, ids_file);
    let brain = Brain::open(dir).unwrap();
    let mut cost = BTreeMap::new();
    for (name, id) in ids {
        let (rust, statements) = rust_answer(&brain, id);
        let py = &python[name];
        if &rust != py {
            let at = rust.bytes().zip(py.bytes()).position(|(a, b)| a != b).unwrap_or(0);
            let from = at.saturating_sub(200);
            panic!(
                "{why}: lineage of {name} ({id}) differs at {at}\n rust:   {}\n python: {}",
                &rust[from..(at + 300).min(rust.len())],
                &py[from..(at + 300).min(py.len())]
            );
        }
        cost.insert(name.clone(), statements);
    }
    cost
}

#[test]
fn lineage_totals_are_pythons_and_do_not_grow_with_unrelated_history() {
    let dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "lineage");
    let ids: BTreeMap<String, String> =
        serde_json::from_str(&side(&["seed", &dir.to_string_lossy()])).unwrap();
    let ids_file = dir.with_file_name("ids.json");
    std::fs::write(&ids_file, serde_json::to_string(&ids).unwrap()).unwrap();

    let before_cost = compare(&dir, &ids, &ids_file, "seeded");
    let before = python_answers(&dir, &ids_file);
    let work: Value = serde_json::from_str(&before["work"]).unwrap();
    // the shapes the seed meant to reach, reached
    assert_eq!(work["requests"]["total"], 7, "{work}");
    assert_eq!(work["corrective_cycles"], 2);
    assert_eq!(work["runs"]["open"], 1);
    assert_eq!(work["coverage"]["main_loop_only"], 1);
    assert_eq!(work["cost"].as_array().unwrap().len(), 3);
    assert_eq!(work["tokens"]["total"], Value::Null, "a bool is no count");
    assert_eq!(before["not_a_request"], "null");
    assert_eq!(
        serde_json::from_str::<Value>(&before["alone"]).unwrap()["requests"]["total"],
        1
    );

    // ten times the lineage's requests, unrelated, beside it
    let grown: Value = serde_json::from_str(&side(&["grow", &dir.to_string_lossy(), "70"])).unwrap();
    assert_eq!(grown["grown"], 70);
    let after_cost = compare(&dir, &ids, &ids_file, "tenfold");
    let after = python_answers(&dir, &ids_file);
    assert_eq!(before, after, "unrelated history cannot change a lineage");
    assert_eq!(before_cost, after_cost, "statements per lineage: {before_cost:?} -> {after_cost:?}");
    println!("statements per lineage: {before_cost:?}");
}
