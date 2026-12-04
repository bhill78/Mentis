//! Owner response-set writes, byte-for-byte and row-for-row against Python.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mentis_ops::window::Window;
use mentis_record::pyjson::{Py, dict};
use mentis_record::write::{ActRecord, Writer, WriterConfig};
use mentis_record::{Brain, BrainOpener};
use mentis_server::fluid_commands::{self, Decision};
use mentis_server::front::{self, Config};
use mentis_server::mars::completion;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const T0: f64 = 1_900_002_000.5;
const FORM: &str = "Fill this in.\n\n```form version=1 name=plan\nwhen: text \"When?\" required\nchoice: text \"Choose\"\n```";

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

async fn front(brain_root: &Path) -> (SocketAddr, String) {
    // Only one test here dispatches, so its production-dispatch setting cannot race another.
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    serve(brain_root).await
}

/// A native front over this Brain, without Python behind it.
async fn serve(brain_root: &Path) -> (SocketAddr, String) {
    let credential = brain_root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        brain_root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(
        credential,
        r#"{"format":1,"install":"native","mode":"trusted-local","sessions":[]}"#,
    )
    .unwrap();
    let reader = Brain::open(brain_root).unwrap();
    let brain = front::brain::key(brain_root, &reader).unwrap().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        brain: brain_root.to_path_buf(),
        workspace: brain_root.to_path_buf(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream: upstream.local_addr().unwrap(),
        dist: fixtures().join("py-b8e324c/apps/fluid-web/dist"),
        route_table: Some(root().join("crates/mentis-server/route-table.no-python.json")),
        secret: "response-writes-test".into(),
        drain_limit: Duration::from_secs(2),
        mars: vec![
            std::env::var("MENTIS_PARITY_PYTHON")
                .expect("the MARS protocol stand-in's interpreter")
                .into(),
            root()
                .join("tests/fakes/mars_native_dispatch_stand_in.py")
                .to_string_lossy()
                .into_owned(),
        ],
        lanes: None,
        public_origin: None,
    };
    let running = front::start_with(config, Arc::new(reader)).await.unwrap();
    let address = running.address;
    tokio::spawn(running.serve());
    let (mirror, _) = tokio::time::timeout(Duration::from_secs(1), upstream.accept())
        .await
        .unwrap()
        .unwrap();
    drop(mirror);
    (address, brain)
}

async fn post(address: SocketAddr, path: &str, body: &Value, brain: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let body = body.to_string();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let split = answer
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    let (head, body) = answer.split_at(split);
    let status = std::str::from_utf8(head)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, serde_json::from_slice(body).unwrap())
}

async fn get(address: SocketAddr, path: &str, brain: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let split = answer
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    let (head, body) = answer.split_at(split);
    let status = std::str::from_utf8(head)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, serde_json::from_slice(body).unwrap())
}

/// The native front's owner reads of `ours` are Python's of `theirs`.
fn reads_match(dir: &Path, theirs: &Path, ours: &Path, paths: &[String]) {
    let file = dir.join("read-paths.json");
    std::fs::write(&file, serde_json::to_vec(paths).unwrap()).unwrap();
    let expected: Vec<Value> = serde_json::from_str(&side(&[
        "read",
        theirs.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let (address, brain) = serve(ours).await;
        for (path, expected) in paths.iter().zip(expected) {
            let (status, got) = get(address, path, &brain).await;
            assert_eq!(status, 200, "{path}: {got}");
            assert_eq!(got, expected, "{path}");
        }
    });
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
    let version = s("version");
    let shown = s("shown");
    let interp = s("interpretation");
    let change_interp = s("change_interpretation");
    let decline_interp = s("decline_interpretation");
    let deleted_set = s("deleted_set");
    let wait = s("wait");
    let held_wait = s("held_wait");
    let held_set = s("held_set");
    let held_answer = s("held_answer");
    let held_claim = s("held_claim");
    let answer_id = ids(5)[0].as_str().unwrap().to_owned();
    let steps=vec![
        json!({"path":"/fluid/api/response-sets","body":{"block":"plan","op":"bad-open"}}),
        json!({"path":"/fluid/api/response-sets","body":{"post":version,"block":"plan","op":"seed-main"}}),
        json!({"path":"/fluid/api/response-sets","body":{"post":post,"block":"plan","mode":null,"op":"bad-mode"}}),
        json!({"path":"/fluid/api/response-sets","body":{"post":post,"block":"plan","op":"open-again"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/answers"),"body":{"value":"no field","op":"bad-answer"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/answers"),"body":{"field":"choice","value":"yes","op":"answer-choice"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/answers"),"body":{"field":"choice","value":"yes","op":"answer-choice"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/own-words"),"body":{"text":"The owner's exact words.","op":"words"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/show"),"body":{"conversation":shown,"op":"show-there"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/ready"),"body":{"seen":[answer_id],"op":"ready"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/ready"),"body":{"seen":answer_id}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/ready"),"body":{"seen":[answer_id]}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/start-new"),"body":{"copy":"not a list","op":"bad-start"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/start-new"),"body":{"copy":true,"conversation":shown,"op":"start"}}),
        json!({"path":format!("/fluid/api/response-sets/{move_set}/move"),"body":{"confirm":"yes","op":"bad-move"}}),
        json!({"path":format!("/fluid/api/response-sets/{move_set}/move"),"body":{"op":"move"}}),
        json!({"path":format!("/fluid/api/interpretations/{interp}/confirm"),"body":{"replaces":[],"op":"confirm"}}),
        json!({"path":format!("/fluid/api/interpretations/{change_interp}/change"),"body":{"value":"maybe","op":"change"}}),
        json!({"path":format!("/fluid/api/interpretations/{decline_interp}/decline"),"body":{"reason":"not what I meant","op":"decline"}}),
        json!({"path":format!("/fluid/api/interpretations/{decline_interp}/decline"),"body":{"reason":"not what I meant","op":"decline"}}),
        json!({"path":format!("/fluid/api/response-sets/{deleted_set}/answers"),"body":{"field":"choice","value":"never rematerialise","op":"deleted-answer"}}),
        json!({"path":format!("/fluid/api/response-sets/{main}/send-back"),"body":{"op":"send-back"}}),
        json!({"path":format!("/fluid/api/response-sets/{held_set}/ready"),"body":{"seen":[held_answer],"op":"held-ready"}}),
    ].into_iter().enumerate().map(|(n,mut step)| { step["at"]=json!(T0+n as f64); step["ids"]=Value::Array(ids(n)); step }).collect::<Vec<_>>();
    // The owner's reads of the same sets, before anything is written and after every write.
    let reads = vec![
        format!("/fluid/api/response-sets?post={post}"),
        format!("/fluid/api/response-sets/{main}"),
        format!("/fluid/api/response-sets/{main}/accounting"),
        format!("/fluid/api/response-sets/{}/accounting", s("change_set")),
        format!("/fluid/api/response-sets/{}/accounting", s("decline_set")),
        format!("/fluid/api/response-sets/{held_set}"),
    ];
    let (before_python, before_rust) = (dir.join("read-python"), dir.join("read-rust"));
    copy(&base, &before_python);
    copy(&base, &before_rust);
    reads_match(&dir, &before_python, &before_rust, &reads);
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
    let served_brain = front::brain::key(&ours, &Brain::open(&ours).unwrap())
        .unwrap()
        .unwrap();
    for (step, want) in steps.iter().zip(expected.iter()) {
        // One supply of ids for the command and for what the door does after its commit.
        let supply = Arc::new(Mutex::new(
            step["ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
                .into_iter(),
        ));
        let fresh = supply.clone();
        let cmd = fluid_commands::parse_path(step["path"].as_str().unwrap()).unwrap();
        let got = fluid_commands::run(
            &writer,
            cmd,
            step["body"].clone(),
            ours.clone(),
            step["at"].as_f64().unwrap(),
            Box::new(move |_| fresh.lock().unwrap().next().unwrap()),
            None,
            Some(window.clone()),
            Some(bundle.clone()),
            step.get("brain").and_then(Value::as_str).map(|brain| {
                if brain == "$served" {
                    served_brain.clone()
                } else {
                    brain.to_owned()
                }
            }),
        )
        .unwrap();
        let got = match got {
            Decision::Done(done) => {
                let path = step["path"].as_str().unwrap();
                if path.ends_with("/ready") {
                    let held = path.contains(&held_set);
                    let waited = if held { &held_wait } else { &wait };
                    assert_eq!(done.reconcile, vec![waited.clone()], "{step}");
                }
                // The door's own step after the commit (`front::post`).
                for expectation in &done.reconcile {
                    let at = step["at"].as_f64().unwrap();
                    let unread = completion::reconcile_held_by_with(
                        &writer,
                        expectation,
                        &mut || at,
                        &mut |_| supply.lock().unwrap().next().unwrap(),
                    )
                    .unwrap();
                    assert!(unread.is_empty(), "{unread:?}");
                }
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
    reads_match(&dir, &theirs, &ours, &reads);
    let (expected_rows, got_rows) = (rows(&theirs), rows(&ours));
    assert!(
        expected_rows["operational"]
            .iter()
            .any(|row| row.contains("expectation-met") && row.contains(&held_claim)),
        "Ready met the claim its input held"
    );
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

#[test]
fn managed_send_back_matches_python_on_the_same_serving_brain() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("managed-response-send-back-{}", std::process::id()));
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
    let managed_set = seed["managed_set"].as_str().unwrap();
    let wordless_set = seed["wordless_set"].as_str().unwrap();
    let mut steps_body = (0..5)
        .map(|n| {
            let (set, op) = if n < 3 {
                (managed_set, "managed-send-back")
            } else {
                (wordless_set, "wordless-send-back")
            };
            json!({
                "path": format!("/fluid/api/response-sets/{set}/send-back"),
                "body": {"op":op},
                "brain":"$served",
                "at": T0 + f64::from(n),
                "ids": ids(n as usize),
            })
        })
        .collect::<Vec<_>>();
    // First: the definition is replaced during the write, which is refused with nothing written.
    // Then the send, and its replay; then the send and replay of a set answered with no words.
    steps_body[0]["rewrite"] = json!("presentation/magnets/mag-a1c7e2f09b3d4e68.json");
    let steps = dir.join("steps.json");
    std::fs::write(&steps, serde_json::to_vec(&steps_body).unwrap()).unwrap();
    let serving = dir.join("serving");
    copy(&base, &serving);
    let expected: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        serving.to_str().unwrap(),
        steps.to_str().unwrap(),
    ]))
    .unwrap();
    let expected_rows = rows(&serving);
    std::fs::remove_dir_all(&serving).unwrap();
    copy(&base, &serving);

    let window = Arc::new(Window::new(
        &serving,
        &fixtures().join("py-b8e324c/apps/fluid-web/dist"),
    ));
    let bundle = Arc::new(window.bundle().unwrap());
    let served_brain = front::brain::key(&serving, &Brain::open(&serving).unwrap())
        .unwrap()
        .unwrap();
    let (writer, task) = Writer::open(&serving, WriterConfig::default()).unwrap();
    let mut got = Vec::new();
    for step in &steps_body {
        let mut fresh = step["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
            .into_iter();
        let mut rewrite = step["rewrite"].as_str().map(|path| serving.join(path));
        let decision = fluid_commands::run(
            &writer,
            fluid_commands::parse_path(step["path"].as_str().unwrap()).unwrap(),
            step["body"].clone(),
            serving.clone(),
            step["at"].as_f64().unwrap(),
            Box::new(move |_| {
                if let Some(path) = rewrite.take() {
                    let mut raw = std::fs::read(&path).unwrap();
                    raw.push(b'\n');
                    std::fs::write(&path, raw).unwrap();
                }
                fresh.next().unwrap()
            }),
            None,
            Some(window.clone()),
            Some(bundle.clone()),
            Some(served_brain.clone()),
        )
        .unwrap();
        got.push(match decision {
            Decision::Done(done) => json!({
                "status": 200,
                "answer": serde_json::from_str::<Value>(&done.body.dumps()).unwrap(),
                "dispatch": done.dispatch.iter().map(|(e,s)| json!([e,s.because,s.work])).collect::<Vec<_>>()
            }),
            Decision::Refused { status, body } => json!({
                "status": status,
                "answer": serde_json::from_str::<Value>(&body.dumps()).unwrap(),
                "dispatch": []
            }),
            other => panic!("{other:?}"),
        });
    }
    assert_eq!(expected[0]["answer"]["code"], "definition-not-serialized");
    assert_eq!(expected[1]["status"], 200, "{}", expected[1]);
    assert_eq!(expected[3]["status"], 200, "{}", expected[3]);
    assert_eq!(got, expected);
    drop(writer);
    task.join();
    assert_eq!(rows(&serving), expected_rows);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_no_python_brain_can_fill_and_finish_an_agents_form() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("response-writes-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let brain_root = dir.join("brain");
    Brain::create(&brain_root).unwrap();
    let (owner, conversation) = mentis_install::initialize_new_brain(&brain_root).unwrap();
    let magnet = "mag-a1c7e2f09b3d4e68";
    let fixture: Value = serde_json::from_slice(
        &std::fs::read(
            root().join("tests/fixtures/magnet-conformance/activation/artifacts/complete.bin"),
        )
        .unwrap(),
    )
    .unwrap();
    let definition = brain_root
        .join("presentation/magnets")
        .join(format!("{magnet}.json"));
    std::fs::create_dir_all(definition.parent().unwrap()).unwrap();
    std::fs::write(&definition, fixture["definition"]["raw"].as_str().unwrap()).unwrap();
    let (writer, writer_task) = Writer::open(&brain_root, WriterConfig::default()).unwrap();
    let owner_for_claim = owner.clone();
    let conversation_for_claim = conversation.clone();
    writer
        .run(move |tx| {
            tx.append_act(&ActRecord {
                id: "opr-managedclaim01".into(),
                at: T0 - 1.0,
                actor: owner_for_claim,
                act: "own-conversation-claimed".into(),
                conversation: Some(conversation_for_claim),
                detail: Some(dict([("magnet", Py::str(magnet))])),
                ..ActRecord::default()
            })
        })
        .unwrap();
    drop(writer);
    writer_task.join();
    let (address, brain) = front(&brain_root).await;

    let (status, added) = post(
        address,
        &format!("/api/conversations/{conversation}/participants"),
        &json!({"alias":"@Helper","author":owner,"op":"quiet-add-helper"}),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{added}");
    let helper = added["participant"].as_str().unwrap();

    let (status, posted) = post(
        address,
        "/fluid/api/posts",
        &json!({"conversation":conversation,"author":helper,"text":FORM,
                "parts":[{"type":"text","text":FORM}],"addressed_to":[owner],"topics":[],
                "because":null,"action":"record-only","op":"quiet-form-post"}),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{posted}");
    let source = posted["post"].as_str().unwrap();

    let (status, opened) = post(
        address,
        "/fluid/api/response-sets",
        &json!({"post":source,"block":"plan","op":"quiet-open"}),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{opened}");
    let main = opened["set"].as_str().unwrap();

    for path in [
        format!("/fluid/api/response-sets?post={source}"),
        format!("/fluid/api/response-sets/{main}"),
        format!("/fluid/api/response-sets/{main}/accounting"),
    ] {
        let (status, got) = get(address, &path, &brain).await;
        assert_eq!(status, 200, "{path}: {got}");
        assert_eq!(
            got["set"]
                .as_str()
                .or_else(|| got["sets"][0]["set"].as_str()),
            Some(main)
        );
    }

    let (status, answered) = post(
        address,
        &format!("/fluid/api/response-sets/{main}/answers"),
        &json!({"field":"choice","value":"yes","op":"quiet-answer"}),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{answered}");
    assert_eq!(answered["set"], main);
    let answer = answered["answer"].as_str().unwrap();

    let (status, words) = post(
        address,
        &format!("/fluid/api/response-sets/{main}/own-words"),
        &json!({"text":"Please use this.","op":"quiet-own-words"}),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{words}");

    let (status, ready) = post(
        address,
        &format!("/fluid/api/response-sets/{main}/ready"),
        &json!({"seen":[answer],"op":"quiet-ready"}),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{ready}");
    assert_eq!(ready["set"], main);
    assert!(ready["marked_ready"].as_str().is_some(), "{ready}");

    let (status, sent) = post(
        address,
        &format!("/fluid/api/response-sets/{main}/send-back"),
        &json!({"op":"quiet-send-back"}),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{sent}");
    assert_eq!(sent["set"], main);
    assert_eq!(sent["to"], helper);
    assert!(sent["sent_back"].as_str().is_some(), "{sent}");
}
