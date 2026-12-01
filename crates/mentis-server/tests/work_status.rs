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
use mentis_server::work_items::{project_json, trunk_status_json};
use serde_json::Value as Json;

const TRANSITIONS: [&str; 24] = [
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
    "owner_followed",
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

/// Every trunk's status (`status`) or whole item (`items`), Rust's beside Python's, with no live
/// feed and with a run observation for every open run (`runtime_of`: going, ended by the runtime
/// either way, not held). Returns how many were compared.
fn same_as_python(dir: &Path, why: &str) -> usize {
    let runtime = dir.with_file_name("runtime.json");
    let path = runtime.to_string_lossy().into_owned();
    side(&["runtime", &dir.to_string_lossy(), &path]);
    let observed: Json = serde_json::from_str(&std::fs::read_to_string(&runtime).unwrap()).unwrap();
    same_as_python_in(dir, why, "status", None)
        + same_as_python_in(dir, why, "items", None)
        + same_as_python_in(dir, why, "status", Some((&path, &observed)))
        + same_as_python_in(dir, why, "items", Some((&path, &observed)))
}

fn same_as_python_in(dir: &Path, why: &str, what: &str, observed: Option<(&str, &Json)>) -> usize {
    let dir_text = dir.to_string_lossy().into_owned();
    let mut asked = vec![what, dir_text.as_str()];
    if let Some((path, _)) = observed {
        asked.extend(["--runtime", path]);
    }
    let runtime = observed.map(|(_, json)| json.clone());
    let said: Json = serde_json::from_str(&side(&asked)).unwrap();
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
        let got = if what == "items" {
            project_json(scope.as_mut(), dir, trunk, viewer.as_deref(), now, runtime.as_ref())
        } else {
            trunk_status_json(scope.as_mut(), dir, trunk, viewer.as_deref(), now, runtime.as_ref())
        };
        match got {
            Ok(rust) => {
                assert_eq!(rust, python, "{why}: {what} {trunk}");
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

/// A copy of R1's master Brain (`brain-copy-master`, or `MENTIS_PLAN_BRAIN`), taken through
/// SQLite's backup API from a read-only connection and migrated to this build's schema, as
/// `door_query_plans` takes it. The fixture is left as it was.
fn real_brain() -> std::path::PathBuf {
    let from = std::env::var_os("MENTIS_PLAN_BRAIN")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| support::fixtures().join("brain-copy-master"));
    let to = Path::new(env!("CARGO_TARGET_TMPDIR")).join("work-status-real");
    let _ = std::fs::remove_dir_all(&to);
    std::fs::create_dir_all(&to).unwrap();
    let done = support::python()
        .arg("-c")
        .arg(
            "import sqlite3, sys, pathlib\n\
             src = sqlite3.connect(pathlib.Path(sys.argv[1]).as_uri() + '?mode=ro', uri=True)\n\
             dst = sqlite3.connect(sys.argv[2])\n\
             src.backup(dst)\n\
             dst.close(); src.close()",
        )
        .arg(from.join(mentis_record::CORPUS_DB))
        .arg(to.join(mentis_record::CORPUS_DB))
        .output()
        .unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    let corpus = from.join("mentis-corpus.json");
    if corpus.is_file() {
        std::fs::copy(&corpus, to.join("mentis-corpus.json")).unwrap();
        let mut perms = std::fs::metadata(to.join("mentis-corpus.json"))
            .unwrap()
            .permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        std::fs::set_permissions(to.join("mentis-corpus.json"), perms).unwrap();
    }
    let done = support::python()
        .arg("-c")
        .arg(
            "import sys\n\
             from mentis.spine import migrations\n\
             if migrations.plan(sys.argv[1]).get('migrations'):\n\
             \x20   migrations.apply(sys.argv[1], allow_breaking=True)",
        )
        .arg(&to)
        .output()
        .unwrap();
    assert!(done.status.success(), "migrating the copy: {}", String::from_utf8_lossy(&done.stderr));
    to
}

/// On the master Brain's copy, a spread of its trunks (every `MENTIS_STATUS_EVERY`th, default 7):
/// each one's status and whole item, Rust's beside Python's. What Rust leaves to Python is counted
/// and listed, never silently.
#[test]
fn on_a_real_brain_a_spread_of_trunks_reads_as_python_reads_them() {
    let dir = real_brain();
    let every: usize = std::env::var("MENTIS_STATUS_EVERY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(7);
    for what in ["status", "items"] {
        let said: Json = serde_json::from_str(&side(&[
            what,
            &dir.to_string_lossy(),
            &every.to_string(),
        ]))
        .unwrap();
        let viewer = said["viewer"].as_str().map(str::to_owned);
        let brain = Brain::open(&dir).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        let (mut same, mut forwarded, mut differ) = (0, Vec::new(), Vec::new());
        for (trunk, python) in said["items"].as_object().unwrap() {
            let python = python.as_str().unwrap();
            let mut scope = brain.read_scope(ReadClass::Background).unwrap();
            let got = if what == "items" {
                project_json(scope.as_mut(), &dir, trunk, viewer.as_deref(), now, None)
            } else {
                trunk_status_json(scope.as_mut(), &dir, trunk, viewer.as_deref(), now, None)
            };
            match got {
                Ok(rust) if rust == python => same += 1,
                Ok(rust) => differ.push(format!("{trunk}
  rust:   {rust}
  python: {python}")),
                Err(why) => forwarded.push(format!("{trunk}: {why}")),
            }
        }
        println!(
            "real Brain {what}: {same} the same, {} forwarded, {} different",
            forwarded.len(),
            differ.len()
        );
        for f in &forwarded {
            println!("  forwarded {f}");
        }
        assert!(differ.is_empty(), "{}", differ.join("
"));
        assert!(same > 50, "a spread of trunks compared");
    }
}
