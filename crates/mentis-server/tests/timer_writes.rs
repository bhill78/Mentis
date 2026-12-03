//! Owner timer marks, byte for byte and row for row against Python.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use mentis_ops::window::Window;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::timer_writes::{self, Decision};
use serde_json::{Value, json};

const T0: f64 = 1_900_003_000.5;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}
fn fixtures() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("fixtures"))
}
fn python() -> Command {
    let mut command =
        Command::new(std::env::var_os("MENTIS_PARITY_PYTHON").expect("oracle"));
    command
        .current_dir(root())
        .env("PYTHONPATH", root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env(
            "MENTIS_FLUID_DIST",
            fixtures().join("py-b8e324c/apps/fluid-web/dist"),
        );
    command
}
fn ran(mut command: Command) -> String {
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}
fn side(args: &[&str]) -> String {
    let mut command = python();
    command
        .arg(root().join("crates/mentis-server/tests/support/timer_writes_side.py"))
        .args(args);
    ran(command)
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
fn rows(brain: &Path) -> BTreeMap<String, Vec<String>> {
    let mut command = python();
    command.arg("-c").arg("import sqlite3,sys,json\nc=sqlite3.connect(sys.argv[1])\nout={}\ndef enc(x): return {'$bytes':x.hex()} if isinstance(x,bytes) else str(x)\nfor (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n out[t]=sorted(json.dumps(list(r),default=enc) for r in c.execute(f'SELECT * FROM \"{t}\"'))\nprint(json.dumps(out))").arg(brain.join("corpus.db"));
    serde_json::from_str(&ran(command)).unwrap()
}
fn ids(n: usize) -> Vec<Value> {
    (0..16)
        .map(|i| Value::String(format!("ent-tmr{n:03}{i:05}")))
        .collect()
}

#[test]
fn owner_timer_marks_match_python() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("timer-writes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base");
    let mut create = python();
    create
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&base);
    ran(create);
    let seed: Value = serde_json::from_str(&side(&["seed", base.to_str().unwrap()])).unwrap();
    let post = seed["post"].as_str().unwrap();
    let bodies = vec![
        json!({"action":"start","op":"start"}),
        json!({"action":"start","op":"start"}),
        json!({"action":"start","op":"start-again"}),
        json!({"action":"stop","reason":"done","op":"stop"}),
        json!({"action":"stop","reason":"done","op":"stop"}),
        json!({"action":"continue","op":"continue-stopped"}),
        json!({"action":"wrong","op":"wrong"}),
        json!({"action":"start","at":"2030-01-01T00:00:00Z","op":"start-at"}),
    ];
    let steps: Vec<Value> = bodies
        .into_iter()
        .enumerate()
        .map(|(n, body)| {
            json!({"post":post,"block":"focus","body":body,"at":T0+n as f64,"ids":ids(n)})
        })
        .collect();
    let theirs = dir.join("python");
    let ours = dir.join("rust");
    copy(&base, &theirs);
    copy(&base, &ours);
    let file = dir.join("steps.json");
    std::fs::write(&file, serde_json::to_vec(&steps).unwrap()).unwrap();
    let expected: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        theirs.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();
    let window = Arc::new(Window::new(
        &ours,
        &fixtures().join("py-b8e324c/apps/fluid-web/dist"),
    ));
    let bundle = Arc::new(window.bundle().unwrap());
    let (writer, task) = Writer::open(&ours, WriterConfig::default()).unwrap();
    for (step, want) in steps.iter().zip(&expected) {
        let mut fresh = step["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
            .into_iter();
        let got = timer_writes::run(
            &writer,
            step["post"].as_str().unwrap().to_owned(),
            step["block"].as_str().unwrap().to_owned(),
            step["body"].clone(),
            ours.clone(),
            step["at"].as_f64().unwrap(),
            Box::new(move |_| fresh.next().unwrap()),
            window.clone(),
            bundle.clone(),
        )
        .unwrap();
        let Decision::Answered(answer) = got else {
            panic!("not owned: {step}")
        };
        let got = json!({"status":answer.status,"answer":serde_json::from_str::<Value>(&answer.body.dumps()).unwrap()});
        assert_eq!(&got, want, "{step}");
    }
    drop(writer);
    task.join();
    let (expected_rows, got_rows) = (rows(&theirs), rows(&ours));
    for (table, expected) in expected_rows {
        let got = &got_rows[&table];
        if expected != *got {
            let first = expected
                .iter()
                .zip(got)
                .position(|(a, b)| a != b)
                .unwrap_or(expected.len().min(got.len()));
            panic!(
                "table {table}, row {first}:\npython={}\nrust={}\nlengths {} != {}",
                expected.get(first).map_or("<none>", String::as_str),
                got.get(first).map_or("<none>", String::as_str),
                expected.len(),
                got.len()
            );
        }
    }
}
