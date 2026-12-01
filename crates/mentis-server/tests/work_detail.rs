//! `GET /api/work/<id>` (the owner's drawer) from the kept current work, beside Python's route
//! (`work_overview.detail` then `result_destinations.detail`): for every trunk of a Brain moved
//! through the work transitions (and Workflows named, changed, placed and delegated under), at
//! several points in its record, byte for byte; Python's where it is said to be.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use mentis_ops::current_work::CurrentWork;
use mentis_record::{Brain, BrainOpener};
use mentis_server::work_items::KeptItems;
use serde_json::Value as Json;

const STEPS: [&str; 24] = [
    "request",
    "reply",
    "run_started",
    "run_ended",
    "run_failed",
    "claim",
    "met",
    "delegated",
    "reassigned",
    "awaited",
    "decision",
    "answered",
    "form",
    "continued",
    "returned_artifact",
    "attached",
    "claimed_results",
    "follow_up",
    "wf_named",
    "wf_changed",
    "wf_placed",
    "wf_delegated",
    "wf_named",
    "wf_delegated",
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
    let mut out: Vec<&str> = STEPS.iter().chain(STEPS.iter()).copied().collect();
    for i in (1..out.len()).rev() {
        out.swap(i, next() % (i + 1));
    }
    for _ in 0..more {
        out.push(STEPS[next() % STEPS.len()]);
    }
    out
}

fn timeless(body: &str) -> String {
    let key = "\"availability_checked_at\": \"";
    let mut out = String::new();
    let mut rest = body;
    while let Some(at) = rest.find(key) {
        out.push_str(&rest[..at + key.len()]);
        rest = &rest[at + key.len()..];
        rest = &rest[rest.find('"').unwrap_or(0)..];
        out.push_str("WHEN");
    }
    out.push_str(rest);
    out
}

/// Every trunk's drawer, Python's beside the kept model's. Returns (compared, forwarded, with a
/// Workflow's progress, with a change in its history).
fn drawers_are_pythons(dir: &std::path::Path, kept: &CurrentWork, why: &str) -> (usize, usize, usize, usize) {
    let said: serde_json::Map<String, Json> =
        serde_json::from_str(&side(&["detail", &dir.to_string_lossy()])).unwrap();
    let brain = Brain::open(dir).unwrap();
    let (mut compared, mut forwarded, mut progress, mut changed) = (0, 0, 0, 0);
    for (asked, python) in said {
        let python = python.as_str().unwrap();
        let (id, query) = asked.split_once('?').unwrap();
        match mentis_server::handlers::work::detail_json(&brain, kept, dir, id, query) {
            Some(rust) => {
                let (a, b) = (timeless(&rust), timeless(python));
                if a != b {
                    let at = a.bytes().zip(b.bytes()).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
                    let from = at.saturating_sub(200);
                    panic!(
                        "{why}: /api/work/{asked} differs at {at}\n rust:   {}\n python: {}",
                        &a[from..(at + 300).min(a.len())],
                        &b[from..(at + 300).min(b.len())]
                    );
                }
                compared += 1;
                if python.contains("\"activities\": [{") {
                    progress += 1;
                }
                if python.contains("\"kind\": \"changed\"") {
                    changed += 1;
                }
            }
            None => {
                forwarded += 1;
                let moving = !kept.observes()
                    && kept.with(|m| m.unwrap().items.get(id).is_some_and(|p| p.moves));
                assert!(moving, "{why}: /api/work/{asked} forwarded: {python:.300}");
            }
        }
    }
    println!("  {why}: {compared} drawers compared, {forwarded} forwarded");
    (compared, forwarded, progress, changed)
}

fn run(seed: u64) {
    let dir = support::changed_seed(
        env!("CARGO_TARGET_TMPDIR").as_ref(),
        &format!("work-detail-{seed}"),
    );
    let brain_dir = dir.to_string_lossy().into_owned();
    let state = dir.with_file_name("work.pickle");
    let state = state.to_string_lossy().into_owned();
    let seed_text = seed.to_string();
    assert_eq!(
        side(&["step", &brain_dir, &state, &seed_text, "init"]).trim(),
        "true"
    );
    let kept = CurrentWork::new();
    kept.set_projector(KeptItems::new(dir.clone()));
    {
        let brain = Brain::open(&dir).unwrap();
        kept.refresh(&brain).unwrap();
    }
    let (mut compared, mut progress, mut changed) = (0, 0, 0);
    let mut done = Vec::new();
    for (n, name) in order(seed, 12).into_iter().enumerate() {
        if side(&["step", &brain_dir, &state, &seed_text, name]).trim() != "true" {
            continue;
        }
        done.push(name);
        if n % 8 == 0 {
            let brain = Brain::open(&dir).unwrap();
            kept.refresh(&brain).unwrap();
            let (c, _, p, ch) = drawers_are_pythons(&dir, &kept, &format!("step {n} {name}"));
            compared += c;
            progress += p;
            changed += ch;
        }
    }
    let brain = Brain::open(&dir).unwrap();
    kept.refresh(&brain).unwrap();
    let (c, _, p, ch) = drawers_are_pythons(&dir, &kept, "last");
    compared += c;
    progress += p;
    changed += ch;
    println!("seed {seed}: {compared} drawers compared, {progress} with Workflow activities, {changed} with a change");
    assert!(compared > 20, "drawers compared: {compared}");
    assert!(progress > 0, "drawers with a Workflow's activities compared: {progress}");
    assert!(changed > 0, "drawers with a Workflow change compared: {changed}");
    for name in ["wf_named", "wf_changed", "wf_delegated"] {
        assert!(done.contains(&name), "{name} never took: {done:?}");
    }
}

#[test]
fn the_drawer_is_pythons_over_seeded_work() {
    run(1);
    run(2);
}

#[test]
fn a_result_cursor_and_another_viewer_are_pythons() {
    let dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "work-detail-seams");
    let brain_dir = dir.to_string_lossy().into_owned();
    let state = dir.with_file_name("work.pickle");
    let state = state.to_string_lossy().into_owned();
    assert_eq!(side(&["step", &brain_dir, &state, "5", "init"]).trim(), "true");
    let kept = CurrentWork::new();
    kept.set_projector(KeptItems::new(dir.clone()));
    let brain = Brain::open(&dir).unwrap();
    kept.refresh(&brain).unwrap();
    let id = kept.with(|m| m.unwrap().trunks.ids().remove(0));
    let drawer = |query: &str| mentis_server::handlers::work::detail_json(&brain, &kept, &dir, &id, query);
    assert!(drawer("").is_some(), "the plain drawer is answered here");
    for seam in [
        "results_before=x",
        "result_group=r",
        "items_after=x&result_group=r",
        "viewer=ent-somebody-else",
    ] {
        assert!(drawer(seam).is_none(), "{seam} is Python's");
    }
    assert!(
        mentis_server::handlers::work::detail_json(&brain, &kept, &dir, "opr-not-a-trunk", "").is_none(),
        "not a trunk is Python's 404"
    );
}

#[test]
fn the_drawer_costs_the_same_over_tenfold_unrelated_history() {
    use std::time::{Duration, Instant};
    let dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "work-detail-tenfold");
    let brain_dir = dir.to_string_lossy().into_owned();
    let state = dir.with_file_name("work.pickle");
    let state = state.to_string_lossy().into_owned();
    assert_eq!(side(&["step", &brain_dir, &state, "7", "init"]).trim(), "true");
    for name in order(7, 0).into_iter().take(30) {
        side(&["step", &brain_dir, &state, "7", name]);
    }
    let kept = CurrentWork::new();
    kept.set_projector(KeptItems::new(dir.clone()));
    kept.refresh(&Brain::open(&dir).unwrap()).unwrap();
    let ids: Vec<String> = kept.with(|m| m.unwrap().trunks.ids());
    assert!(ids.len() >= 3, "trunks: {}", ids.len());
    let run = |kept: &CurrentWork| {
        let brain = Brain::open(&dir).unwrap();
        let mut best = Duration::MAX;
        let mut answers = Vec::new();
        for _ in 0..5 {
            let started = Instant::now();
            let got: Vec<Option<String>> = ids
                .iter()
                .map(|id| mentis_server::handlers::work::detail_json(&brain, kept, &dir, id, "").map(|b| timeless(&b)))
                .collect();
            best = best.min(started.elapsed());
            answers = got;
        }
        (answers, best)
    };
    let (before, small) = run(&kept);
    assert!(before.iter().filter(|a| a.is_some()).count() >= 2, "drawers answered natively");
    let grown: Json = serde_json::from_str(&side(&["grow", &brain_dir, "2000"])).unwrap();
    assert_eq!(grown["turns"], 2000);
    kept.refresh(&Brain::open(&dir).unwrap()).unwrap();
    let (after, large) = run(&kept);
    assert_eq!(after, before, "unrelated history cannot change a drawer");
    eprintln!("drawers ({}) over +2000 unrelated Turns: {small:?} -> {large:?}", ids.len());
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}
