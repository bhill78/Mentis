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
use mentis_ops::current_work::CurrentWork;
use mentis_server::git_read::counts;
use mentis_server::work_items::{
    KeptItems, project_json, project_json_deployed, trunk_status_json,
};
use serde_json::Value as Json;

const TRANSITIONS: [&str; 30] = [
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
    "returned_artifact",
    "attached",
    "claimed_results",
    "picked_up",
    "carried",
    "follow_up",
];

fn side(args: &[&str]) -> String {
    side_with(args, &[])
}

/// The side script with these in its environment.
fn side_with(args: &[&str], env: &[(&str, &str)]) -> String {
    let script = support::repo_root()
        .join("crates")
        .join("mentis-ops")
        .join("tests")
        .join("support")
        .join("current_work_side.py");
    let done = support::python()
        .arg(script)
        .args(args)
        .envs(env.iter().copied())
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
        // what Python says its server runs, so work that recorded commits is staged here too
        let deployed = said["deployed"].as_array().map(|d| {
            (
                d[0].as_str().map(str::to_owned),
                d[1].as_str().map(str::to_owned),
            )
        });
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
                project_json_deployed(
                    scope.as_mut(),
                    &dir,
                    trunk,
                    viewer.as_deref(),
                    now,
                    None,
                    deployed.clone(),
                )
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

// -- produced work: the stage from git ----------------------------------------------------------

const GIT_TRANSITIONS: [&str; 5] = [
    "provisioned",
    "committed",
    "verdict",
    "review_delegated",
    "review_ended",
];

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .output()
        .expect("this test makes a repository with git: git must be on PATH");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn commit(dir: &Path, n: usize) -> String {
    let body = "the same paragraph every commit carries, so a repack deltifies them. ".repeat(40);
    // each run of commits its own file (0s main, 10s side, 20s feature...): merges never conflict
    let file = format!("f{}.txt", n / 10);
    std::fs::write(dir.join(&file), format!("{n}\n")).unwrap();
    git(dir, &["add", &file]);
    git(dir, &["commit", "-q", "-m", &format!("change {n}\n\n{body}")]);
    git(dir, &["rev-parse", "HEAD"])
}

/// A repository with `main`, `side` (branched, ahead), a merged feature, packed and loose.
fn repository(at: &Path) -> Vec<String> {
    let _ = std::fs::remove_dir_all(at);
    std::fs::create_dir_all(at).unwrap();
    git(at, &["init", "-q", "-b", "main"]);
    git(at, &["config", "user.email", "t@example.invalid"]);
    git(at, &["config", "user.name", "t"]);
    git(at, &["config", "commit.gpgsign", "false"]);
    let mut shas = Vec::new();
    for n in 0..3 {
        shas.push(commit(at, n));
    }
    git(at, &["checkout", "-q", "-b", "side"]);
    for n in 10..13 {
        shas.push(commit(at, n));
    }
    git(at, &["checkout", "-q", "-b", "feature", &shas[1]]);
    for n in 20..22 {
        shas.push(commit(at, n));
    }
    git(at, &["checkout", "-q", "main"]);
    git(at, &["merge", "-q", "--no-ff", "-m", "merge feature", "feature"]);
    shas.push(git(at, &["rev-parse", "HEAD"]));
    git(at, &["repack", "-a", "-d", "-f", "-q", "--depth=50", "--window=250"]);
    git(at, &["pack-refs", "--all"]);
    for n in 30..32 {
        shas.push(commit(at, n));
    }
    shas
}

/// Every trunk's item, Rust's (knowing what Python says the server runs) beside Python's.
/// Returns (compared, how many were staged from git).
/// Every stage an item reached through git's answers (section 5), across the run.
static STAGES: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

fn items_as_python(dir: &Path, why: &str, env: &[(&str, &str)]) -> (usize, usize) {
    let said: Json =
        serde_json::from_str(&side_with(&["items", &dir.to_string_lossy()], env)).unwrap();
    let viewer = said["viewer"].as_str().map(str::to_owned);
    let deployed = said["deployed"].as_array().map(|d| {
        (
            d[0].as_str().map(str::to_owned),
            d[1].as_str().map(str::to_owned),
        )
    });
    let brain = Brain::open(dir).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let (mut compared, mut staged) = (0, 0);
    let mut forwarded = Vec::new();
    for (trunk, python) in said["items"].as_object().unwrap() {
        let python = python.as_str().unwrap();
        let mut scope = brain.read_scope(ReadClass::Background).unwrap();
        match project_json_deployed(
            scope.as_mut(),
            dir,
            trunk,
            viewer.as_deref(),
            now,
            None,
            deployed.clone(),
        ) {
            Ok(rust) => {
                assert_eq!(rust, python, "{why}: {trunk}");
                compared += 1;
                if rust.contains("\"target\":")
                    || rust.contains("git could not say")
                    || rust.contains("which repository holds them")
                {
                    staged += 1;
                    let item: Json = serde_json::from_str(&rust).unwrap();
                    println!("staged from git: {}", item["stage_words"]);
                    if rust.contains("\"target\":") || rust.contains("git could not say") {
                        STAGES.lock().unwrap().insert(item["stage"].to_string());
                    }
                }
            }
            Err(not_here) => forwarded.push(format!("{trunk}: {not_here} / python: {python:.80}")),
        }
    }
    assert!(forwarded.is_empty(), "{why}: worded by Python only: {forwarded:#?}");
    (compared, staged)
}

fn run_git(seed: u64) {
    let dir = support::changed_seed(
        env!("CARGO_TARGET_TMPDIR").as_ref(),
        &format!("work-stage-git-{seed}"),
    );
    let repo = dir.with_file_name(format!("work-stage-git-{seed}-repo"));
    let shas = repository(&repo);
    let repo_text = repo.to_string_lossy().into_owned();
    // what the server runs: main with the feature merged (not side, nor what comes after), so
    // some work reads deployed and some not
    let env = [
        ("MENTIS_STAGE_REPO", repo_text.as_str()),
        ("MENTIS_STAGE_DEPLOYED", shas[8].as_str()),
    ];
    let brain_dir = dir.to_string_lossy().into_owned();
    let state = dir.with_file_name(format!("work-stage-git-{seed}.pickle"));
    let state = state.to_string_lossy().into_owned();
    let seed_text = seed.to_string();
    assert_eq!(
        side_with(&["step", &brain_dir, &state, &seed_text, "init"], &env).trim(),
        "true"
    );
    // produced work weighted: each git transition ten times beside the work around it twice
    // no decisions or forms here: an owed decision is said before the stage reads git
    let around = [
        "request", "request", "request", "delegated", "delegated_back", "run_started",
        "run_ended", "run_failed", "claim", "met", "withdrawn", "reply", "continued",
    ];
    let mut steps: Vec<&str> = around.iter().chain(around.iter()).copied().collect();
    for _ in 0..10 {
        steps.extend(GIT_TRANSITIONS);
    }
    let mut mix = seed.wrapping_mul(2862933555777941757).wrapping_add(3037000493);
    for i in (1..steps.len()).rev() {
        mix = mix.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        steps.swap(i, (mix >> 33) as usize % (i + 1));
    }
    let (mut compared, mut staged) = (0, 0);
    let half = steps.len() / 2;
    for (n, name) in steps.iter().enumerate() {
        if n == half {
            // GIT MOVES WITH NO WRITE: side merged into main, a new commit on main
            git(&repo, &["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
            commit(&repo, 40 + n);
            let (c, s) = items_as_python(&dir, "after a merge", &env);
            compared += c;
            staged += s;
        }
        if side_with(&["step", &brain_dir, &state, &seed_text, name], &env).trim() != "true" {
            continue;
        }
        if n % 4 == 0 {
            let (c, s) = items_as_python(&dir, &format!("step {n} {name}"), &env);
            compared += c;
            staged += s;
        }
    }
    let (c, s) = items_as_python(&dir, "last", &env);
    compared += c;
    staged += s;
    // and with nothing deployed, and with what's deployed unknown to git
    let none = [("MENTIS_STAGE_REPO", repo_text.as_str()), ("MENTIS_STAGE_DEPLOYED", "")];
    let gone = [
        ("MENTIS_STAGE_REPO", repo_text.as_str()),
        ("MENTIS_STAGE_DEPLOYED", "fedcba9876543210fedcba9876543210fedcba98"),
    ];
    for env in [&none[..], &gone[..]] {
        let (c, s) = items_as_python(&dir, "deployed otherwise", env);
        compared += c;
        staged += s;
    }
    let stages = STAGES.lock().unwrap().clone();
    println!(
        "produced work, seed {seed}: {compared} items compared, {staged} staged from git;          stages reached through git: {stages:?}"
    );
    assert!(staged > 20, "items staged from git: {staged}");
    kept_through_git(&dir, &repo, &shas[8]);
}

/// The kept model's git pass: with the repository unchanged nothing is read again and nothing is
/// projected; moved, the items whose answers differ are projected, and the model is then what a
/// fresh build holds.
fn kept_through_git(dir: &Path, repo: &Path, deployed: &str) {
    let brain = Brain::open(dir).unwrap();
    let items = KeptItems::new(dir.to_path_buf());
    items.set_deployed((Some(deployed.to_owned()), None));
    let kept = CurrentWork::new();
    kept.set_projector(items);
    kept.refresh(&brain).unwrap();
    let asked = kept.with(|m| m.expect("built").items.git().len()) as u64;
    assert!(asked > 0, "items that asked git: {asked}");
    let pass = || {
        let (was, read) = (kept.stats().projected, counts());
        kept.git_overdue();
        kept.refresh(&brain).unwrap();
        let now = counts();
        (
            kept.stats().projected - was,
            (now.objects - read.objects, now.indexes - read.indexes),
        )
    };
    for _ in 0..3 {
        assert_eq!(pass(), (0, (0, 0)), "an idle pass with an unchanged repository");
    }
    let mut moved = 0;
    for step in 0..2 {
        if step == 0 {
            commit(repo, 60);
        } else {
            // work not yet in main arrives there: items' stages move with no write
            git(repo, &["merge", "-q", "--no-ff", "-X", "theirs", "-m", "side again", "side"]);
            commit(repo, 61);
        }
        let (projected, _) = pass();
        assert!(projected > 0 && projected <= asked, "{projected} of {asked}");
        moved += projected;
        assert_eq!(pass(), (0, (0, 0)), "and then at rest");
        kept.git_overdue();
        assert_eq!(kept.reconcile(&brain).unwrap(), Vec::<String>::new(), "step {step}");
    }
    println!("git passes projected {moved} items; {asked} asked git");
}

#[test]
fn produced_work_is_staged_from_git_as_python_stages_it() {
    run_git(5);
    run_git(8);
    let stages = STAGES.lock().unwrap().clone();
    assert!(stages.len() >= 4, "stages read from git: {stages:?}");
}
