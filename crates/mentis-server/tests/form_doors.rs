//! What the owner's form, timer and operation doors answer to a body or a request they refuse,
//! byte for byte against a served Python: nothing here writes.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mentis_record::{Brain, BrainOpener};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn fixtures() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("fixtures"))
}

fn python() -> Command {
    let mut command = Command::new(std::env::var_os("MENTIS_PARITY_PYTHON").expect("oracle"));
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
        .arg(root().join("crates/mentis-server/tests/support/form_doors_side.py"))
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

async fn front(brain_root: &Path) -> (SocketAddr, String) {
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
        secret: "form-doors-test".into(),
        drain_limit: Duration::from_secs(2),
        // Send back asks an agent, so its door is native only beside a native dispatcher.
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

struct Case {
    path: String,
    body: Vec<u8>,
    content_type: Option<&'static str>,
    brain: &'static str,
}

fn case(path: &str, body: impl AsRef<[u8]>) -> Case {
    Case {
        path: path.to_owned(),
        body: body.as_ref().to_vec(),
        content_type: Some("application/json"),
        brain: "$served",
    }
}

async fn send(address: SocketAddr, case: &Case, served: &str) -> Value {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let brain = if case.brain == "$served" {
        served
    } else {
        case.brain
    };
    let brain = match brain {
        "none" => String::new(),
        said => format!("X-Mentis-Brain: {said}\r\n"),
    };
    let content_type = case
        .content_type
        .map_or(String::new(), |value| format!("Content-Type: {value}\r\n"));
    let mut request = format!(
        "POST {} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\n{brain}{content_type}Content-Length: {}\r\nConnection: close\r\n\r\n",
        case.path,
        case.body.len()
    )
    .into_bytes();
    request.extend_from_slice(&case.body);
    stream.write_all(&request).await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let split = answer
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("{}: no answer", case.path))
        + 4;
    let (head, body) = answer.split_at(split);
    let status: u16 = std::str::from_utf8(head)
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut body: Value = serde_json::from_slice(body).unwrap();
    body.as_object_mut().unwrap().remove("cursor");
    json!({"status":status,"body":body})
}

/// The bodies `do_POST` and the route's first reading of them answer, for one route.
fn bodies(path: &str) -> Vec<Case> {
    let mut cases: Vec<Case> = [
        &b"{oops"[..],
        b"{\"a\":\"\xc3\x28\"}",
        b"[1]",
        b"[]",
        b"null",
        b"\"x\"",
        b"5",
        b"0",
        b"false",
        b"1.5",
        b"{}",
        b"",
    ]
    .iter()
    .map(|body| case(path, body))
    .collect();
    cases.push(Case {
        content_type: None,
        ..case(path, b"")
    });
    cases.push(Case {
        content_type: Some("text/plain"),
        ..case(path, b"{oops")
    });
    cases.push(Case {
        content_type: Some("text/plain"),
        brain: "another",
        ..case(path, b"{}")
    });
    cases
}

fn owned_cases(post: &str) -> Vec<Case> {
    let marks = format!("/api/timers/{post}/focus/marks");
    let about = "/api/timers/about/ent-x/marks";
    let mut cases = bodies("/api/operations/void");
    cases.extend(bodies(&marks));
    cases.extend(bodies(about));
    for body in [
        r#"{"utc_offset":"abc","part":"zzz"}"#,
        r#"{"part":"abc"}"#,
        r#"{"part":"it's"}"#,
        r#"{"part":[1,"é\n",null,true,1.5]}"#,
        r#"{"part":{"a":1}}"#,
        r#"{"part":"1_0","action":"bogus"}"#,
        r#"{"part":" 7 ","action":"start"}"#,
        r#"{"part":1.9,"action":"start"}"#,
        r#"{"part":false,"action":"bogus"}"#,
        r#"{"part":"","action":"bogus"}"#,
        r#"{"replaces":0,"action":"bogus"}"#,
        r#"{"replaces":false,"action":"bogus"}"#,
        r#"{"replaces":{},"action":"bogus"}"#,
        r#"{"replaces":5,"action":"start"}"#,
        r#"{"replaces":[1],"action":"start"}"#,
    ] {
        cases.push(case(&marks, body));
    }
    cases.push(case(about, r#"{"utc_offset":"q"}"#));
    cases.push(case(
        "/api/timers/ent-nothing/focus/marks",
        r#"{"action":"start"}"#,
    ));
    cases.push(case(
        "/fluid/api/response-sets",
        r#"{"post":"ent-nothing","block":"plan","mode":null,"op":"bad-mode"}"#,
    ));
    cases.push(case(
        "/fluid/api/response-sets",
        r#"{"post":"ent-nothing","block":"plan","mode":"all","op":"bad-mode-2"}"#,
    ));
    cases
}

/// On a Brain naming no owner: each command's own checks, then its key, then the owner.
fn ownerless_cases() -> Vec<Case> {
    let marks = "/api/timers/ent-x/focus/marks";
    let mut cases = Vec::new();
    for body in [
        "{}",
        r#"{"part":"abc"}"#,
        r#"{"utc_offset":"abc"}"#,
        r#"{"replaces":5}"#,
        "[]",
        "null",
    ] {
        cases.push(case(marks, body));
    }
    cases.push(case("/api/timers/about/ent-x/marks", "{}"));
    let sets = "/fluid/api/response-sets";
    for (path, body) in [
        ("", "{}"),
        ("", r#"{"post":"ent-x","block":"b","part":"no"}"#),
        ("", r#"{"post":"ent-x","block":"b"}"#),
        ("", r#"{"post":"ent-x","block":"b","op":"o"}"#),
        ("/rs/ready", "{}"),
        ("/rs/answers", "{}"),
        ("/rs/answers", r#"{"field":"a","value":1}"#),
        ("/rs/answers", r#"{"field":"a","value":1,"op":"o"}"#),
        ("/rs/own-words", "{}"),
        ("/rs/own-words", r#"{"text":"t"}"#),
        ("/rs/own-words", r#"{"text":"t","op":"o"}"#),
        ("/rs/show", "{}"),
        ("/rs/show", r#"{"conversation":"c"}"#),
        ("/rs/start-new", r#"{"copy":3}"#),
        ("/rs/start-new", "{}"),
        ("/rs/move", r#"{"confirm":"x"}"#),
        ("/rs/move", "{}"),
        ("/rs/move", r#"{"op":"o"}"#),
    ] {
        cases.push(case(&format!("{sets}{path}"), body));
    }
    for body in [r#"{"reason":5}"#, "{}", r#"{"op":"o"}"#] {
        cases.push(case("/fluid/api/interpretations/in/confirm", body));
    }
    cases
}

/// What the managed Send back (a response set in a Magnet's Conversation) refuses.
fn managed_cases(seed: &Value) -> Vec<Case> {
    let path = |set: &str| {
        format!(
            "/fluid/api/response-sets/{}/send-back",
            seed[set].as_str().unwrap()
        )
    };
    let mut cases = Vec::new();
    for brain in ["$served", "none", "another"] {
        for set in ["trashed", "unreadable", "notone", "missing"] {
            cases.push(Case {
                brain,
                ..case(&path(set), r#"{"op":"managed-refused"}"#)
            });
        }
        // The key already used, for what the set said then.
        cases.push(Case {
            brain,
            ..case(&path("sent"), r#"{"op":"sent-once"}"#)
        });
    }
    // The other writes into the Conversation in Trash.
    let trashed = seed["trashed"].as_str().unwrap();
    for (verb, body) in [
        ("answers", r#"{"field":"when","value":"now","op":"t1"}"#),
        ("own-words", r#"{"text":"words","op":"t2"}"#),
        ("ready", r#"{"op":"t3"}"#),
    ] {
        cases.push(case(
            &format!("/fluid/api/response-sets/{trashed}/{verb}"),
            body,
        ));
    }
    for body in [
        "{}",
        r#"{"op":"  "}"#,
        r#"{"op":5}"#,
        r#"{"op":"o","grounded":true}"#,
        r#"{"op":"o","mode":"generated"}"#,
        r#"{"op":"o","magnet_context":{"mode":"grounded"}}"#,
        r#"{"op":"o","_magnet":1}"#,
    ] {
        for set in ["unsent", "unreadable"] {
            cases.push(case(&path(set), body));
        }
        cases.push(Case {
            brain: "none",
            ..case(&path("unsent"), body)
        });
    }
    cases
}

async fn matches(dir: &Path, kind: &str) {
    let base = dir.join(kind);
    let seed: Value = serde_json::from_str(&side(&["seed", base.to_str().unwrap(), kind])).unwrap();
    let cases = match seed["post"].as_str() {
        _ if kind == "managed" => managed_cases(&seed),
        Some(post) => owned_cases(post),
        None => ownerless_cases(),
    };
    let theirs = dir.join(format!("{kind}-python"));
    let ours = dir.join(format!("{kind}-rust"));
    copy(&base, &theirs);
    copy(&base, &ours);
    let asked: Vec<Value> = cases
        .iter()
        .map(|c| json!({"path":c.path,"body":STANDARD.encode(&c.body),"type":c.content_type,"brain":c.brain}))
        .collect();
    let file = dir.join(format!("{kind}.json"));
    std::fs::write(&file, serde_json::to_vec(&asked).unwrap()).unwrap();
    let expected: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        theirs.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();
    let before = rows(&ours);
    let (address, brain) = front(&ours).await;
    assert_eq!(expected.len(), cases.len());
    let mut differ = Vec::new();
    for (case, want) in cases.iter().zip(&expected) {
        let got = send(address, case, &brain).await;
        if got != *want {
            differ.push(format!(
                "{} {:?} {:?}\n  python={want}\n  rust={got}",
                case.path,
                String::from_utf8_lossy(&case.body),
                case.content_type
            ));
        }
    }
    assert!(differ.is_empty(), "{kind}:\n{}", differ.join("\n"));
    assert_eq!(rows(&ours), before, "a refusal wrote");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_owner_doors_refuse_is_answered_as_a_served_python_does() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("form-doors-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The only test of this target, so the process's dispatch setting races nothing.
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    matches(&dir, "owned").await;
    matches(&dir, "ownerless").await;
    matches(&dir, "managed").await;
}
