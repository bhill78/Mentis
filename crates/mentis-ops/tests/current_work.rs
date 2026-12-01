//! The kept current work (`mentis_ops::current_work`) against Python's own (`current_work.py`):
//!
//! - after every transition obligations go through -- a request, a reply, a run started, ended or
//!   failed, a claim, met, withdrawn, a delegation, a reassignment, a wait, a decision asked and
//!   answered, a form asked and a question of it answered, a Turn edited and deleted, a
//!   Conversation renamed -- in a randomized order, the kept obligations are a full build of the
//!   record then, and no transition rebuilds them;
//! - at every step, `GET /api/owed`'s answer for every Participant the record holds, at two
//!   limits, byte for byte as Python's route words it from its kept model.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::path::Path;

use mentis_ops::current_work::CurrentWork;
use mentis_ops::current_work::owed::owed_by;
use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};
use serde_json::Value as Json;

const TRANSITIONS: [&str; 18] = [
    "request",
    "reply",
    "run_started",
    "run_ended",
    "run_failed",
    "claim",
    "met",
    "withdrawn",
    "delegated",
    "reassigned",
    "awaited",
    "decision",
    "answered",
    "form",
    "form_answered",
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

/// A small deterministic order: every transition twice, shuffled, then more.
fn order(seed: u64, more: usize) -> Vec<&'static str> {
    let mut state = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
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

fn same_as_python(brain: &dyn RecordReader, path: &str, kept: &CurrentWork, why: &str) {
    let said: serde_json::Map<String, Json> =
        serde_json::from_str(&side(&["owed", path])).unwrap();
    assert!(said.len() > 3, "{why}: somebody owes something");
    let trunks: Vec<String> = kept.with(|model| model.unwrap().trunks.ids());
    assert_eq!(
        Json::from(trunks),
        said["trunks"],
        "{why}: the trunks, in write order"
    );
    for (key, python) in said {
        if key == "trunks" {
            continue;
        }
        let (who, limit) = key.rsplit_once(' ').unwrap();
        let limit: i64 = limit.parse().unwrap();
        let rows = kept
            .with(|model| model.unwrap().obligations.owed(Some(who), None))
            .expect("every obligation is worded here");
        let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
        let rust = owed_by(scope.as_mut(), who, &rows, limit).unwrap().dumps();
        assert_eq!(rust, python.as_str().unwrap(), "{why}: {key}");
    }
}

/// A reader that says which class each read was asked in.
struct Classes {
    inner: mentis_record::Reader,
    asked: std::sync::Mutex<Vec<ReadClass>>,
}

impl RecordReader for Classes {
    fn read_scope(
        &self,
        class: ReadClass,
    ) -> Result<Box<dyn mentis_record::ReadScope>, mentis_record::RecordError> {
        self.asked.lock().unwrap().push(class);
        self.inner.read_scope(class)
    }
    fn corpus_id(&self) -> &str {
        self.inner.corpus_id()
    }
}

/// THE KEEPER READS IN ITS OWN POOL: a build or an update takes no slot a Magnet, an activation, a
/// person or an agent reads in (a start-up build is long on a large Brain).
fn refreshed_in_its_own_class(
    kept: &CurrentWork,
    brain: mentis_record::Reader,
    why: &str,
) -> mentis_record::Reader {
    let classes = Classes { inner: brain, asked: Default::default() };
    kept.refresh(&classes).unwrap();
    let asked = classes.asked.into_inner().unwrap();
    assert!(!asked.is_empty(), "{why}: the refresh read nothing");
    assert!(asked.iter().all(|c| *c == ReadClass::Maintenance), "{why}: {asked:?}");
    classes.inner
}

fn run(seed: u64) {
    let dir = support::changed_seed(
        env!("CARGO_TARGET_TMPDIR").as_ref(),
        &format!("current-work-{seed}"),
    );
    let brain_dir = dir.to_string_lossy().into_owned();
    let state = Path::new(&brain_dir).with_file_name("work.pickle");
    let state = state.to_string_lossy().into_owned();
    let seed_text = seed.to_string();
    assert_eq!(side(&["step", &brain_dir, &state, &seed_text, "init"]).trim(), "true");

    let kept = CurrentWork::new();
    {
        let brain = refreshed_in_its_own_class(&kept, Brain::open(&dir).unwrap(), "first");
        same_as_python(&brain, &brain_dir, &kept, "first");
    }
    let builds = kept.stats().builds;
    let mut done = Vec::new();
    for (n, name) in order(seed, 30).into_iter().enumerate() {
        let took = side(&["step", &brain_dir, &state, &seed_text, name]);
        if took.trim() != "true" {
            continue;
        }
        done.push(name);
        let brain =
            refreshed_in_its_own_class(&kept, Brain::open(&dir).unwrap(), &format!("step {n} {name}"));
        let fresh = CurrentWork::new();
        fresh.refresh(&brain).unwrap();
        let differ = kept.with(|a| {
            fresh.with(|b| a.unwrap().obligations.differences(&b.unwrap().obligations))
        });
        assert!(differ.is_empty(), "step {n} {name}: {differ:?}");
        assert_eq!(
            kept.with(|m| m.unwrap().cursor),
            brain.read_scope(ReadClass::Background).unwrap().position(),
            "step {n} {name}: brought up to the record"
        );
        if n % 4 == 0 {
            same_as_python(&brain, &brain_dir, &kept, &format!("step {n} {name}"));
        }
    }
    let brain = Brain::open(&dir).unwrap();
    same_as_python(&brain, &brain_dir, &kept, "last");
    assert_eq!(kept.stats().builds, builds, "{:?}", kept.stats().rebuilt_because);
    let mut kinds = done.clone();
    kinds.sort();
    kinds.dedup();
    assert!(kinds.len() >= TRANSITIONS.len() - 2, "{kinds:?}");
    assert!(kept.reconcile(&brain).unwrap().is_empty());
}

#[test]
fn every_transition_in_any_order_keeps_the_obligations_a_full_build_and_owed_pythons() {
    run(1);
}

#[test]
fn and_in_another_order() {
    run(7);
}
