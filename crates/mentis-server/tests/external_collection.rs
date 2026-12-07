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
    assert_eq!(s.state, SourceState::Ready, "{source}: {s:?}");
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
    assert_eq!(
        written.exports,
        [
            ("lanes-v1.json", 3, 1),
            ("jobs-v1.json", 2, 1),
            ("cli-v1.json", 2, 0),
            ("releases-v1.json", 2, 1)
        ]
    );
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
    assert_eq!(state("jobs"), SourceState::Ready);
    assert_eq!(state("releases"), SourceState::Ready);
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
    let bytes = export::render(Adapter::JobIndexV1, rows).unwrap();
    assert!(bytes.len() <= MAX_FILE);
    let back: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(back["records"].as_array().unwrap().len(), MAX_ROWS);
    assert_eq!(back["producer"], "mentis_export_v1");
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
