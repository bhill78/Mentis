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

struct SideWorker {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl SideWorker {
    fn start() -> Self {
        let script = support::repo_root()
            .join("crates")
            .join("mentis-ops")
            .join("tests")
            .join("support")
            .join("current_work_side.py");
        let mut child = support::python()
            .arg(script)
            .arg("serve")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("Python side worker starts");
        let stdin = child.stdin.take().unwrap();
        let stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        Self { child, stdin, stdout }
    }

    fn call(&mut self, args: &[&str], env: &[(&str, &str)]) -> String {
        use std::io::{BufRead as _, Write as _};
        let req = serde_json::json!({
            "args": args,
            "env": env,
        });
        writeln!(self.stdin, "{req}").expect("side worker stdin write");
        self.stdin.flush().expect("side worker stdin flush");
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).expect("side worker stdout read");
        assert!(read > 0, "Python side worker exited unexpectedly");
        let resp: Json = serde_json::from_str(&line).expect("side worker JSON response");
        assert_eq!(
            resp["ok"],
            true,
            "Python side worker error: {}",
            resp["error"].as_str().unwrap_or_default()
        );
        resp["stdout"].as_str().unwrap().to_owned()
    }
}

impl Drop for SideWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

thread_local! {
    static SIDE_WORKER: std::cell::RefCell<Option<SideWorker>> = const { std::cell::RefCell::new(None) };
}

fn side(args: &[&str]) -> String {
    side_with(args, &[])
}

/// The side script with these in its environment, served by a persistent per-thread Python worker.
fn side_with(args: &[&str], env: &[(&str, &str)]) -> String {
    SIDE_WORKER.with(|cell| {
        let mut guard = cell.borrow_mut();
        if guard.is_none() {
            *guard = Some(SideWorker::start());
        }
        guard.as_mut().unwrap().call(args, env)
    })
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

/// A copy of R1's master Brain (`brain-copy-master`, or `MENTIS_PLAN_BRAIN`), prepared once in the
/// shared prepared-Brain cache and checked out into an isolated scratch directory for this test.
fn real_brain() -> std::path::PathBuf {
    let from = std::env::var_os("MENTIS_PLAN_BRAIN")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| support::fixtures().join("brain-copy-master"));
    let to = Path::new(env!("CARGO_TARGET_TMPDIR")).join("work-status-real");
    let helper = support::repo_root()
        .join("crates")
        .join("mentis-record")
        .join("tests")
        .join("support")
        .join("prepared_brain.py");
    let done = support::python()
        .env("CARGO_TARGET_TMPDIR", env!("CARGO_TARGET_TMPDIR"))
        .arg(helper)
        .arg("database")
        .arg(&from)
        .arg(&to)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "preparing the Brain copy: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    to
}

/// Guards `git_read::counts()` assertions in `kept_through_git` against concurrent
/// `project_json_deployed` calls in sibling test threads (which read git objects and increment the
/// process-wide `git_read::counts()` counter).
static GIT_COUNTS_QUIET: std::sync::RwLock<()> = std::sync::RwLock::new(());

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
    std::thread::scope(|s| {
        for what in ["status", "items"] {
            let dir = &dir;
            s.spawn(move || {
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
                let _git_shared = (what == "items").then(|| GIT_COUNTS_QUIET.read().unwrap());
                let brain = Brain::open(dir).unwrap();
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
                            dir,
                            trunk,
                            viewer.as_deref(),
                            now,
                            None,
                            deployed.clone(),
                        )
                    } else {
                        trunk_status_json(scope.as_mut(), dir, trunk, viewer.as_deref(), now, None)
                    };
                    match got {
                        Ok(rust) if rust == python => same += 1,
                        Ok(rust) => differ.push(format!(
                            "{trunk}\n  rust:   {rust}\n  python: {python}"
                        )),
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
                assert!(differ.is_empty(), "{}", differ.join("\n"));
                assert!(same > 50, "a spread of trunks compared");
            });
        }
    });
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
    let _git_shared = GIT_COUNTS_QUIET.read().unwrap();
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
    let _git_exclusive = GIT_COUNTS_QUIET.write().unwrap();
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
        // every branch work may be measured against moves, with no write to the record
        for (branch, n) in [("side", 60 + 20 * step), ("main", 70 + 20 * step)] {
            git(repo, &["checkout", "-q", branch]);
            commit(repo, n);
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

fn clear_readonly(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            clear_readonly(&p);
        } else if let Ok(meta) = std::fs::metadata(&p) {
            let mut perms = meta.permissions();
            if perms.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                let _ = std::fs::set_permissions(&p, perms);
            }
        }
    }
}

/// Seeded repositories exercising every case `work_stage` previously forwarded via
/// `Answer::Unsure`: shallow clones, detached HEADs, octopus/diamond merges, missing ancestor
/// objects (linear & merge), missing tips, grafts, replace refs, alternates, bare repos,
/// subdirectories, non-git folders, and revision-expression integration targets (`main~1`,
/// `HEAD^`, `HEAD`, abbreviated sha, reflog). Every trunk is staged natively by Rust and compared
/// byte-for-byte against Python's `work_overview.project` with zero forwards.
#[test]
fn staged_work_matches_python_across_shallow_detached_merge_and_missing_repos() {
    let dir = support::changed_seed(
        env!("CARGO_TARGET_TMPDIR").as_ref(),
        "work-stage-git-edge",
    );
    let root = dir.with_file_name("work-stage-git-edge-repos");
    if root.exists() {
        clear_readonly(&root);
        let _ = std::fs::remove_dir_all(&root);
    }
    std::fs::create_dir_all(&root).unwrap();

    // 1. Main repository with linear commits, 2-parent merge, and 3-parent octopus merge.
    let main_repo = root.join("main");
    std::fs::create_dir_all(&main_repo).unwrap();
    git(&main_repo, &["init", "-q", "-b", "main"]);
    git(&main_repo, &["config", "user.email", "t@example.invalid"]);
    git(&main_repo, &["config", "user.name", "t"]);
    git(&main_repo, &["config", "commit.gpgsign", "false"]);
    let c0 = commit(&main_repo, 0);
    let c1 = commit(&main_repo, 1);
    let c2 = commit(&main_repo, 2);
    let c3 = commit(&main_repo, 3);
    git(&main_repo, &["checkout", "-q", "-b", "b1", &c1]);
    let b1 = commit(&main_repo, 10);
    git(&main_repo, &["checkout", "-q", "-b", "b2", &c1]);
    let b2 = commit(&main_repo, 20);
    git(&main_repo, &["checkout", "-q", "main"]);
    git(&main_repo, &["merge", "-q", "--no-ff", "-m", "octopus", "b1", "b2"]);
    let octo = git(&main_repo, &["rev-parse", "HEAD"]);
    git(&main_repo, &["checkout", "-q", "-b", "unmerged", &c2]);
    let unmerged = commit(&main_repo, 30);
    git(&main_repo, &["checkout", "-q", "main"]);
    let sub_dir = main_repo.join("nested").join("sub");
    std::fs::create_dir_all(&sub_dir).unwrap();

    // 2. Real shallow clone (`--depth 2`), where `c0`/`c1` are genuinely absent on disk.
    let shallow_repo = root.join("shallow");
    let url = format!(
        "file:///{}",
        main_repo
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
    );
    git(&root, &["clone", "-q", "--depth", "2", &url, shallow_repo.to_str().unwrap()]);
    assert!(shallow_repo.join(".git").join("shallow").is_file());

    // 3. Detached HEAD repository (and linked worktree with detached HEAD).
    let detached_repo = root.join("detached");
    git(&root, &["clone", "-q", main_repo.to_str().unwrap(), detached_repo.to_str().unwrap()]);
    git(&detached_repo, &["checkout", "-q", "--detach", &c3]);
    let detached_wt = root.join("detached-wt");
    git(&detached_repo, &["worktree", "add", "-q", "--detach", detached_wt.to_str().unwrap(), &b1]);

    // 4. Repository with a missing ancestor object (`bc2` removed from loose store).
    let missing_repo = root.join("missing");
    std::fs::create_dir_all(&missing_repo).unwrap();
    git(&missing_repo, &["init", "-q", "-b", "main"]);
    git(&missing_repo, &["config", "user.email", "t@example.invalid"]);
    git(&missing_repo, &["config", "user.name", "t"]);
    git(&missing_repo, &["config", "commit.gpgsign", "false"]);
    let bc0 = commit(&missing_repo, 0);
    let bc1 = commit(&missing_repo, 1);
    let bc2 = commit(&missing_repo, 2);
    let bc3 = commit(&missing_repo, 3);
    git(&missing_repo, &["checkout", "-q", "-b", "intact", &bc1]);
    let bintact = commit(&missing_repo, 10);
    git(&missing_repo, &["checkout", "-q", "main"]);
    git(&missing_repo, &["merge", "-q", "--no-ff", "-m", "merge intact", "intact"]);
    let bmerge = git(&missing_repo, &["rev-parse", "HEAD"]);
    let obj_bc2 = missing_repo.join(".git").join("objects").join(&bc2[..2]).join(&bc2[2..]);
    clear_readonly(obj_bc2.parent().unwrap());
    std::fs::remove_file(&obj_bc2).unwrap();

    // 5. Bare repo, non-git folder, grafted repo, replace-ref repo, alternates repo.
    let bare_repo = root.join("bare.git");
    git(&root, &["clone", "-q", "--bare", main_repo.to_str().unwrap(), bare_repo.to_str().unwrap()]);

    let nongit_dir = root.join("nongit");
    std::fs::create_dir_all(&nongit_dir).unwrap();

    let graft_repo = root.join("graft");
    git(&root, &["clone", "-q", main_repo.to_str().unwrap(), graft_repo.to_str().unwrap()]);
    // Suppress git's stderr deprecation hint so `git rev-list <unknown>` prints `fatal: bad object`
    // on line 1 across git versions.
    git(&graft_repo, &["config", "advice.graftFileDeprecated", "false"]);
    std::fs::write(graft_repo.join(".git").join("info").join("grafts"), format!("{c3} {c0}\n")).unwrap();

    let replace_repo = root.join("replace");
    git(&root, &["clone", "-q", main_repo.to_str().unwrap(), replace_repo.to_str().unwrap()]);
    git(&replace_repo, &["replace", &c2, &c0]);

    let alt_repo = root.join("alt");
    std::fs::create_dir_all(&alt_repo).unwrap();
    git(&alt_repo, &["init", "-q", "-b", "main"]);
    let alt_obj = main_repo.join(".git").join("objects").to_string_lossy().replace('\\', "/");
    std::fs::write(
        alt_repo.join(".git").join("objects").join("info").join("alternates"),
        format!("{alt_obj}\n"),
    )
    .unwrap();
    std::fs::write(alt_repo.join(".git").join("refs").join("heads").join("main"), format!("{octo}\n")).unwrap();

    // Seed trunks into the Brain via Python's conversation store, covering every repo + target.
    let cases = serde_json::json!([
        // Shallow clone: reachable commit (`c3`), cut-off ancestor (`c0`), target `main`, target `HEAD`, target `main~1`
        { "repo": shallow_repo.to_string_lossy(), "target": "main", "commit": c3, "pass": true },
        { "repo": shallow_repo.to_string_lossy(), "target": "main", "commit": c0, "pass": true },
        { "repo": shallow_repo.to_string_lossy(), "target": "HEAD", "commit": octo, "pass": false },
        { "repo": shallow_repo.to_string_lossy(), "target": "main~1", "commit": c3, "pass": true },
        // Detached HEAD & detached linked worktree
        { "repo": detached_repo.to_string_lossy(), "target": "HEAD", "commit": c2, "pass": true },
        { "repo": detached_repo.to_string_lossy(), "target": "HEAD~1", "commit": c3, "pass": false },
        { "repo": detached_wt.to_string_lossy(), "target": "HEAD", "commit": c1, "pass": true },
        // Octopus merge + revision-expression targets + abbreviated sha target + reflog target
        { "repo": main_repo.to_string_lossy(), "target": "main", "commit": b2, "pass": true },
        { "repo": main_repo.to_string_lossy(), "target": "main^3", "commit": b2, "pass": true },
        { "repo": main_repo.to_string_lossy(), "target": "main^2", "commit": b2, "pass": false },
        { "repo": main_repo.to_string_lossy(), "target": &c3[..7], "commit": c2, "pass": true },
        { "repo": main_repo.to_string_lossy(), "target": "main@{0}", "commit": unmerged, "pass": false },
        // Missing object in ancestry (linear & merge) + intact side branch + missing tip
        { "repo": missing_repo.to_string_lossy(), "target": "main", "commit": bc3, "pass": true },
        { "repo": missing_repo.to_string_lossy(), "target": "main", "commit": bintact, "pass": true },
        { "repo": missing_repo.to_string_lossy(), "target": "HEAD", "commit": bmerge, "pass": false },
        { "repo": missing_repo.to_string_lossy(), "target": "intact", "commit": bc0, "pass": true },
        { "repo": missing_repo.to_string_lossy(), "target": "intact", "commit": bc2, "pass": true },
        // Bare repo, subdirectory, non-git dir, grafts, replace refs, alternates
        { "repo": bare_repo.to_string_lossy(), "target": "main", "commit": b1, "pass": true },
        { "repo": sub_dir.to_string_lossy(), "target": "main", "commit": b1, "pass": true },
        { "repo": nongit_dir.to_string_lossy(), "target": "main", "commit": c3, "pass": true },
        { "repo": graft_repo.to_string_lossy(), "target": "main", "commit": c2, "pass": true },
        { "repo": replace_repo.to_string_lossy(), "target": "main", "commit": c1, "pass": true },
        { "repo": alt_repo.to_string_lossy(), "target": "main", "commit": b2, "pass": true },
        // PASS covering an ancestor via merge ancestry (`octo` covers `b1` via `git.contains`)
        { "repo": main_repo.to_string_lossy(), "target": "main", "commit": b1, "pass": true, "pass_commit": octo }
    ]);
    let cases_path = dir.with_file_name("edge-cases.json");
    std::fs::write(&cases_path, serde_json::to_string(&cases).unwrap()).unwrap();

    let done = support::python()
        .arg("-c")
        .arg(
            r#"import json, sys
from mentis import api
from mentis.conversation import text
from mentis.operational import work_overview as wo
cv = api.brain(api.open_corpus(sys.argv[1])).conversations
owner = wo.owner_of(cv) or cv.create_participant('@Owner', about='owns it')
doer = cv.create_participant('@Doer', about='does work')
cid = cv.open_conversation('Git edge cases', attributed_to=owner)
for i, case in enumerate(json.loads(open(sys.argv[2], encoding='utf-8').read())):
    turn = cv.say(cid, owner, [text(f'git edge case {i}')])
    exp = cv.expect(turn, of=doer, kind='result', by=owner, conversation=cid)
    cv.record_act(actor=doer, act='worktree-provisioned', conversation=cid, caused_by=exp,
                  detail={'repo': case['repo'], 'branch': f'work-{i}',
                          'integration_target': case['target']})
    cv.record_act(actor=doer, act='worktree-committed', conversation=cid, caused_by=exp,
                  detail={'commit': case['commit']})
    if case.get('pass'):
        cv.record_act(actor=doer, act='review-verdict', conversation=cid, caused_by=exp,
                      about=[exp], detail={'verdict': 'pass', 'commit': case.get('pass_commit', case['commit'])})
"#,
        )
        .arg(&dir)
        .arg(&cases_path)
        .output()
        .expect("Python seeds git edge cases");
    assert!(
        done.status.success(),
        "seeding git edge cases failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );

    // Compare every trunk byte-for-byte with Python under deployed=c3, deployed=empty, and deployed=missing.
    for dep in [c3.as_str(), "", "fedcba9876543210fedcba9876543210fedcba98"] {
        let env = [("MENTIS_STAGE_DEPLOYED", dep)];
        let (compared, staged) = items_as_python(&dir, &format!("edge repos deployed={dep}"), &env);
        assert!(compared >= 22, "compared {compared}");
        assert!(staged >= 22, "staged from git {staged}");
    }

    clear_readonly(&root);
    let _ = std::fs::remove_dir_all(&root);
}

/// REVIEW ROUND 3 (R3-F3): "Returned to" words the alias of who carries the request a child came
/// from, and -- as Python's `expectation_state(parent)` raising -- "the work it came from" where
/// the parent's state can't be read (here a lapse that isn't an object). Rust's item is Python's
/// either way, the parent's state read narrowly (no run of the parent read).
#[test]
fn returned_to_falls_back_as_python_where_the_parents_state_cant_be_read() {
    use mentis_record::pyjson::{self, Py};
    use mentis_record::write::{ActRecord, Writer, WriterConfig};
    for lapse in [Some(serde_json::json!("soon")), None] {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("returned-to-{stamp}"))
            .join("brain");
        std::fs::create_dir_all(&dir).unwrap();
        Brain::create(&dir).unwrap();
        let (owner, conversation) = mentis_install::initialize_new_brain(&dir).unwrap();
        let (writer, task) = Writer::open(&dir, WriterConfig::default()).unwrap();
        let mut at = 1_796_000_000.0;
        let mut act = |id: &str, actor: &str, kind: &str, caused_by: Option<&str>,
                       execution: Option<&str>, about: Vec<&str>, detail: serde_json::Value| {
            at += 1.0;
            writer
                .append_act(ActRecord {
                    id: id.into(),
                    at,
                    actor: actor.into(),
                    act: kind.into(),
                    conversation: Some(conversation.clone()),
                    execution: execution.map(str::to_owned),
                    runtime: execution.map(|_| "claude".to_owned()),
                    caused_by: caused_by.map(str::to_owned),
                    about: Some(Py::List(about.into_iter().map(Py::str).collect())),
                    detail: Some(pyjson::loads(&detail.to_string()).unwrap()),
                    ..ActRecord::default()
                })
                .unwrap();
        };
        // the owner carries the parent and delegates the child; the child runs and returns
        act("opr-parent", &owner, "expectation-recorded", None, None, vec![&owner],
            serde_json::json!({"expects": "result", "request": "Build it"}));
        act("opr-prun", &owner, "execution-started", Some("opr-parent"), Some("x-p"), vec![], serde_json::json!({}));
        act("opr-child", &owner, "expectation-recorded", Some("opr-parent"), None,
            vec!["ent-dewey"],
            serde_json::json!({"expects": "result", "request": "Part of it", "returns_to": owner,
                "resume_on_return": true}));
        act("opr-deleg", &owner, "work-delegated", Some("opr-parent"), Some("x-p"),
            vec!["opr-child"], serde_json::json!({"return_expected": true}));
        act("opr-pend", &owner, "result-returned", Some("opr-prun"), Some("x-p"), vec![], serde_json::json!({}));
        act("opr-crun", "ent-dewey", "execution-started", Some("opr-child"), Some("x-c"), vec![],
            serde_json::json!({}));
        act("opr-cend", "ent-dewey", "result-returned", Some("opr-crun"), Some("x-c"), vec![],
            serde_json::json!({}));
        if let Some(lapse) = &lapse {
            act("opr-lapse", &owner, "expectation-met", Some("opr-parent"), None,
                vec!["opr-parent"], serde_json::json!({"lapsed": lapse}));
        }
        drop(act);
        drop(writer);
        task.join();

        let said: Json =
            serde_json::from_str(&side(&["items", &dir.to_string_lossy()])).unwrap();
        let viewer = said["viewer"].as_str().map(str::to_owned);
        let python = said["items"]["opr-child"].as_str().expect("the child is an item");
        let brain = Brain::open(&dir).unwrap();
        let mut scope = brain.read_scope(ReadClass::Background).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        let rust = project_json(scope.as_mut(), &dir, "opr-child", viewer.as_deref(), now, None)
            .unwrap_or_else(|e| panic!("Rust words the child: {e}"));
        assert_eq!(rust, python, "lapse {lapse:?}");
        let want = if lapse.is_some() { "Returned to the work it came from" } else { "Returned to " };
        assert!(rust.contains(want), "lapse {lapse:?}: {rust}");
    }
}
