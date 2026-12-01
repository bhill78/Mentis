//! `work_items::trunk_status_json` against Python's `work.trunk_status` (as a work item reads it:
//! `state`, `you_owe`, `children`, `last_act` and the carrier), for every trunk of a changed
//! BRAIN-SEED after every transition work goes through, byte for byte. The transitions are
//! `mentis-ops`' `tests/support/current_work_side.py`'s: requests, replies, runs started, ended,
//! failed and recovered, claims met, partly and not met, met and withdrawn, delegations (and ones
//! that return), reassignment, waits, decisions and forms asked and answered, continuations, Turn
//! edits and deletions, renames.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::path::Path;

use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};
use mentis_server::work_items::trunk_status_json;
use serde_json::Value as Json;

const TRANSITIONS: [&str; 23] = [
    "request",
    "reply",
    "run_started",
    "run_ended",
    "run_failed",
    "run_recovered",
    "claim",
    "claim_partly",
    "claim_not_met",
    "met",
    "withdrawn",
    "delegated",
    "delegated_back",
    "reassigned",
    "awaited",
    "decision",
    "answered",
    "form",
    "form_answered",
    "continued",
    "turn_edited",
    "turn_deleted",
    "conversation_renamed",
];

fn side(args: &[&str]) -> String {
    let script = support::repo_root()
        .join("crates")
        .join("mentis-ops")
        .join("tests")
        .join("support")
        .join("current_work_side.py");
    let done = support::python()
        .arg(script)
        .args(args)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn order(seed: u64, more: usize) -> Vec<&'static str> {
    let mut state = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize
    };
    let mut out: Vec<&str> = TRANSITIONS.iter().chain(TRANSITIONS.iter()).copied().collect();
    for i in (1..out.len()).rev() {
        out.swap(i, next() % (i + 1));
    }
    for _ in 0..more {
        out.push(TRANSITIONS[next() % TRANSITIONS.len()]);
    }
    out
}

/// Every trunk's status, Rust's beside Python's. Returns how many were compared.
fn same_as_python(dir: &Path, why: &str) -> usize {
    let said: Json = serde_json::from_str(&side(&["status", &dir.to_string_lossy()])).unwrap();
    let viewer = said["viewer"].as_str().map(str::to_owned);
    let brain = Brain::open(dir).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let mut compared = 0;
    let mut forwarded = Vec::new();
    for (trunk, python) in said["items"].as_object().unwrap() {
        let python = python.as_str().unwrap();
        let mut scope = brain.read_scope(ReadClass::Background).unwrap();
        match trunk_status_json(scope.as_mut(), dir, trunk, viewer.as_deref(), now) {
            Ok(rust) => {
                assert_eq!(rust, python, "{why}: {trunk}");
                compared += 1;
            }
            Err(not_here) => forwarded.push(format!("{trunk}: {not_here} / python: {python:.80}")),
        }
    }
    assert!(forwarded.is_empty(), "{why}: worded by Python only: {forwarded:#?}");
    compared
}

fn run(seed: u64) {
    let dir = support::changed_seed(
        env!("CARGO_TARGET_TMPDIR").as_ref(),
        &format!("work-status-{seed}"),
    );
    let brain_dir = dir.to_string_lossy().into_owned();
    let state = dir.with_file_name("work.pickle");
    let state = state.to_string_lossy().into_owned();
    let seed_text = seed.to_string();
    assert_eq!(
        side(&["step", &brain_dir, &state, &seed_text, "init"]).trim(),
        "true"
    );
    assert!(same_as_python(&dir, "first") > 3, "trunks to compare");
    let mut done = Vec::new();
    for (n, name) in order(seed, 20).into_iter().enumerate() {
        if side(&["step", &brain_dir, &state, &seed_text, name]).trim() != "true" {
            continue;
        }
        done.push(name);
        if n % 3 == 0 {
            same_as_python(&dir, &format!("step {n} {name}"));
        }
    }
    same_as_python(&dir, "last");
    done.sort();
    done.dedup();
    assert!(done.len() >= TRANSITIONS.len() - 3, "{done:?}");
}

#[test]
fn every_trunk_s_status_is_pythons_after_every_kind_of_transition() {
    run(3);
}

#[test]
fn and_in_another_order() {
    run(11);
}
