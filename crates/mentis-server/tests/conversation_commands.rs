//! The owner's Conversation commands (`mentis_server::conversation_commands` on the M2 writer)
//! against Python's doors: Fluid's `open_conversation`, `rename_conversation` and
//! `conversation_state`, and production's `POST /api/conversations` and `/topics`. One script on
//! two copies of one seeded Brain: the same status and answer for every step, and every row of
//! every table the same, chain hashes included. Trash is asked of Conversations with work in flight
//! of each kind Python's walk (`Conversations._flight`) reads, and of some whose work is settled.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::write::{Writer, WriterConfig};
use mentis_server::conversation_commands;
use mentis_server::fluid_commands::{self, Decision};
use serde_json::{Value, json};

const T0: f64 = 1_900_000_200.5;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut c = Command::new(exe);
    c.current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    c
}

fn ran(mut command: Command) -> String {
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn side(args: &[&str]) -> String {
    let mut c = python();
    c.arg(repo_root().join("crates/mentis-server/tests/support/conversation_commands_side.py"))
        .args(args);
    ran(c)
}

fn seeded(name: &str) -> (PathBuf, Value) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("conversation-commands-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("base");
    let mut made = python();
    made.arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root);
    ran(made);
    let ids = serde_json::from_str(&side(&["seed", root.to_str().unwrap()])).unwrap();
    (root, ids)
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let t = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), t).unwrap();
        }
    }
}

fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let mut c = python();
    c.arg("-c")
        .arg(
            "import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\nout = {}\n\
             def enc(x): return {'$bytes': x.hex()} if isinstance(x, bytes) else str(x)\n\
             for (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n\
             \x20   out[t] = sorted(json.dumps(list(r), default=enc) for r in c.execute(f'SELECT * FROM \"{t}\"'))\n\
             print(json.dumps(out))",
        )
        .arg(root.join(mentis_record::CORPUS_DB));
    serde_json::from_str(&ran(c)).unwrap()
}

fn same_rows(a: &Path, b: &Path) {
    let (pr, rr) = (rows(a), rows(b));
    assert_eq!(pr.keys().collect::<Vec<_>>(), rr.keys().collect::<Vec<_>>());
    for (t, p) in &pr {
        let r = &rr[t];
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {t} row, column for column");
        }
        assert_eq!(p.len(), r.len(), "the same number of {t} rows");
    }
}

fn ids_of(step: &Value) -> Vec<String> {
    step["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap().to_owned())
        .collect()
}

fn decide(writer: &Writer, root: &Path, step: &Value) -> Decision {
    let path = step["path"].as_str().unwrap();
    let mut ids = ids_of(step).into_iter();
    let new_id = Box::new(move |_: &str| ids.next().expect("an id the step gave"));
    let at = step["at"].as_f64().unwrap();
    let body = step["body"].clone();
    if path.starts_with("/fluid/") {
        let cmd = fluid_commands::parse_path(path)
            .unwrap_or_else(|| panic!("a command path the module owns: {path}"));
        assert!(cmd.projected().is_some());
        fluid_commands::run(
            writer,
            cmd,
            body,
            root.to_path_buf(),
            at,
            new_id,
            None,
            None,
            None,
            None,
        )
    } else {
        let topic_in = path
            .strip_prefix("/api/conversations/")
            .and_then(|rest| rest.strip_suffix("/topics"))
            .map(str::to_owned);
        conversation_commands::run_api(writer, topic_in, body, root.to_path_buf(), at, new_id)
    }
    .unwrap_or_else(|error| match error {
        mentis_record::write::WriteError::NotWritable { .. } => {
            panic!("a 409 the door words itself: {error}: {step}")
        }
        error => panic!("{error}: {step}"),
    })
}

fn rust_answer(writer: &Writer, root: &Path, step: &Value) -> Value {
    let as_json = |py: &mentis_record::pyjson::Py| serde_json::from_str::<Value>(&py.dumps()).unwrap();
    match decide(writer, root, step) {
        Decision::Done(done) => json!({"status": done.status, "body": as_json(&done.body)}),
        Decision::Refused { status, body } | Decision::Audited { status, body } => {
            json!({"status": status, "body": as_json(&body)})
        }
        other => panic!("a command the module owns was {other:?}: {step}"),
    }
}

fn numbered(requests: Vec<(String, Value)>) -> Vec<Value> {
    requests
        .into_iter()
        .enumerate()
        .map(|(n, (path, body))| {
            json!({"path": path, "body": body, "at": T0 + 86_400.0 * n as f64 + 0.25,
                   "ids": (0..12).map(|i| format!("ent-cc{n:03}{i:02}")).collect::<Vec<_>>()})
        })
        .collect()
}

fn steps(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, coach, c1, c2) = (s("owner"), s("coach"), s("c1"), s("c2"));
    let (archived, binned, old, version) = (s("archived"), s("binned"), s("old"), s("version"));
    let open = || "/fluid/api/conversations".to_owned();
    let at = |cid: &str, verb: &str| format!("/fluid/api/conversations/{cid}/{verb}");
    let topics = |cid: &str| format!("/api/conversations/{cid}/topics");
    // The first provisional Conversation the script opens (step 3's first id).
    let unnamed = "ent-cc00300".to_owned();
    let long = "k".repeat(201);
    let mut script = numbered(vec![
        // 0..: Fluid's open, named and provisional, keyed and not
        (open(), json!({"author": owner, "name": "  Plans  ", "op": "open-1"})),
        (open(), json!({"author": owner, "name": "Plans", "op": "open-1"})),
        (open(), json!({"author": owner, "name": "Other", "op": "open-1"})),
        (open(), json!({"author": owner})),
        (open(), json!({"author": coach, "name": "   "})),
        (open(), json!({"author": owner, "name": null, "op": "open-2"})),
        (open(), json!({"author": owner, "name": 5})),
        (open(), json!({"name": "Nobody's"})),
        (open(), json!({"author": "  ", "name": "Blank"})),
        (open(), json!({"author": 7, "name": "Seven"})),
        (open(), json!({"author": "ent-nothing", "name": "Nothing"})),
        (open(), json!({"author": c1, "name": "By a Conversation"})),
        (open(), json!({"author": s("grace_later"), "name": "By a later version"})),
        (open(), json!({"author": owner, "name": "M", "op": "magnet-conversation:x"})),
        (open(), json!({"author": owner, "name": "W", "op": "WSP-1"})),
        (open(), json!({"author": owner, "name": "Five", "op": 5})),
        (open(), json!({"author": owner, "name": "Zero", "op": 0})),
        (open(), json!({"author": owner, "name": "Long", "op": long})),
        (open(), json!({"author": owner, "name": "Unkeyed", "op": ""})),
        // 19..: rename
        (at(&unnamed, "name"), json!({"author": owner, "name": " Named now ", "op": "r1"})),
        (at(&unnamed, "name"), json!({"author": owner, "name": "Named now", "op": "r1"})),
        (at(&unnamed, "name"), json!({"author": owner, "name": "Named now"})),
        (at(&unnamed, "name"), json!({"author": owner, "name": "Named again"})),
        (at(&c1, "name"), json!({"author": owner, "name": "Work"})),
        (at(&c1, "name"), json!({"author": owner})),
        (at(&c1, "name"), json!({"author": owner, "name": "   "})),
        (at(&c1, "name"), json!({"author": owner, "name": ["x"]})),
        (at(&version, "name"), json!({"author": owner, "name": "Via a version"})),
        (at(&old, "name"), json!({"author": owner, "name": "Newer name"})),
        (at("ent-nothing", "name"), json!({"author": owner, "name": "Ghost"})),
        (at(&binned, "name"), json!({"author": owner, "name": "Out of the bin"})),
        (at(&binned, "name"), json!({"author": owner, "name": "Binned"})),
        (at(&c2, "name"), json!({"author": coach, "name": "Coach's name"})),
        (at(&c2, "name"), json!({"author": "ent-nothing", "name": "x"})),
        // 34..: where it is listed
        (at(&c1, "archive"), json!({"author": owner, "op": "a1"})),
        (at(&c1, "archive"), json!({"author": owner, "op": "a1"})),
        (at(&c1, "archive"), json!({"author": owner})),
        (at(&c1, "unarchive"), json!({"author": owner, "because": "back to it"})),
        (at(&c1, "unarchive"), json!({"author": owner})),
        (at(&c1, "restore"), json!({"author": owner})),
        (at(&c1, "trash"), json!({"author": owner, "because": ""})),
        (at(&c1, "archive"), json!({"author": owner})),
        (at(&c1, "trash"), json!({"author": owner})),
        (at(&c1, "restore"), json!({"author": owner, "op": "rs1"})),
        (at(&c1, "restore"), json!({"author": owner, "op": "rs1"})),
        (at(&archived, "trash"), json!({"author": owner, "because": "done with it"})),
        (at(&archived, "unarchive"), json!({"author": owner})),
        (at(&binned, "restore"), json!({"author": owner})),
        (at(&c2, "archive"), json!({"author": owner, "because": 3})),
        (at(&c2, "archive"), json!({"because": "x"})),
        (at(&version, "archive"), json!({"author": owner})),
        (at("ent-nothing", "trash"), json!({"author": owner})),
        (at(&c2, "archive"), json!({"author": owner, "op": "a1"})),
        // 53..: production's open
        ("/api/conversations".into(), json!({"name": " Production ", "author": owner})),
        ("/api/conversations".into(), json!({"name": "Unjoined", "about": "why it exists"})),
        ("/api/conversations".into(), json!({"name": "About nothing", "about": null, "author": ""})),
        ("/api/conversations".into(), json!({"name": "   "})),
        ("/api/conversations".into(), json!({"name": 0})),
        ("/api/conversations".into(), json!({})),
        ("/api/conversations".into(), json!({"name": 5})),
        ("/api/conversations".into(), json!({"name": 2.5})),
        ("/api/conversations".into(), json!({"name": ["x"]})),
        ("/api/conversations".into(), json!({"name": {"x": 1}})),
        ("/api/conversations".into(), json!({"name": true})),
        // 64..: production's Topic
        (topics(&c2), json!({"name": " Caching ", "author": owner})),
        (topics(&c2), json!({"name": "Caching", "author": owner, "about": "a cache", "op": "t1"})),
        (topics(&c2), json!({"name": "Caching", "author": owner, "about": "a cache", "op": "t1"})),
        (topics(&c2), json!({"name": "Other", "author": owner, "op": "t1"})),
        (topics(&c2), json!({"name": "Zero key", "author": owner, "op": 0})),
        (topics(&c2), json!({"name": "Odd key", "author": owner, "op": 5})),
        (topics(&c2), json!({"name": "  ", "author": owner})),
        (topics(&c2), json!({"name": 7, "author": owner})),
        (topics(&c2), json!({"name": "Nobody's"})),
        (topics(&c2), json!({"name": "Ghost's", "author": "ent-nothing"})),
        (topics(&version), json!({"name": "In a version", "author": owner})),
        (topics(&binned), json!({"name": "In the bin", "author": owner})),
        (topics("ent-nothing"), json!({"name": "Nowhere", "author": owner})),
        (topics(&c1), json!({"name": "By the coach", "author": coach, "about": {"k": [1, 2.5]}})),
    ]);
    // Members and group (`cv.include`, `cv.group`).
    let p = |name: &str| ids["posts"][name].as_str().unwrap().to_owned();
    let members = |cid: &str| at(cid, "members");
    let group = || "/fluid/api/conversations/group".to_owned();
    let including = vec![
        // included, then again (already), then its own home, then mixed with refusals
        (members(&c1), json!({"author": owner, "add": [p("q1")]})),
        (members(&c1), json!({"author": owner, "add": [format!(" {} ", p("q1"))]})),
        (members(&c1), json!({"author": owner, "add": [p("p1")]})),
        (members(&c1), json!({"author": owner,
            "add": [p("q2"), "ent-nothing", coach.clone(), p("gone"), p("later_version"), p("q2")]})),
        // ended: its two filings there end with it; then nothing to end; then mixed
        (members(&c1), json!({"author": owner, "end": [p("filed")]})),
        (members(&c1), json!({"author": owner, "end": [p("filed")]})),
        (members(&c1), json!({"author": owner, "add": [p("q3")], "end": [p("q1"), p("p2")]})),
        // the door's refusals
        (members(&c1), json!({"author": owner})),
        (members(&c1), json!({"author": owner, "add": [], "end": null})),
        (members(&c1), json!({"author": owner, "add": p("q1")})),
        (members(&c1), json!({"author": owner, "add": [" "]})),
        (members(&c1), json!({"author": owner, "add": [1]})),
        (members(&c1), json!({"author": owner, "add": [p("q2"), p("q1")], "end": [p("q1"), p("q2")]})),
        (members(&c1), json!({"add": [p("q1")]})),
        (members(&c1), json!({"author": "ent-nothing", "add": [p("q1")]})),
        // where it cannot be written, and what is not a Conversation
        (members(&binned), json!({"author": owner, "add": [p("q1")]})),
        (members(&c1), json!({"author": owner, "add": [p("binned_post")]})),
        (members(&c1), json!({"author": owner, "end": [p("binned_post")]})),
        (members(&version), json!({"author": owner, "add": [p("q1")]})),
        (members("ent-nothing"), json!({"author": owner, "add": [p("q1")]})),
        (members(&archived), json!({"author": owner, "add": [p("q1")]})),
        // keyed: replayed, and the key reused for another request
        (members(&c2), json!({"author": owner, "add": [p("p2")], "op": "m-1"})),
        (members(&c2), json!({"author": owner, "add": [p("p2")], "op": "m-1"})),
        (members(&c2), json!({"author": owner, "add": [p("p1")], "op": "m-1"})),
        // group: named, keyed, the same post twice; replayed; provisional; refused
        (group(), json!({"author": owner, "posts": [p("p1"), p("q2"), p("p1")],
            "name": "  Bundle ", "op": "g-1"})),
        (group(), json!({"author": owner, "posts": [p("p1"), p("q2"), p("p1")],
            "name": "  Bundle ", "op": "g-1"})),
        (group(), json!({"author": coach, "posts": [p("q3")]})),
        (group(), json!({"author": owner, "posts": [p("q3")], "name": "   "})),
        (group(), json!({"author": owner, "posts": [p("p1"), "ent-nothing", coach.clone(), p("gone")]})),
        (group(), json!({"author": owner, "posts": []})),
        (group(), json!({"author": owner})),
        (group(), json!({"author": owner, "posts": [p("p1")], "name": 5})),
        (group(), json!({"posts": [p("p1")]})),
        (group(), json!({"author": owner, "posts": [p("p1"), p("binned_post")]})),
        (group(), json!({"author": owner, "posts": [p("later_version")]})),
    ];
    let first = script.len();
    script.extend(including.into_iter().enumerate().map(|(k, (path, body))| {
        let n = first + k;
        json!({"path": path, "body": body, "at": T0 + 86_400.0 * n as f64 + 0.25,
               "ids": (0..40).map(|i| format!("ent-cc{n:03}{i:02}")).collect::<Vec<_>>()})
    }));
    // Trash while work is in flight (`_flight`), at a time before the detached deadline.
    let busy = |name: &str| ids["busy"][name].as_str().unwrap().to_owned();
    let mut later = Vec::new();
    for name in [
        "running", "settled", "ended", "owner", "owner_answered", "delegated", "not_recovered",
        "recovered", "decision", "decision_owner", "resumed", "continued", "detached", "several",
    ] {
        later.push((at(&busy(name), "trash"), json!({"author": owner})));
    }
    later.push((at(&busy("running"), "archive"), json!({"author": owner})));
    later.push((at(&busy("running"), "trash"), json!({"author": owner, "op": "busy-1"})));
    later.push((at(&busy("running"), "trash"), json!({"author": owner, "op": "busy-1"})));
    let first = script.len();
    script.extend(numbered(later).into_iter().enumerate().map(|(k, mut step)| {
        step["at"] = json!(T0 + 0.5 * k as f64);
        let n = first + k;
        step["ids"] = json!((0..12).map(|i| format!("ent-cc{n:03}{i:02}")).collect::<Vec<_>>());
        step
    }));
    script
}

#[test]
fn conversation_commands_are_recorded_as_python_s_doors_record_them() {
    let (base, ids) = seeded("parity");
    let script = steps(&ids);
    let theirs = base.with_file_name("python");
    let ours = base.with_file_name("rust");
    copy(&base, &theirs);
    copy(&base, &ours);
    let steps_file = base.with_file_name("steps.json");
    std::fs::write(&steps_file, serde_json::to_string(&script).unwrap()).unwrap();
    let said: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        theirs.to_str().unwrap(),
        steps_file.to_str().unwrap(),
    ]))
    .unwrap();
    assert_eq!(script.len(), said.len());
    let (writer, task) = Writer::open(&ours, WriterConfig::default()).unwrap();
    for (step, python) in script.iter().zip(&said) {
        assert_eq!(&rust_answer(&writer, &ours, step), python, "{step}");
    }
    drop(writer);
    task.join();
    same_rows(&theirs, &ours);
    // The members and group steps exercised what they are named for.
    let including: Vec<u64> = script
        .iter()
        .zip(&said)
        .filter(|(step, _)| {
            let path = step["path"].as_str().unwrap();
            path.ends_with("/members") || path.ends_with("/group")
        })
        .map(|(_, answer)| answer["status"].as_u64().unwrap())
        .collect();
    assert_eq!(
        including,
        [
            // (`binned` was restored and `archived` trashed by the steps above)
            200, 200, 422, 200, 200, 422, 200, 400, 400, 400, 400, 400, 400, 400, 422, 200, 409,
            409, 422, 422, 409, 200, 200, 422, 201, 200, 201, 201, 422, 400, 400, 400, 400, 409,
            422,
        ],
        "{:?}",
        said.iter().filter(|a| a["status"] != 200 || a["body"].get("added").is_some()).collect::<Vec<_>>()
    );
    let body_of = |n: usize| {
        &said[script
            .iter()
            .enumerate()
            .filter(|(_, s)| s["path"].as_str().unwrap().ends_with("/members"))
            .nth(n)
            .unwrap()
            .0]["body"]
    };
    assert_eq!(body_of(1)["added"][0]["already"], true);
    assert_eq!(body_of(3)["refused"].as_array().unwrap().len(), 4);
    assert_eq!(body_of(4)["ended"][0]["unfiled"], 2);
    assert_eq!(body_of(22)["replayed"], true);
    // The Trash steps exercised what they are named for (both sides answered alike above).
    let trashed: Vec<(&str, u64, &Value)> = said[said.len() - 17..]
        .iter()
        .zip([
            "running", "settled", "ended", "owner", "owner_answered", "delegated",
            "not_recovered", "recovered", "decision", "decision_owner", "resumed", "continued",
            "detached", "several", "archive", "trash-archived", "trash-replay",
        ])
        .map(|(answer, name)| (name, answer["status"].as_u64().unwrap(), &answer["body"]))
        .collect();
    for (name, status, body) in &trashed {
        eprintln!("{name}: {status} {body}");
    }
    let refused = |name: &str, field: &str| {
        let (_, status, body) = trashed.iter().find(|(n, _, _)| *n == name).unwrap();
        assert_eq!(*status, 422, "{name}: {body}");
        assert_eq!(body["code"], "work-in-flight", "{name}: {body}");
        assert!(body[field].as_u64().unwrap() > 0, "{name}: {body}");
    };
    for (name, field) in [
        ("running", "running"), ("owner", "waiting"), ("delegated", "running"),
        ("recovered", "running"), ("decision", "pending"), ("decision_owner", "waiting"),
        ("resumed", "running"), ("continued", "running"), ("detached", "pending"),
        ("several", "running"), ("several", "waiting"), ("several", "pending"),
        ("trash-archived", "running"),
    ] {
        refused(name, field);
    }
    for name in ["settled", "ended", "owner_answered"] {
        let (_, status, body) = trashed.iter().find(|(n, _, _)| *n == name).unwrap();
        assert_eq!(*status, 200, "{name}: {body}");
    }
}

/// The best of five: Trash refused in a Conversation with every kind of work in flight (the walk at
/// its widest, rolled back), and Trash and Restore of one whose work is settled.
fn timed_trash(writer: &Writer, root: &Path, ids: &Value, phase: &str) -> std::time::Duration {
    let owner = ids["owner"].as_str().unwrap();
    let mut best = std::time::Duration::MAX;
    for attempt in 0..5 {
        let started = std::time::Instant::now();
        for (name, verb, want) in [
            ("several", "trash", 422),
            ("ended", "trash", 200),
            ("ended", "restore", 200),
        ] {
            let cid = ids["busy"][name].as_str().unwrap();
            let step = json!({"path": format!("/fluid/api/conversations/{cid}/{verb}"),
                "body": {"author": owner}, "at": T0 + attempt as f64,
                "ids": [format!("opr-{phase}-{attempt}-{name}-{verb}")]});
            let got = rust_answer(writer, root, &step);
            assert_eq!(got["status"], want, "{phase}: {got}");
        }
        best = best.min(started.elapsed());
    }
    best
}

#[test]
fn trash_s_walk_costs_the_same_over_tenfold_unrelated_history() {
    let (root, ids) = seeded("tenfold");
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let small = timed_trash(&writer, &root, &ids, "small");
    drop(writer);
    task.join();
    let grown: Value = serde_json::from_str(&side(&["grow", root.to_str().unwrap(), "2000"])).unwrap();
    assert_eq!(grown["requests"], 2000);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let large = timed_trash(&writer, &root, &ids, "large");
    drop(writer);
    task.join();
    eprintln!("Trash's walk: {small:?} -> {large:?} over 2,000 unrelated requests and runs");
    assert!(
        large <= small.saturating_mul(10).max(std::time::Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

/// The best of five: a post included and its inclusion ended (members), and a group opened.
fn timed_members(writer: &Writer, root: &Path, ids: &Value, phase: &str) -> std::time::Duration {
    let owner = ids["owner"].as_str().unwrap();
    let c1 = ids["c1"].as_str().unwrap();
    let q1 = ids["posts"]["q1"].as_str().unwrap();
    let mut best = std::time::Duration::MAX;
    for attempt in 0..5 {
        let started = std::time::Instant::now();
        for (k, (path, body, want)) in [
            (format!("/fluid/api/conversations/{c1}/members"), json!({"author": owner, "add": [q1]}), 200),
            (format!("/fluid/api/conversations/{c1}/members"), json!({"author": owner, "end": [q1]}), 200),
            ("/fluid/api/conversations/group".to_owned(), json!({"author": owner, "posts": [q1]}), 201),
        ]
        .into_iter()
        .enumerate()
        {
            let step = json!({"path": path, "body": body, "at": T0 + attempt as f64,
                "ids": (0..12).map(|i| format!("opr-{phase}-{attempt}-{k}-{i}")).collect::<Vec<_>>()});
            let got = rust_answer(writer, root, &step);
            assert_eq!(got["status"], want, "{phase}: {got}");
        }
        best = best.min(started.elapsed());
    }
    best
}

#[test]
fn members_and_group_cost_the_same_over_tenfold_unrelated_history() {
    let (root, ids) = seeded("members-tenfold");
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let small = timed_members(&writer, &root, &ids, "small");
    drop(writer);
    task.join();
    let grown: Value = serde_json::from_str(&side(&["grow", root.to_str().unwrap(), "2000"])).unwrap();
    assert_eq!(grown["requests"], 2000);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let large = timed_members(&writer, &root, &ids, "large");
    drop(writer);
    task.join();
    eprintln!("members and group: {small:?} -> {large:?} over 2,000 unrelated requests and runs");
    assert!(
        large <= small.saturating_mul(10).max(std::time::Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn trash_refusal_words_are_python_s() {
    use conversation_commands::trash_refusal_words as words;
    assert_eq!(words(1, 0, 0), "1 run still working. Stop or finish them first.");
    assert_eq!(
        words(2, 3, 1),
        "2 runs still working, 1 still waiting on other work or answers and 3 waiting for you. Stop or finish them first."
    );
    assert_eq!(words(0, 1, 0), "1 waiting for you. Stop or finish them first.");
}

#[test]
fn a_provisional_name_is_the_utc_second() {
    assert_eq!(
        conversation_commands::provisional_name(1_900_000_200.99),
        "Unnamed 2030-03-17T17:50:00Z"
    );
    assert_eq!(conversation_commands::provisional_name(0.0), "Unnamed 1970-01-01T00:00:00Z");
    assert_eq!(
        conversation_commands::provisional_name(951_782_400.0),
        "Unnamed 2000-02-29T00:00:00Z"
    );
}
