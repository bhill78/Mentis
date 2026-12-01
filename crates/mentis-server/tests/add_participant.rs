//! Bringing a Participant into a Conversation (`mentis_server::add_participant` on the M2 writer)
//! against Python's route (`web._routes`): one script on two copies of one seeded Brain, the same
//! status and answer for every request, and every row of every table the same, chain hashes
//! included. Then: what Rust doesn't own, with nothing written, and the cost against unrelated
//! history.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::add_participant::{self, Decision};
use serde_json::{Value, json};

/// After everything the seed wrote at the real clock.
const T0: f64 = 1_900_000_100.5;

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
    c.arg(repo_root().join("crates/mentis-server/tests/support/add_participant_side.py"))
        .args(args);
    ran(c)
}

fn seeded(name: &str) -> (PathBuf, Value) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("add-participant-{name}-{}", std::process::id()));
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

/// Every row of every table.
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
        .arg(root.join("corpus.db"));
    serde_json::from_str(&ran(c)).unwrap()
}

/// What this door decided for a step, as the route answers it.
fn decide(writer: &Writer, root: &Path, step: &Value) -> Option<Decision> {
    let body = pyjson::loads(&step["body"].to_string()).unwrap();
    let asked = add_participant::asked(step["conversation"].as_str().unwrap(), &body)?;
    let mut ids = step["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap().to_owned())
        .collect::<Vec<_>>()
        .into_iter();
    Some(
        add_participant::run(
            writer,
            asked,
            root.to_path_buf(),
            step["at"].as_f64().unwrap(),
            Box::new(move |_| ids.next().expect("an id the step gave")),
        )
        .unwrap_or_else(|error| panic!("{error}: {step}")),
    )
}

fn rust_answer(writer: &Writer, root: &Path, step: &Value) -> Value {
    match decide(writer, root, step) {
        Some(Decision::Answered(body)) => {
            json!({"status": 200, "body": serde_json::from_str::<Value>(&body.dumps()).unwrap()})
        }
        Some(Decision::NotWritable(body)) => {
            json!({"status": 409, "body": serde_json::from_str::<Value>(&body.dumps()).unwrap()})
        }
        other => panic!("a request the door owns was {other:?}: {step}"),
    }
}

fn numbered(requests: Vec<(String, Value)>) -> Vec<Value> {
    requests
        .into_iter()
        .enumerate()
        .map(|(n, (conversation, body))| {
            json!({"conversation": conversation, "body": body, "at": T0 + n as f64,
                   "ids": (0..8).map(|i| format!("ent-step{n:03}{i:02}")).collect::<Vec<_>>()})
        })
        .collect()
}

fn steps(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (c1, c2, binned, owner) = (s("c1"), s("c2"), s("binned"), s("owner"));
    let keyed = |alias: &str, op: &str| json!({"alias": alias, "author": owner, "op": op});
    let long = "x".repeat(201);
    numbered(vec![
        // a first one, the same again, the same elsewhere, and as the composer spells it
        (
            c1.clone(),
            json!({"alias": "@Helper", "about": "an agent \u{e9}"}),
        ),
        (c1.clone(), json!({"alias": "@Helper"})),
        (c2.clone(), json!({"alias": "Helper"})),
        (c1.clone(), json!({"alias": "  Second_agent-2  ", "op": ""})),
        (c1.clone(), json!({"alias": ""})),
        (c1.clone(), json!({})),
        (c1.clone(), json!({"alias": " @ "})),
        // two of one name: the first; a renamed one by its current name
        (c1.clone(), json!({"alias": "@Ada"})),
        (c1.clone(), json!({"alias": "@Admiral"})),
        (c1.clone(), json!({"alias": "@Quill"})),
        // under a key: once, replayed, another request refused, and who it is by
        (c1.clone(), keyed("@Keyed", "k1")),
        (c1.clone(), keyed("@Keyed", "k1")),
        (c1.clone(), keyed("@Other", "k1")),
        (c2.clone(), keyed("@Keyed", "k1")),
        (c2.clone(), keyed("@Keyed", "k2")),
        (c1.clone(), json!({"alias": "@Nobody", "op": "k3"})),
        (
            c1.clone(),
            json!({"alias": "@Nobody", "op": "k3", "author": "  "}),
        ),
        (
            c1.clone(),
            json!({"alias": "@Nobody", "op": "k3", "author": 7}),
        ),
        (
            c1.clone(),
            json!({"alias": "@Nobody", "op": "k3", "author": "ent-nothing"}),
        ),
        (
            c1.clone(),
            json!({"alias": "@Nobody", "op": 5, "author": owner}),
        ),
        (
            c1.clone(),
            json!({"alias": "@Nobody", "op": "   ", "author": owner}),
        ),
        (
            c1.clone(),
            json!({"alias": "@Nobody", "op": long, "author": owner}),
        ),
        // former, ill-formed and reserved names, new and held; a refusal is kept under its key
        (c1.clone(), json!({"alias": "@Grace"})),
        (c1.clone(), json!({"alias": "@HOPPER"})),
        (c1.clone(), json!({"alias": "@codex"})),
        (c1.clone(), json!({"alias": "@bad name!"})),
        (c1.clone(), json!({"alias": "@9lives"})),
        (c1.clone(), json!({"alias": "@@twice"})),
        (c1.clone(), json!({"alias": "@a b.c,d'e\"f(g)h\ti\u{1}"})),
        (c1.clone(), json!({"alias": "@Gemini"})),
        (c1.clone(), json!({"alias": "@Co-dex_CLI"})),
        (c1.clone(), json!({"alias": "@9 gpt"})),
        (c1.clone(), json!({"alias": "@claude"})),
        (c1.clone(), json!({"alias": "@old name"})),
        (c1.clone(), keyed("@AGY", "k4")),
        (c1.clone(), keyed("@AGY", "k4")),
        (c1.clone(), keyed("@Grace", "k5")),
        // a version of a Conversation is none of its own
        (s("version"), json!({"alias": "@Helper"})),
        (s("version"), json!({"alias": ""})),
        (s("old"), json!({"alias": "@Helper"})),
        // Trash: somebody already there is answered; joining is refused, which leaves a new
        // Participant behind without a key and nothing under one
        (binned.clone(), json!({"alias": "@Ada"})),
        (binned.clone(), keyed("@Keptout", "k6")),
        (binned.clone(), keyed("@Keptout", "k6")),
        (binned.clone(), json!({"alias": "@Left"})),
        (c1.clone(), json!({"alias": "@Left"})),
        (binned.clone(), json!({"alias": "@Helper"})),
        (binned, json!({"alias": "@claude"})),
    ])
}

#[test]
fn bringing_a_participant_in_is_recorded_as_python_s_route_records_it() {
    let (base, ids) = seeded("parity");
    let script = steps(&ids);
    let theirs = base.with_file_name("python");
    let ours = base.with_file_name("rust");
    copy(&base, &theirs);
    copy(&base, &ours);
    let steps_file = base.with_file_name("steps.json");
    std::fs::write(&steps_file, serde_json::to_vec(&script).unwrap()).unwrap();
    let said: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        theirs.to_str().unwrap(),
        steps_file.to_str().unwrap(),
    ]))
    .unwrap();
    assert_eq!(said.len(), script.len());
    let (writer, task) = Writer::open(&ours, WriterConfig::default()).unwrap();
    for (step, python) in script.iter().zip(&said) {
        assert_eq!(&rust_answer(&writer, &ours, step), python, "{step}");
    }
    drop(writer);
    task.join();
    let (python, rust) = (rows(&theirs), rows(&ours));
    assert_eq!(
        python.keys().collect::<Vec<_>>(),
        rust.keys().collect::<Vec<_>>()
    );
    for (table, theirs) in &python {
        for (theirs, ours) in theirs.iter().zip(&rust[table]) {
            assert_eq!(theirs, ours, "one {table} row, column for column");
        }
        assert_eq!(
            theirs.len(),
            rust[table].len(),
            "the same number of {table} rows"
        );
    }
    // the script wrote Participants, joins and key acts; it is not vacuous
    assert!(said.iter().filter(|a| a["body"]["created"] == true).count() >= 3);
    assert!(said.iter().any(|a| a["body"]["replayed"] == true));
    assert!(said.iter().any(|a| a["status"] == 409));
}

#[test]
fn what_the_door_does_not_own_writes_nothing() {
    let (base, ids) = seeded("forwards");
    let c1 = ids["c1"].as_str().unwrap().to_owned();
    let before = rows(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let unread = numbered(vec![
        (c1.clone(), json!(["@Helper"])),
        (c1.clone(), json!({"alias": "@Jos\u{e9}"})),
        (c1.clone(), json!({"alias": 5})),
        (c1.clone(), json!({"alias": "@Helper", "about": null})),
    ]);
    for step in &unread {
        assert_eq!(decide(&writer, &base, step), None, "{step}");
    }
    let forwarded = numbered(vec![
        ("ent-nothing".to_owned(), json!({"alias": "@Helper"})),
        (
            ids["owner"].as_str().unwrap().to_owned(),
            json!({"alias": "@Helper"}),
        ),
    ]);
    for step in &forwarded {
        assert!(
            matches!(decide(&writer, &base, step), Some(Decision::Forward(_))),
            "{step}"
        );
    }
    drop(writer);
    task.join();
    assert_eq!(before, rows(&base), "nothing was written");
}

#[test]
fn bringing_a_participant_in_costs_the_same_over_tenfold_unrelated_history() {
    let (base, ids) = seeded("tenfold");
    let c1 = ids["c1"].as_str().unwrap().to_owned();
    let owner = ids["owner"].as_str().unwrap().to_owned();
    let spent = |phase: &str| {
        let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
        let steps = Arc::new(AtomicU64::new(0));
        let counter = steps.clone();
        writer.run(move |tx| tx.meter_work(counter)).unwrap();
        let mut least = u64::MAX;
        for attempt in 0..5 {
            // a replay of one key and a first send of another: no new Participant, so the count
            // moves with the record's history and not with how many Participants this test made
            let step = json!({"conversation": c1, "at": T0 + f64::from(attempt),
                "body": {"alias": "@Ada", "author": owner, "op": format!("{phase}-{attempt}")},
                "ids": (0..4).map(|i| format!("{phase}-{attempt}-{i}")).collect::<Vec<_>>()});
            let before = steps.load(Ordering::Relaxed);
            for _ in 0..2 {
                assert!(matches!(
                    decide(&writer, &base, &step),
                    Some(Decision::Answered(_))
                ));
            }
            least = least.min(steps.load(Ordering::Relaxed) - before);
        }
        drop(writer);
        task.join();
        least
    };
    let small = spent("small");
    let mut grow = python();
    grow.arg(repo_root().join("crates/mentis-server/tests/support/object_reads_side.py"))
        .arg("grow-unrelated")
        .arg(&base)
        .arg("2000");
    let grown: Value = serde_json::from_str(&ran(grow)).unwrap();
    assert_eq!(grown["turns"], 2_000);
    let large = spent("large");
    eprintln!("add participant over +2000 unrelated Turns: {small} -> {large} instructions");
    assert!(
        large <= small + small / 4,
        "the work grew with unrelated history: {small} -> {large} instructions"
    );
}
