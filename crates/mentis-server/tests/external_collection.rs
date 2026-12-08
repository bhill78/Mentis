//! External activity end to end on one machine (2026-12-07): the producer (`external-export`)
//! converts the machine's own lanes, job logs and scripts, release folders and Claude Code
//! session files into the fixed-name exports; `collect_root` reads them back bounded and
//! read-only; a server keeps only a whole validated report (`admit`); the Operations view says,
//! per machine, whether and how freshly it reported (`ops_board::external_view`).
use mentis_server::handlers::ops_board::{EXTERNAL_STALE_AFTER_S, external_view};
use mentis_server::mars::external::{
    self, ROOT_SOURCES, admit, collect_root, collect_root_value,
    export::{self, Sources},
    process,
    types::*,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "mentis-extcoll-{}-{name}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

const A: &str = "1111111111111111111111111111111111111111";
const B: &str = "2222222222222222222222222222222222222222";
const C: &str = "3333333333333333333333333333333333333333";

/// What this process's own start is, as Claude Code writes it in `procStart`.
fn own_start() -> u64 {
    match process::identity(std::process::id()).unwrap().0 {
        process::Identity::Windows { created_filetime } => created_filetime,
        process::Identity::Linux { start_ticks, .. } => start_ticks,
    }
}

/// A machine laid out as Legion's is: lanes, a node job root, release folders, Claude sessions.
fn machine(f: &Fixture) -> Sources {
    let lanes = f.0.join("lanes");
    // A detached coordinator lane, as `coord` on Legion's WSL distro.
    write(&lanes.join("coord/.git/HEAD"), &format!("{A}\n"));
    write(
        &lanes.join("coord/.git/logs/HEAD"),
        &format!(
            "{B} {C} dev <dev@x> 1796500000 -0500\tclone: from SECRET_REMOTE_CANARY\n\
             {C} {A} dev <dev@x> 1796522974 -0500\tcheckout: moving from SECRET_CANARY to {A}\n"
        ),
    );
    // A lane on a branch, whose last reflog entry is a commit with a message.
    write(
        &lanes.join("feature/.git/HEAD"),
        "ref: refs/heads/feat/ops-x\n",
    );
    write(
        &lanes.join("feature/.git/logs/HEAD"),
        &format!("{A} {B} dev <dev@x> 1796523000 +0000\tcommit: PRIVATE_MESSAGE_CANARY\n"),
    );
    // A lane with no reflog yet; a folder with no .git; a worktree (.git file); an unsafe name.
    write(&lanes.join("fresh/.git/HEAD"), "ref: refs/heads/main\n");
    write(&lanes.join("notes/readme.txt"), "SECRET_CANARY");
    write(
        &lanes.join("worktree/.git"),
        "gitdir: /elsewhere/SECRET_CANARY\n",
    );
    write(&lanes.join("bad name/.git/HEAD"), "ref: refs/heads/main\n");
    let jobs = f.0.join("jobs");
    write(&jobs.join("logs/opr-335c9f10fc77.log"), "SECRET_LOG_CANARY");
    write(&jobs.join("logs/notes.txt"), "SECRET_CANARY");
    write(
        &jobs.join("laptop-job-npbind-20261203052308.sh"),
        "SECRET_SCRIPT_CANARY",
    );
    write(&jobs.join("not safe.sh"), "x");
    let releases = f.0.join("releases");
    write(
        &releases.join("20261205-de6a506-8628e006/RELEASE.json"),
        &json!({"format":1,"description":"SECRET_DESCRIPTION_CANARY",
            "source":{"repository":"C:\\SECRET_CANARY","commit":A}})
        .to_string(),
    );
    write(
        &releases.join("20261205-12867c1-981a3a34/bin/FRONT-PROVENANCE.json"),
        &json!({"commit":B,"files":{"x":{"repository":"C:\\SECRET_CANARY"}}}).to_string(),
    );
    write(&releases.join("no-manifest/bin/readme.txt"), "x");
    let sessions = f.0.join("sessions");
    write(
        &sessions.join(format!("{}.json", std::process::id())),
        &json!({"pid":std::process::id(),"sessionId":"5d0c2c4e-1b7a-4b52-9a59-000000000001",
            "cwd":"C:\\SECRET_CWD_CANARY","startedAt":1796386732826u64,
            "procStart":own_start().to_string(),"version":"2.1.300","kind":"interactive",
            "pidDomain":"win32:SECRET_HOST_CANARY","messagingSocketPath":"\\\\.\\pipe\\SECRET_CANARY",
            "name":"SESSION_TITLE_CANARY","status":"busy","updatedAt":1796522974000u64})
        .to_string(),
    );
    write(
        &sessions.join("4000000.json"),
        &json!({"pid":4000000,"sessionId":"gone-session","procStart":"1","status":"idle",
            "version":"2.1.300","name":"SESSION_TITLE_CANARY"})
        .to_string(),
    );
    write(&sessions.join("9572.abc.key"), "SECRET_KEY_CANARY");
    Sources {
        lanes: Some(lanes),
        job_roots: vec![jobs],
        releases: Some(releases),
        claude_sessions: Some(sessions),
    }
}

fn listing(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push((p.clone(), std::fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn records(report: &Report, source: &str) -> Vec<Record> {
    let s = report
        .sources
        .iter()
        .find(|s| s.source_id == source)
        .unwrap();
    assert!(
        matches!(s.state, SourceState::Ready | SourceState::Truncated),
        "{source}: {s:?}"
    );
    s.records.clone()
}

#[test]
fn the_export_carries_the_originals_facts_and_nothing_of_their_contents() {
    let f = Fixture::new("export");
    let sources = machine(&f);
    let to = f.0.join("export");
    std::fs::create_dir_all(&to).unwrap();
    let before: Vec<_> = ["lanes", "jobs", "releases", "sessions"]
        .iter()
        .map(|d| listing(&f.0.join(d)))
        .collect();
    let written = export::run(&sources, &to).unwrap();
    let after: Vec<_> = ["lanes", "jobs", "releases", "sessions"]
        .iter()
        .map(|d| listing(&f.0.join(d)))
        .collect();
    assert_eq!(before, after, "the producer only reads its sources");
    let summary: Vec<_> = written
        .exports
        .iter()
        .map(|e| (e.file, e.source_state, e.rows, e.omitted))
        .collect();
    assert_eq!(
        summary,
        [
            ("lanes-v1.json", "ready", 3, 1),
            ("jobs-v1.json", "ready", 2, 1),
            ("cli-v1.json", "ready", 2, 0),
            ("releases-v1.json", "ready", 2, 1)
        ]
    );
    assert!(written.failed.is_empty());
    let mut names: Vec<_> = std::fs::read_dir(&to)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "cli-v1.json",
            "jobs-v1.json",
            "lanes-v1.json",
            "releases-v1.json"
        ],
        "no temporary is left"
    );

    let report = collect_root(&to);
    report.validate().unwrap();
    // What a cap or an unsafe name left out is said, with how many: never a complete-looking list.
    let standing = |id: &str| {
        let s = report.sources.iter().find(|s| s.source_id == id).unwrap();
        (
            s.state,
            s.truncated,
            s.more,
            s.export_age_s.is_some_and(|a| a < 60),
        )
    };
    assert_eq!(
        standing("lanes"),
        (SourceState::Truncated, true, Some(1), true)
    );
    assert_eq!(standing("cli"), (SourceState::Ready, false, None, true));
    assert_eq!(
        standing("releases"),
        (SourceState::Truncated, true, Some(1), true)
    );
    let said = serde_json::to_string(&report).unwrap();
    for canary in [
        "CANARY",
        "pid",
        "identity",
        "cwd",
        "startedAt",
        &*f.0.to_string_lossy(),
    ] {
        assert!(!said.contains(canary), "{canary} leaked: {said}");
    }

    let lanes = records(&report, "lanes");
    assert_eq!(
        lanes,
        [
            Record::Git {
                id: "coord".into(),
                branch: None,
                head: Some(A.into()),
                detached: true,
                moved_at: Some(1796522974),
                last_action: Some("checkout".into()),
            },
            Record::Git {
                id: "feature".into(),
                branch: Some("feat/ops-x".into()),
                head: Some(B.into()),
                detached: false,
                moved_at: Some(1796523000),
                last_action: Some("commit".into()),
            },
            Record::Git {
                id: "fresh".into(),
                branch: Some("main".into()),
                head: None,
                detached: false,
                moved_at: None,
                last_action: None,
            },
        ]
    );
    let jobs = records(&report, "jobs");
    let ids: Vec<_> = jobs.iter().map(Record::id).collect();
    assert_eq!(
        ids,
        ["opr-335c9f10fc77", "laptop-job-npbind-20261203052308"]
    );
    assert!(
        jobs.iter().all(|j| matches!(
            j,
            Record::Job {
                status: Status::Unknown,
                basis: Basis::ProducerReported,
                exit_code: None,
                updated_at: Some(_),
                ..
            }
        )),
        "a job's outcome is never guessed from its log: {jobs:?}"
    );

    let cli = records(&report, "cli");
    let mine = cli
        .iter()
        .find(|c| c.id() == "5d0c2c4e-1b7a-4b52-9a59-000000000001")
        .unwrap();
    assert!(
        matches!(mine, Record::Cli { runtime: Runtime::Claude, status: Status::Running, process: ProcessState::Running, version: Some(v), updated_at: Some(1796522974), .. } if v == "2.1.300"),
        "a live session whose process has the same start is running: {mine:?}"
    );
    let gone = cli.iter().find(|c| c.id() == "gone-session").unwrap();
    assert!(
        matches!(
            gone,
            Record::Cli {
                status: Status::Unknown,
                process: ProcessState::Unavailable | ProcessState::Mismatch | ProcessState::Exited,
                ..
            }
        ),
        "a session file whose process is not there is never running: {gone:?}"
    );

    let releases = records(&report, "releases");
    let mut got: Vec<_> = releases
        .iter()
        .map(|r| match r {
            Record::Release {
                id,
                commit,
                status: Status::Built,
                basis: Basis::ProducerReported,
                ..
            } => (id.clone(), commit.clone()),
            other => panic!("{other:?}"),
        })
        .collect();
    got.sort();
    assert_eq!(
        got,
        [
            ("20261205-12867c1-981a3a34".to_owned(), B.to_owned()),
            ("20261205-de6a506-8628e006".to_owned(), A.to_owned())
        ]
    );

    // Run again: the same exports, replaced whole.
    export::run(&sources, &to).unwrap();
    assert_eq!(collect_root(&to).sources.len(), ROOT_SOURCES.len());
}

#[test]
fn only_the_configured_sources_are_exported_and_the_rest_stay_unavailable() {
    let f = Fixture::new("partial");
    let mut sources = machine(&f);
    sources.lanes = None;
    sources.claude_sessions = None;
    let to = f.0.join("export");
    std::fs::create_dir_all(&to).unwrap();
    export::run(&sources, &to).unwrap();
    let report = collect_root(&to);
    let state = |id: &str| {
        report
            .sources
            .iter()
            .find(|s| s.source_id == id)
            .unwrap()
            .state
    };
    assert_eq!(
        state("jobs"),
        SourceState::Truncated,
        "an unsafe name was left out"
    );
    assert_eq!(
        state("releases"),
        SourceState::Truncated,
        "a folder naming no commit was left out"
    );
    assert_eq!(
        state("lanes"),
        SourceState::Unavailable,
        "not exported here: never an empty success"
    );
    assert_eq!(state("cli"), SourceState::Unavailable);
    // A root that is not there at all: every source unavailable, no rows.
    let none = collect_root(&f.0.join("nowhere"));
    assert!(
        none.sources
            .iter()
            .all(|s| s.state == SourceState::Unavailable && s.records.is_empty())
    );
    // The export directory must exist and is never a link followed.
    assert!(export::run(&sources, &f.0.join("nowhere")).is_err());
}

#[test]
fn a_producer_that_writes_more_than_the_reader_takes_is_cut_to_fit() {
    let rows: Vec<Value> = (0..400)
        .map(|n| json!({"id": format!("opr-{n:012}"), "status": "unknown", "updated_at": 1}))
        .collect();
    let gathered = export::Gathered {
        rows,
        ..export::Gathered::default()
    };
    let bytes = export::render(Adapter::JobIndexV1, gathered, 7).unwrap();
    assert!(bytes.len() <= MAX_FILE);
    let back: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(back["records"].as_array().unwrap().len(), MAX_ROWS);
    assert_eq!(back["producer"], "mentis_export_v1");
    assert_eq!(back["written_at"], 7);
    assert_eq!(
        (back["truncated"].clone(), back["more"].clone()),
        (json!(true), json!(400 - MAX_ROWS)),
        "the cut says how much it left out"
    );
}

#[test]
fn reflog_reading_keeps_only_the_action_word() {
    let (to, at, action) = export::reflog_last(
        format!(
            "{A} {B} Some One <a@b> 1700000000 +0100\trebase (finish): returning to refs/heads/x\n"
        )
        .as_bytes(),
    );
    assert_eq!(
        (to.as_deref(), at, action.as_deref()),
        (Some(B), Some(1700000000), Some("rebase (finish)"))
    );
    let (_, _, action) =
        export::reflog_last(format!("{A} {B} x <y> 1 +0000\tWeird: Text\n").as_bytes());
    assert_eq!(action.as_deref(), Some("weird"));
    let (_, _, action) =
        export::reflog_last(format!("{A} {B} x <y> 1 +0000\tno colon here\n").as_bytes());
    assert_eq!(action, None, "a message without an action word gives none");
    assert_eq!(export::reflog_last(b""), (None, None, None));
}

#[test]
fn a_server_keeps_a_carried_report_whole_or_not_at_all() {
    let f = Fixture::new("admit");
    let to = f.0.join("export");
    std::fs::create_dir_all(&to).unwrap();
    export::run(&machine(&f), &to).unwrap();
    let carried = collect_root_value(&to);
    assert_eq!(admit(&carried), carried);
    assert_eq!(
        admit(&Value::Null),
        Value::Null,
        "none configured stays none"
    );
    let mut forged = carried.clone();
    forged["sources"][0]["records"][0]["path"] = json!("C:\\SECRET_CANARY");
    assert_eq!(admit(&forged), json!({"rejected": "malformed"}));
    let mut forged = carried.clone();
    forged["sources"][2]["records"][0]["status"] = json!("serving");
    assert_eq!(admit(&forged), json!({"rejected": "malformed"}));
    let mut forged = carried.clone();
    forged["sources"][0]["records"][0]["last_action"] = json!("checkout: SECRET message");
    assert_eq!(
        admit(&forged),
        json!({"rejected": "malformed"}),
        "free text never passes"
    );
    let big =
        json!({"format":1,"sequence":1,"sources":[],"pad":"x".repeat(external::types::MAX_FRAME)});
    assert_eq!(admit(&big), json!({"rejected": "limit"}));
}

#[test]
fn the_operations_view_says_per_machine_how_each_reported() {
    let now = 2_000_000_000.0;
    let report = json!({"format":1,"sequence":4,"sources":[
        {"source_id":"lanes","adapter":"git_v1","observed_at":1,"state":"ready","truncated":false,"more":null,
         "records":[{"kind":"git","id":"coord","branch":null,"head":A,"detached":true,"moved_at":1,"last_action":"checkout"}]},
        {"source_id":"cli","adapter":"cli_index_v1","observed_at":1,"state":"unavailable","truncated":false,"more":null,"records":[]}]});
    let rows = vec![
        json!({"node":"local","machine":"Mentis Server Host","linked":true,"external":null}),
        json!({"node":"node-wsl","machine":"BriansLegion","flavour":"posix","linked":true,"received_at":now - 30.0,"external":report}),
        json!({"node":"node-win","machine":"BriansLegion","flavour":"windows","linked":true,"received_at":now - EXTERNAL_STALE_AFTER_S - 1.0,"external":report}),
        json!({"node":"node-old","machine":"R7","linked":true,"received_at":now}),
        json!({"node":"node-gone","linked":false}),
        json!({"node":"node-bad","linked":true,"received_at":now,"external":{"rejected":"malformed"}}),
    ];
    let view = external_view(Some(&rows), now);
    assert_eq!(view["state"], "ready");
    let states: Vec<_> = view["machines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["node_id"].as_str().unwrap(),
                m["state"].as_str().unwrap(),
                m["freshness"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        states,
        [
            ("local", "not_configured", "unknown"),
            ("node-wsl", "reported", "fresh"),
            ("node-win", "reported", "stale"),
            ("node-old", "unknown", "unknown"),
            ("node-gone", "offline", "unknown"),
            ("node-bad", "rejected", "unknown"),
        ]
    );
    let sources = view["sources"].as_array().unwrap();
    assert_eq!(
        sources.len(),
        4,
        "two sources from each reporting machine, none invented for the rest"
    );
    assert_eq!(sources[0]["label"], "Lanes");
    assert_eq!(sources[0]["age_s"], 30.0);
    assert_eq!(sources[0]["report"]["records"][0]["id"], "coord");
    assert_eq!(sources[2]["freshness"], "stale");
    assert_eq!(
        external_view(None, now),
        json!({"format":1,"state":"unavailable"})
    );
}

/// F1: a configured source that is not there (a stopped WSL distro, a typo, a cleaned folder) is
/// exported as `unavailable` with no records, and read back as unavailable: never "0 · Reported".
#[test]
fn a_missing_source_is_unavailable_never_an_empty_success() {
    let f = Fixture::new("missing");
    let gone = f.0.join("not-there");
    let sources = Sources {
        lanes: Some(gone.join("lanes")),
        job_roots: vec![gone.join("jobs")],
        releases: Some(gone.join("releases")),
        claude_sessions: Some(gone.join("sessions")),
    };
    let to = f.0.join("export");
    std::fs::create_dir_all(&to).unwrap();
    let written = export::run(&sources, &to).unwrap();
    assert_eq!(written.exports.len(), 4);
    assert!(
        written
            .exports
            .iter()
            .all(|e| e.source_state == "unavailable" && e.rows == 0),
        "{written:?}"
    );
    let report = collect_root(&to);
    report.validate().unwrap();
    for s in &report.sources {
        assert_eq!(s.state, SourceState::Unavailable, "{}", s.source_id);
        assert!(s.records.is_empty());
        assert!(s.export_age_s.is_some(), "the export itself was read");
    }
    let view = external_view(
        Some(&[json!({"node":"n","linked":true,"received_at":2e9,"external":report})]),
        2e9,
    );
    for s in view["sources"].as_array().unwrap() {
        assert_eq!(s["report"]["state"], "unavailable");
        assert!(s["report"]["records"].as_array().unwrap().is_empty());
    }
    // One job root of two missing: the export is partial, with an unknown remainder.
    let mut partial = machine(&f);
    partial.job_roots.push(gone.join("jobs"));
    export::run(&partial, &to).unwrap();
    let jobs = collect_root(&to)
        .sources
        .into_iter()
        .find(|s| s.source_id == "jobs")
        .unwrap();
    assert_eq!(
        (jobs.state, jobs.truncated, jobs.more),
        (SourceState::Truncated, true, None)
    );
    assert_eq!(jobs.records.len(), 2);
}

/// F2: freshness is the data's, not the hello's. An export its producer stopped writing goes
/// stale however recently its node said hello; without `written_at`, the file's time counts.
#[test]
fn a_stopped_producer_shows_stale_however_fresh_the_hello() {
    let f = Fixture::new("stale");
    let to = f.0.join("export");
    std::fs::create_dir_all(&to).unwrap();
    let old = 1_000_000_000u64;
    std::fs::write(
        to.join("lanes-v1.json"),
        json!({"format":1,"schema":"lane-index-v1","producer":"mentis_export_v1","written_at":old,
            "source_state":"ready","truncated":false,"more":null,
            "records":[{"id":"coord","branch":null,"head":A,"detached":true,"moved_at":1,"last_action":"checkout"}]})
        .to_string(),
    )
    .unwrap();
    // A producer that writes no `written_at`: the file's own modification time counts.
    let jobs = to.join("jobs-v1.json");
    std::fs::write(
        &jobs,
        json!({"format":1,"schema":"job-index-v1","producer":"external_launcher_v1","records":[]})
            .to_string(),
    )
    .unwrap();
    std::fs::File::options()
        .write(true)
        .open(&jobs)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();
    let report = collect_root(&to);
    let age = |id: &str| {
        report
            .sources
            .iter()
            .find(|s| s.source_id == id)
            .unwrap()
            .export_age_s
            .unwrap()
    };
    assert!(age("lanes") > 700_000_000);
    assert!((3590..3700).contains(&age("jobs")), "{}", age("jobs"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let view = external_view(
        Some(&[
            json!({"node":"n","machine":"Legion","linked":true,"received_at":now,
            "external":serde_json::to_value(&report).unwrap()}),
        ]),
        now,
    );
    let lanes = view["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["label"] == "Lanes")
        .unwrap();
    assert_eq!(lanes["freshness"], "stale", "{lanes}");
    assert!(lanes["age_s"].as_f64().unwrap() > 700_000_000.0);
    let jobs = view["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["label"] == "Job logs and scripts")
        .unwrap();
    assert_eq!(jobs["freshness"], "stale");
    assert_eq!(
        view["machines"][0]["freshness"], "stale",
        "the machine is as fresh as its oldest data"
    );
}

/// Make `link` point at the directory `target` without copying it: a junction on Windows, a
/// symbolic link elsewhere.
fn link_dir(target: &Path, link: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let made = std::process::Command::new("cmd.exe")
            .creation_flags(0x0800_0000)
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// F3: no link is followed at any component beneath a source root: a lane's `.git/logs` or a
/// release's `bin` that is a junction/link is not read through.
#[test]
fn links_inside_a_source_are_never_followed() {
    let f = Fixture::new("links");
    let elsewhere = f.0.join("elsewhere");
    write(
        &elsewhere.join("HEAD"),
        &format!("{A} {C} x <y> 1796599999 +0000\tcommit: ELSEWHERE_CANARY\n"),
    );
    write(
        &elsewhere.join("FRONT-PROVENANCE.json"),
        &json!({"commit": C}).to_string(),
    );
    let lanes = f.0.join("lanes");
    write(&lanes.join("lane/.git/HEAD"), "ref: refs/heads/main\n");
    link_dir(&elsewhere, &lanes.join("lane").join(".git").join("logs"));
    let releases = f.0.join("releases");
    std::fs::create_dir_all(releases.join("rel-1")).unwrap();
    link_dir(&elsewhere, &releases.join("rel-1").join("bin"));
    let to = f.0.join("export");
    std::fs::create_dir_all(&to).unwrap();
    let sources = Sources {
        lanes: Some(lanes),
        releases: Some(releases),
        ..Sources::default()
    };
    export::run(&sources, &to).unwrap();
    let report = collect_root(&to);
    let said = serde_json::to_string(&report).unwrap();
    assert!(!said.contains(C), "nothing read through a link: {said}");
    let lane = records(&report, "lanes");
    assert_eq!(
        lane,
        [Record::Git {
            id: "lane".into(),
            branch: Some("main".into()),
            head: None,
            detached: false,
            moved_at: None,
            last_action: None
        }]
    );
    let releases = report
        .sources
        .iter()
        .find(|s| s.source_id == "releases")
        .unwrap();
    assert!(
        releases.records.is_empty() && releases.more == Some(1),
        "{releases:?}"
    );
}

/// F4: a read that blocks (a hung mount) is reported `timeout` within its limit, and no second
/// read is started while it is still blocked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blocked_read_never_holds_up_its_caller() {
    let busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let began = std::time::Instant::now();
    let slow = external::bounded_read(&busy, std::time::Duration::from_millis(200), || {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        json!({"format": 1})
    })
    .await;
    assert_eq!(slow, json!({"rejected": "timeout"}));
    assert!(began.elapsed() < std::time::Duration::from_millis(1000));
    let again =
        external::bounded_read(&busy, std::time::Duration::from_millis(200), || json!(1)).await;
    assert_eq!(
        again,
        json!({"rejected": "busy"}),
        "no pile-up on a hung read"
    );
    tokio::time::sleep(std::time::Duration::from_millis(1600)).await;
    let after = external::bounded_read(&busy, std::time::Duration::from_secs(5), || json!(2)).await;
    assert_eq!(
        after,
        json!(2),
        "once the blocked read ends, reading resumes"
    );
}

/// F6: one export that cannot be written does not stop the others.
#[test]
fn one_export_that_cannot_be_written_leaves_the_others_written() {
    let f = Fixture::new("one-fails");
    let to = f.0.join("export");
    std::fs::create_dir_all(to.join("jobs-v1.json")).unwrap();
    let written = export::run(&machine(&f), &to).unwrap();
    assert_eq!(
        written
            .failed
            .iter()
            .map(|(file, _)| *file)
            .collect::<Vec<_>>(),
        ["jobs-v1.json"]
    );
    assert_eq!(written.exports.len(), 3);
    for name in ["lanes-v1.json", "cli-v1.json", "releases-v1.json"] {
        assert!(to.join(name).is_file(), "{name}");
    }
    let leftovers: Vec<_> = std::fs::read_dir(&to)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

/// F7 (Windows): reading never gets in the way of the machine's own writers. While the producer
/// reads a sessions folder and the collector reads the export folder over and over, a
/// Claude-style writer (temporary + rename into the folder) never fails, and the producer's own
/// renames into the export folder never fail either.
#[cfg(windows)]
#[test]
fn reads_never_block_writers_renaming_into_the_folders() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    let f = Fixture::new("sharing");
    let sources = machine(&f);
    let sessions = sources.claude_sessions.clone().unwrap();
    let to = f.0.join("export");
    std::fs::create_dir_all(&to).unwrap();
    export::run(&sources, &to).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let reads = Arc::new(AtomicUsize::new(0));
    let mut readers = Vec::new();
    for _ in 0..2 {
        let (stop, reads, sources, to) = (stop.clone(), reads.clone(), sources.clone(), to.clone());
        readers.push(std::thread::spawn(move || {
            let mut failed_exports = Vec::new();
            while !stop.load(Ordering::Relaxed) {
                // The producer reads the sessions folder (and the others) and renames into `to`;
                // the collector reads `to`.
                let written = export::run(&sources, &to).unwrap();
                failed_exports.extend(written.failed);
                let _ = collect_root(&to);
                reads.fetch_add(1, Ordering::Relaxed);
            }
            failed_exports
        }));
    }
    // A Claude-style writer: write a temporary, then rename it over the session file.
    let target = sessions.join("777.json");
    let body = json!({"pid":777,"sessionId":"writer-session","procStart":"1","version":"2.1.300"})
        .to_string();
    let (mut writes, mut failures) = (0usize, Vec::new());
    let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while std::time::Instant::now() < until {
        let temporary = sessions.join(format!("777.json.tmp.{writes}"));
        std::fs::write(&temporary, &body).unwrap();
        if let Err(e) = std::fs::rename(&temporary, &target) {
            failures.push(e.raw_os_error());
            let _ = std::fs::remove_file(&temporary);
        }
        writes += 1;
    }
    stop.store(true, Ordering::Relaxed);
    let failed_exports: Vec<_> = readers
        .into_iter()
        .flat_map(|r| r.join().unwrap())
        .collect();
    assert!(
        reads.load(Ordering::Relaxed) > 5,
        "the reads really ran alongside"
    );
    assert!(writes > 50, "the writer really ran: {writes}");
    assert!(
        failures.is_empty(),
        "{} of {writes} renames failed: {failures:?}",
        failures.len()
    );
    assert!(
        failed_exports.is_empty(),
        "the producer's own renames: {failed_exports:?}"
    );
}
