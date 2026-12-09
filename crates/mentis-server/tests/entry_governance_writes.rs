//! Generic entry governance writes against Python's route, including response bytes and every DB
//! row after each seeded decision sequence.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::entry_governance_writes;
use mentis_server::governance_writes::Decision;
use serde_json::{Value, json};

const T0: f64 = 1_900_000_800.25;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names Python");
    let mut command = Command::new(exe);
    command
        .current_dir(root())
        .env("PYTHONPATH", root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    command
}

fn ran(command: &mut Command) -> String {
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn side(args: &[&str]) -> String {
    ran(python()
        .arg(root().join("crates/mentis-server/tests/support/entry_governance_writes_side.py"))
        .args(args))
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target)
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let code = "import sqlite3,sys,json\nc=sqlite3.connect(sys.argv[1]);o={}\n\
def e(x): return {'$bytes':x.hex()} if isinstance(x,bytes) else str(x)\n\
for (t,) in c.execute(\"select name from sqlite_master where type='table'\"):\n o[t]=sorted(json.dumps(list(r),default=e) for r in c.execute(f'select * from \"{t}\"'))\n\
print(json.dumps(o))";
    serde_json::from_str(&ran(python()
        .arg("-c")
        .arg(code)
        .arg(root.join("corpus.db"))))
    .unwrap()
}

fn numbered(requests: Vec<(String, Value)>) -> Vec<Value> {
    requests
        .into_iter()
        .enumerate()
        .map(|(n, (path, body))| {
            json!({
                "path": path, "body": body, "at": T0 + n as f64,
                "ids": (0..24).map(|i| format!("opr-6ov9{n:04}{i:04}")).collect::<Vec<_>>()
            })
        })
        .collect()
}

fn steps(ids: &Value) -> Vec<Value> {
    let id = |name: &str| ids[name].as_str().unwrap().to_owned();
    let on = |name: &str, act: &str| format!("/api/entries/{}/{act}", id(name));
    numbered(vec![
        (
            on("establish", "establish"),
            json!({"attributed_to": id("agent")}),
        ),
        (
            on("agent", "supersede"),
            json!({"attributed_to": id("owner"), "replacement": id("owner")}),
        ),
        (
            on("conversation", "establish-replacement"),
            json!({"attributed_to": id("owner"), "replacement": id("other_conversation")}),
        ),
        (
            on("old", "supersede"),
            json!({"attributed_to": id("owner"), "because": "replace both", "replacement": id("successor"), "also_replaces": [id("deleted_also")]}),
        ),
        (
            on("establish", "establish"),
            json!({"attributed_to": id("agent"), "because": "agent may not"}),
        ),
        (
            on("adopt", "adopt"),
            json!({"attributed_to": id("agent"), "because": "agent may not"}),
        ),
        (
            on("adopt", "adopt"),
            json!({"attributed_to": id("owner"), "because": "owner accepts"}),
        ),
        (
            on("brain_rule", "adopt"),
            json!({"attributed_to": id("owner"), "because": "owner accepts everywhere", "scope": {"whole_brain": true}}),
        ),
        (
            on("decline", "decline"),
            json!({"attributed_to": id("owner"), "because": "owner declines", "request": id("decline_request")}),
        ),
        (
            on("establish", "establish"),
            json!({"attributed_to": id("owner"), "because": "owner establishes"}),
        ),
        (
            on("old", "supersede"),
            json!({"attributed_to": id("owner"), "because": "new is better", "replacement": id("successor")}),
        ),
        (
            on("challenged", "set-aside"),
            json!({"attributed_to": id("owner"), "because": "objection does not hold", "dispute": id("dispute")}),
        ),
        (
            on("replacement_old", "establish-replacement"),
            json!({"attributed_to": id("owner"), "because": "proposal accepted", "replacement": id("replacement")}),
        ),
        // delivery-fix F1: the level and condition are carried; a replacement already placed at
        // another level refuses the whole act; supersede compares levels; a Persona's new
        // version carries what is placed on it at its level.
        (
            on("placed_old", "establish-replacement"),
            json!({"attributed_to": id("owner"), "because": "proposal accepted", "replacement": id("placed_new")}),
        ),
        (
            on("clash_old", "establish-replacement"),
            json!({"attributed_to": id("owner"), "because": "proposal accepted", "replacement": id("clash_new")}),
        ),
        (
            on("level_old", "supersede"),
            json!({"attributed_to": id("owner"), "because": "full now", "replacement": id("level_new")}),
        ),
        (
            on("persona_old", "establish-replacement"),
            json!({"attributed_to": id("owner"), "because": "proposal accepted", "replacement": id("persona_new")}),
        ),
        // delivery-fix F2: a scope's level is honoured; scopes adoption cannot honour are
        // refused naming why; a candidate's own placement is kept.
        (
            on("scoped", "adopt"),
            json!({"attributed_to": id("owner"), "because": "adopted with a level",
                   "scope": {"where": id("conversation"), "delivery": "conditional", "when": "releasing"}}),
        ),
        (
            on("bad_scope", "adopt"),
            json!({"attributed_to": id("owner"), "because": "unread key",
                   "scope": {"applies_to": "everything", "scope": "brain_wide"}}),
        ),
        (
            on("bad_scope", "adopt"),
            json!({"attributed_to": id("owner"), "because": "places nothing",
                   "scope": {"whole_brain": false, "delivery": "conditional", "when": "x"}}),
        ),
        (
            on("bad_scope", "adopt"),
            json!({"attributed_to": id("owner"), "because": "too long",
                   "scope": {"whole_brain": true, "delivery": "conditional", "when": "w".repeat(241)}}),
        ),
        (
            on("held_cand", "adopt"),
            json!({"attributed_to": id("owner"), "because": "names a held place at another level",
                   "scope": {"where": id("conversation")}}),
        ),
        (
            on("held_cand", "adopt"),
            json!({"attributed_to": id("owner"), "because": "keeps its own placement"}),
        ),
    ])
}

#[test]
fn six_owner_entry_governance_actions_match_python_bytes_and_rows() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("npgov-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let seed = base.join("seed");
    let ids: Value = serde_json::from_str(&side(&["seed", seed.to_str().unwrap()])).unwrap();
    let theirs = base.join("python");
    let ours = base.join("rust");
    copy(&seed, &theirs);
    copy(&seed, &ours);
    let script = steps(&ids);
    let step_file = base.join("steps.json");
    std::fs::write(&step_file, serde_json::to_vec(&script).unwrap()).unwrap();
    let expected: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        theirs.to_str().unwrap(),
        step_file.to_str().unwrap(),
    ]))
    .unwrap();
    let (writer, task) = Writer::open(&ours, WriterConfig::default()).unwrap();
    let mut said: Vec<(String, String)> = Vec::new();
    for (step, python) in script.iter().zip(&expected) {
        let body = pyjson::loads(&step["body"].to_string()).unwrap();
        let asked = entry_governance_writes::asked(step["path"].as_str().unwrap(), &body).unwrap();
        let mut ids = step["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
            .into_iter();
        let decision = entry_governance_writes::run(
            &writer,
            asked,
            ours.clone(),
            step["at"].as_f64().unwrap(),
            Box::new(move |_| ids.next().unwrap()),
        )
        .unwrap();
        let (status, body) = match decision {
            Decision::Answered(body) => (200, body),
            Decision::Refused(body) => (200, body),
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(status, python["status"].as_u64().unwrap(), "{step}");
        assert_eq!(
            body.dumps(),
            python["body_raw"].as_str().unwrap(),
            "response bytes: {step}"
        );
        said.push((step["body"]["because"].as_str().unwrap_or("").to_owned(), body.dumps()));
    }
    // delivery-fix F1/F2: what the new steps must say, beside being Python's.
    let answer = |because: &str, nth: usize| {
        said.iter()
            .filter(|(b, _)| b == because)
            .nth(nth)
            .map(|(_, body)| body.clone())
            .unwrap()
    };
    assert!(!answer("proposal accepted", 1).contains("\"error\""), "{}", answer("proposal accepted", 1));
    assert!(answer("proposal accepted", 2).contains("different delivery levels or conditions"));
    assert!(answer("full now", 0).contains("at a different delivery level or condition"));
    assert!(!answer("proposal accepted", 3).contains("\"error\""), "{}", answer("proposal accepted", 3));
    assert!(!answer("adopted with a level", 0).contains("\"error\""));
    assert!(answer("unread key", 0).contains("scope says \\\"applies_to\\\""), "{}", answer("unread key", 0));
    assert!(answer("places nothing", 0).contains("whole_brain, when given, is true"));
    assert!(answer("too long", 0).contains("at most 240 characters"));
    assert!(answer("names a held place at another level", 0).contains("already placed at reference"));
    assert!(!answer("keeps its own placement", 0).contains("\"error\""));
    drop(writer);
    task.join();
    let (rust, python) = (rows(&ours), rows(&theirs));
    assert_eq!(
        rust.keys().collect::<Vec<_>>(),
        python.keys().collect::<Vec<_>>()
    );
    for (table, expected) in &python {
        assert_eq!(rust[table].len(), expected.len(), "{table} row count");
        for (n, (actual, expected)) in rust[table].iter().zip(expected).enumerate() {
            assert_eq!(actual, expected, "{table} row {n}");
        }
    }
}
