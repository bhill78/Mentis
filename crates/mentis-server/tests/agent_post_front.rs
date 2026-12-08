//! The Python-free front's core loop: the owner's post that asks an agent is recorded by the post
//! door and its request runs to a returned result through a real MARS process, with no Python
//! backend behind the front (m7offline2 finding 1: such a post answered 503).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> PathBuf {
    std::env::var_os("MENTIS_PARITY_PYTHON")
        .map(PathBuf::from)
        .expect("MENTIS_PARITY_PYTHON names the oracle")
}

fn run_python(args: &[&std::ffi::OsStr]) -> Vec<u8> {
    let fixtures =
        PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"));
    let done = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env(
            "MENTIS_FLUID_DIST",
            fixtures.join("py-b8e324c/apps/fluid-web/dist"),
        )
        .args(args)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    done.stdout
}

fn seed() -> (PathBuf, Value) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("agent-post-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    run_python(&[
        "-c".as_ref(),
        "import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()"
            .as_ref(),
        root.as_os_str(),
    ]);
    let script = repo_root().join("crates/mentis-server/tests/support/agent_post_side.py");
    let ids = run_python(&[script.as_os_str(), "seed".as_ref(), root.as_os_str()]);
    (root, serde_json::from_slice(&ids).unwrap())
}

/// The returned result of the request's native run, once there is one.
fn completed(reader: &dyn RecordReader, request: &str) -> Option<String> {
    let mut scope = reader.read_scope(ReadClass::Foreground).ok()?;
    let mut answer = None;
    scope
        .query(
            "SELECT json_extract(r.detail, '$.collected_text') \
             FROM operational s JOIN operational r ON r.caused_by = s.id \
             WHERE s.act = 'execution-started' AND s.caused_by = ?1 \
               AND r.act = 'result-returned' ORDER BY r.seq DESC LIMIT 1",
            &[Param::Text(request)],
            &mut |row| {
                answer = row.value(0)?.text().map(str::to_owned);
                Ok(Flow::Stop)
            },
        )
        .ok()?;
    answer
}

/// The Turn the request's result was returned on.
fn answered_on(reader: &dyn RecordReader, request: &str) -> Option<String> {
    let mut scope = reader.read_scope(ReadClass::Foreground).ok()?;
    let mut turn = None;
    scope
        .query(
            "SELECT r.turn FROM operational s JOIN operational r ON r.caused_by = s.id              WHERE s.act = 'execution-started' AND s.caused_by = ?1                AND r.act = 'result-returned' AND r.turn IS NOT NULL ORDER BY r.seq DESC LIMIT 1",
            &[Param::Text(request)],
            &mut |row| {
                turn = row.value(0)?.text().map(str::to_owned);
                Ok(Flow::Stop)
            },
        )
        .ok()?;
    turn
}

/// Everything recorded under the request, for a failure to say what happened.
fn under(reader: &dyn RecordReader, request: &str) -> Vec<String> {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut acts = Vec::new();
    scope
        .query(
            "SELECT act || ' ' || COALESCE(detail, '') FROM operational WHERE caused_by = ?1 \
             ORDER BY seq",
            &[Param::Text(request)],
            &mut |row| {
                acts.push(row.value(0)?.text().unwrap_or_default().to_owned());
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    acts
}

async fn post_to(
    path: &str,
    address: std::net::SocketAddr,
    brain: &str,
    body: &Value,
) -> (u16, Value) {
    let body = body.to_string();
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "POST {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let split = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    let status = std::str::from_utf8(&response[..split])
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (
        status,
        serde_json::from_slice(&response[split + 4..]).unwrap(),
    )
}

async fn post(address: std::net::SocketAddr, brain: &str, body: &Value) -> (u16, Value) {
    post_to("/fluid/api/posts", address, brain, body).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_python_free_front_records_an_agent_post_and_runs_it() {
    let (root, ids) = seed();
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let brain = front::brain::key(&root, reader.as_ref()).unwrap().unwrap();

    // This integration-test binary contains one test, so its launch setting cannot race another.
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    unsafe { std::env::set_var("MENTIS_STAND_IN_ECHO_PROMPT", "1") };
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: root.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "agent-post-front".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec![
                python().to_string_lossy().into_owned(),
                repo_root()
                    .join("tests/fakes/mars_native_dispatch_stand_in.py")
                    .to_string_lossy()
                    .into_owned(),
            ],
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());

    let body = json!({"author": ids["owner"], "parts": [{"type": "text", "text": "Tidy the cache."}],
        "text": "Tidy the cache.", "addressed_to": [ids["plain"]], "topics": [ids["t1"]],
        "because": null, "action": "ask-participant", "conversation": ids["c1"], "op": "front-1",
        "dispatch": [{"participant": ids["plain"], "runtime": null, "model": null, "effort": null,
                      "persona": null, "new_instance": false, "coordinate": false}]});
    let (status, answer) = post(address, &brain, &body).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["action"], "ask-participant");
    assert_eq!(answer["dispatched"], 1);
    assert_eq!(answer["home"], ids["c1"]);
    let request = answer["expectations"][0].as_str().unwrap().to_owned();

    let deadline = Instant::now() + Duration::from_secs(60);
    while completed(reader.as_ref(), &request).is_none() {
        assert!(
            Instant::now() < deadline,
            "the request never returned a result: {:#?}",
            under(reader.as_ref(), &request)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert!(
        !completed(reader.as_ref(), &request)
            .unwrap()
            .contains("hard_s"),
        "no deadline was asked, so the run has no hard limit"
    );

    // AN ASKED DEADLINE (`dispatch[].deadline_s`) is accepted natively and reaches MARS as
    // `mars/limits.hard_s`, as Python's `agents_perform` sends it.
    let mut timed = body.clone();
    timed["op"] = json!("front-deadline");
    timed["dispatch"][0]["deadline_s"] = json!(120);
    let (status, asked) = post(address, &brain, &timed).await;
    assert_eq!(status, 200, "{asked}");
    let timed_request = asked["expectations"][0].as_str().unwrap().to_owned();
    let deadline = Instant::now() + Duration::from_secs(60);
    while completed(reader.as_ref(), &timed_request).is_none() {
        assert!(
            Instant::now() < deadline,
            "the deadline's request never returned a result: {:#?}",
            under(reader.as_ref(), &timed_request)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let said = completed(reader.as_ref(), &timed_request).unwrap();
    assert!(said.contains("mars/limits hard_s 120.0"), "{said}");

    // Public owner dispatch may give one addressee words distinct from the post's shared text.
    let mut worded = body.clone();
    worded["op"] = json!("front-work-override");
    worded["dispatch"][0]["work"] = json!("Use the dispatch-specific words.");
    let (status, asked) = post(address, &brain, &worded).await;
    assert_eq!(status, 200, "{asked}");
    let worded_request = asked["expectations"][0].as_str().unwrap().to_owned();
    let deadline = Instant::now() + Duration::from_secs(60);
    while completed(reader.as_ref(), &worded_request).is_none() {
        assert!(
            Instant::now() < deadline,
            "the worded request never returned"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let said = completed(reader.as_ref(), &worded_request).unwrap();
    assert!(
        said.starts_with("prompt received:\n# Your task\n\nUse the dispatch-specific words.\n\n---"),
        "the dispatch override is the task at the top of the prompt: {said}"
    );

    // A resend is answered from the record and starts nothing again.
    let starts = |acts: &[String]| {
        acts.iter()
            .filter(|a| a.starts_with("execution-started"))
            .count()
    };
    let before = starts(&under(reader.as_ref(), &request));
    let (status, replayed) = post(address, &brain, &body).await;
    assert_eq!(status, 200, "{replayed}");
    assert_eq!(replayed["replayed"], true);
    assert_eq!(replayed["post"], answer["post"]);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(starts(&under(reader.as_ref(), &request)), before);

    // A reply to the returned answer continues that work, and its request runs too.
    let returned = answered_on(reader.as_ref(), &request).expect("the result's Turn");
    let mut reply = body.clone();
    reply["op"] = json!("front-reply");
    reply["replies_to"] = json!(returned);
    let (status, replied) = post(address, &brain, &reply).await;
    assert_eq!(status, 200, "{replied}");
    let follow_up = replied["expectations"][0].as_str().unwrap().to_owned();
    assert!(
        replied["operation"]["authority"][&follow_up]["continues"].is_null(),
        "ordinary work is not continued as authorised work: {replied}"
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    while completed(reader.as_ref(), &follow_up).is_none() {
        assert!(
            Instant::now() < deadline,
            "the reply's request never returned a result: {:#?}",
            under(reader.as_ref(), &follow_up)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // A post addressed to nobody is carried by whoever is designated, and runs.
    let nobody = json!({"author": ids["owner"], "parts": [{"type": "text", "text": "Anybody?"}],
        "text": "Anybody?", "addressed_to": [], "topics": [], "because": null,
        "action": "ask-mentis", "conversation": ids["c4"], "op": "front-nobody", "dispatch": []});
    let (status, carried) = post(address, &brain, &nobody).await;
    assert_eq!(status, 200, "{carried}");
    assert_eq!(carried["operation"]["assigned"], true, "{carried}");
    assert_eq!(carried["operation"]["carrier"], ids["intake"]);
    let intake = carried["operation"]["expectation"]
        .as_str()
        .unwrap()
        .to_owned();
    let deadline = Instant::now() + Duration::from_secs(60);
    while completed(reader.as_ref(), &intake).is_none() {
        assert!(
            Instant::now() < deadline,
            "the unaddressed request never returned a result: {:#?}",
            under(reader.as_ref(), &intake)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Answering a decision a run asked closes its form, and the work it held resumes and runs.
    let answer = json!({"author": ids["owner"], "parts": [{"type": "text", "text": "yes"}],
        "text": "yes", "addressed_to": [], "topics": [], "because": null, "action": "record-only",
        "conversation": ids["c1"], "op": "front-answer", "dispatch": [],
        "replies_to": ids["worded_post"],
        "chose": {"expectation": ids["worded_q0"], "option": 0, "label": "yes"}});
    let (status, answered) = post(address, &brain, &answer).await;
    assert_eq!(status, 200, "{answered}");
    assert!(
        answered["operation"]["resumed"][0].is_string(),
        "the closed form resumed its work: {answered}"
    );
    let held = ids["worded_work"].as_str().unwrap().to_owned();
    let deadline = Instant::now() + Duration::from_secs(60);
    while completed(reader.as_ref(), &held).is_none() {
        assert!(
            Instant::now() < deadline,
            "the resumed work never returned a result: {:#?}",
            under(reader.as_ref(), &held)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Production door: POST /api/conversations/<id>/turns answers with operation directly.
    let turns_path = format!("/api/conversations/{}/turns", ids["c1"].as_str().unwrap());
    let mut prod_body = body.clone();
    prod_body["op"] = json!("front-prod-door");
    prod_body["text"] = json!("Testing production door");
    prod_body["parts"] = json!([{"type": "text", "text": "Testing production door"}]);
    prod_body.as_object_mut().unwrap().remove("conversation");
    let (prod_status, prod_resp) = post_to(&turns_path, address, &brain, &prod_body).await;
    assert_eq!(prod_status, 200, "{prod_resp}");
    assert!(
        prod_resp["turn"].is_string(),
        "production door returns operation directly: {prod_resp}"
    );
    assert_eq!(prod_resp["action"], "ask-participant");
    assert_eq!(prod_resp["dispatched"], 1);

    // Stating execution_mode on dispatch is admitted and recorded.
    let mut mode_body = body.clone();
    mode_body["op"] = json!("front-mode");
    mode_body["dispatch"][0]["execution_mode"] = json!("sandboxed");
    let (status, mode_resp) = post(address, &brain, &mode_body).await;
    assert_eq!(status, 200, "{mode_resp}");
    let mode_exp = mode_resp["operation"]["expectations"][0].as_str().unwrap();
    assert_eq!(
        mode_resp["operation"]["authority"][mode_exp]["execution_mode"]["mode"],
        "sandboxed"
    );

    // A shape this core doesn't own yet says so, and writes nothing.
    let mut richer = body.clone();
    richer["op"] = json!("front-2");
    richer["dispatch"][0]["governed"] = json!("none");
    let (status, unavailable) = post(address, &brain, &richer).await;
    assert_eq!(status, 503, "{unavailable}");
    assert_eq!(unavailable["capability"], "record-only-post-shape");

    // THE PRODUCTION DOOR SENDS NO MANAGED REQUEST. In a Conversation a Magnet claims, the owner's
    // ask there is refused in plain words a person can act on (`front/post.rs`, the managed
    // forward answered on this door), naming no route, and nothing is written.
    let managed_path = format!("/api/conversations/{}/turns", ids["c5"].as_str().unwrap());
    let mut managed_body = prod_body.clone();
    managed_body["op"] = json!("front-managed-door");
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut before = 0_i64;
    scope
        .query("SELECT COUNT(*) FROM entry", &[], &mut |row| {
            before = row.value(0)?.integer().unwrap_or(0);
            Ok(Flow::Stop)
        })
        .unwrap();
    drop(scope);
    let (status, refused) = post_to(&managed_path, address, &brain, &managed_body).await;
    assert_eq!(status, 422, "{refused}");
    let expected: Value = serde_json::from_str(
        &mentis_server::agent_post::managed_door_refusal_body().dumps(),
    )
    .unwrap();
    assert_eq!(refused, expected);
    assert_eq!(refused["code"], "managed-request-door");
    assert!(!refused["error"].as_str().unwrap().contains('/'), "{refused}");
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut after = 0_i64;
    scope
        .query("SELECT COUNT(*) FROM entry", &[], &mut |row| {
            after = row.value(0)?.integer().unwrap_or(0);
            Ok(Flow::Stop)
        })
        .unwrap();
    assert_eq!(before, after, "nothing was written");
    serving.abort();
}
