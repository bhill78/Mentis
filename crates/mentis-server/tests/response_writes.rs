//! Owner response-set writes, byte-for-byte and row-for-row against Python.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use mentis_ops::window::Window;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::fluid_commands::{self, Decision};
use serde_json::{Value, json};

const T0: f64 = 1_900_002_000.5;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}
fn fixtures() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("fixtures"))
}
fn python() -> Command {
    let mut c = Command::new(std::env::var_os("MENTIS_PARITY_PYTHON").expect("oracle"));
    c.current_dir(root())
        .env("PYTHONPATH", root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env(
            "MENTIS_FLUID_DIST",
            fixtures().join("py-b8e324c/apps/fluid-web/dist"),
        );
    c
}
fn ran(mut c: Command) -> String {
    let out = c.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}
fn side(args: &[&str]) -> String {
    let mut c = python();
    c.arg(root().join("crates/mentis-server/tests/support/response_writes_side.py"))
        .args(args);
    ran(c)
}
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &target)
        } else {
            std::fs::copy(e.path(), target).unwrap();
        }
    }
}
fn rows(brain: &Path) -> BTreeMap<String, Vec<String>> {
    let mut c = python();
    c.arg("-c").arg("import sqlite3,sys,json\nc=sqlite3.connect(sys.argv[1])\nout={}\ndef enc(x): return {'$bytes':x.hex()} if isinstance(x,bytes) else str(x)\nfor (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n out[t]=sorted(json.dumps(list(r),default=enc) for r in c.execute(f'SELECT * FROM \"{t}\"'))\nprint(json.dumps(out))").arg(brain.join("corpus.db"));
    serde_json::from_str(&ran(c)).unwrap()
}
fn ids(n: usize) -> Vec<Value> {
    (0..20)
        .map(|i| Value::String(format!("ent-rsp{n:03}{i:05}")))
        .collect()
}

#[test]
fn owner_form_writes_match_python() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("response-writes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base");
    let mut c = python();
    c.arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&base);
    ran(c);
    let seed: Value = serde_json::from_str(&side(&["seed", base.to_str().unwrap()])).unwrap();
    let s = |k: &str| seed[k].as_str().unwrap().to_owned();
    let main = s("main");
    let move_set = s("move");
    let post = s("post");
    let shown = s("shown");
    let interp = s("interpretation");
    let change_interp = s("change_interpretation");
    let decline_interp = s("decline_interpretation");
    let answer_id = ids(3)[0].as_str().unwrap().to_owned();
    let steps=vec![
        json!({"path":"/fluid/api/response-sets","body":{"block":"plan","op":"bad-open"}}),
        json!({"path":"/fluid/api/response-sets","body":{"post":post,"block":"plan","op":"open-again"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/answers"),"body":{"value":"no field","op":"bad-answer"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/answers"),"body":{"field":"choice","value":"yes","op":"answer-choice"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/answers"),"body":{"field":"choice","value":"yes","op":"answer-choice"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/own-words"),"body":{"text":"The owner's exact words.","op":"words"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/show"),"body":{"conversation":shown,"op":"show-there"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/ready"),"body":{"seen":[answer_id],"op":"ready"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/start-new"),"body":{"copy":"not a list","op":"bad-start"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/start-new"),"body":{"copy":true,"conversation":shown,"op":"start"}}),
        json!({"path":format!("/fluid/api/response-sets/{move_set}/move"),"body":{"confirm":"yes","op":"bad-move"}}),
        json!({"path":format!("/fluid/api/response-sets/{move_set}/move"),"body":{"op":"move"}}),
        json!({"path":format!("/fluid/api/interpretations/{interp}/confirm"),"body":{"replaces":[],"op":"confirm"}}),
        json!({"path":format!("/fluid/api/interpretations/{change_interp}/change"),"body":{"value":"maybe","op":"change"}}),
        json!({"path":format!("/fluid/api/interpretations/{decline_interp}/decline"),"body":{"reason":"not what I meant","op":"decline"}}),
        json!({"path":format!("/fluid/api/interpretations/{decline_interp}/decline"),"body":{"reason":"not what I meant","op":"decline"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/send-back"),"body":{"op":"send-back"}}),
    ].into_iter().enumerate().map(|(n,mut step)| { step["at"]=json!(T0+n as f64); step["ids"]=Value::Array(ids(n)); step }).collect::<Vec<_>>();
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
    for (step, want) in steps.iter().zip(expected.iter()) {
        let mut fresh = step["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
            .into_iter();
        let cmd = fluid_commands::parse_path(step["path"].as_str().unwrap()).unwrap();
        let got = fluid_commands::run(
            &writer,
            cmd,
            step["body"].clone(),
            ours.clone(),
            step["at"].as_f64().unwrap(),
            Box::new(move |_| fresh.next().unwrap()),
            None,
            Some(window.clone()),
            Some(bundle.clone()),
        )
        .unwrap();
        let got = match got {
            Decision::Done(done) => {
                json!({"status":200,"answer":serde_json::from_str::<Value>(&done.body.dumps()).unwrap(),"dispatch":done.dispatch.iter().map(|(e,s)|json!([e,s.because,s.work])).collect::<Vec<_>>()})
            }
            Decision::Refused { status, body } | Decision::Audited { status, body } => {
                json!({"status":status,"answer":serde_json::from_str::<Value>(&body.dumps()).unwrap(),"dispatch":[]})
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(&got, want, "{step}");
    }
    drop(writer);
    task.join();
    let (expected_rows, got_rows) = (rows(&theirs), rows(&ours));
    assert_eq!(
        expected_rows.keys().collect::<Vec<_>>(),
        got_rows.keys().collect::<Vec<_>>()
    );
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
