//! What only the owner does (delivery correction A2; review CR2-3), through the real native front:
//! each owner-only act tried with a worker grant at a worker's real entry points -- the owner's
//! own routes, on real records, and `/api/worker` under the names it could go by, the deploy
//! through `initiate_release` itself even where the grant holds it -- is refused and writes
//! nothing; each proposal path the owner-only line names (`request_adoption`,
//! `propose_revision`) succeeds through its real handler with valid data and establishes
//! nothing. Each refusal whose path alone is an owner-only act names that act in the list's own
//! words, and every other refusal keeps the pointer alone (FU-3; CR4-2: the owner's routes whose
//! act a body decides -- `/api/entries`, a Conversation's turns -- name none, as no body is read).
//! Python's twin is `tests/test_continuation_authority.py`. This is a signpost's proof,
//! not a security boundary: trusted-local shell access on the server is outside the worker
//! grant's reach and untouched here.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mentis_record::{Flow, ReadClass, RecordReader};
use mentis_server::front::grants::{Grant, Identity};
use mentis_server::front::native_grants::NativeGrants;
use mentis_server::front::{self, Config};
use mentis_ops::rules::permitted::{OWNER_ONLY, OwnerDoor};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> std::process::Command {
    let mut command = std::process::Command::new(
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("the fixture Python"),
    );
    // The fixture writes and reads the Brain itself, never through the front's write door.
    command
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env_remove("MENTIS_WRITE_DOOR");
    command
}

fn side(args: &[&str]) -> Value {
    let done = python()
        .arg(repo_root().join("crates/mentis-server/tests/support/release_front_side.py"))
        .args(args)
        .output()
        .unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    serde_json::from_slice(&done.stdout).unwrap()
}

/// The operation names a run could try at `/api/worker` for each owner-only act.
fn worker_ops(act: &str) -> &'static [&'static str] {
    match act {
        "establish, adopt or retire governance" => &["establish", "adopt", "place", "retire"],
        "create a Magnet" => &["create_magnet", "magnet_create"],
        "pair an execution node" => &["pair", "node_pair"],
        "deploy to DAY-TO-DAY or production" => &["promote", "deploy"],
        "grant operations to Work" => &["grant", "grant_authority"],
        other => panic!("no worker names listed for {other}: add them"),
    }
}

async fn post(front: std::net::SocketAddr, token: &str, path: &str, body: &Value) -> (u16, Value) {
    let body = body.to_string();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {front}\r\nContent-Type: application/json\r\n\
         X-Mentis-Client: 1\r\nX-Mentis-Worker: {token}\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(front).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), stream.read_to_end(&mut answer))
        .await
        .unwrap_or_else(|_| panic!("{path}: the native front answers (nothing is forwarded)"))
        .unwrap();
    let answer = String::from_utf8(answer).unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    let body = answer.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

async fn op(front: std::net::SocketAddr, token: &str, name: &str, args: Value) -> (u16, Value) {
    post(front, token, "/api/worker", &json!({"op": name, "args": args})).await
}

fn mint(
    grants: &NativeGrants,
    brain: &Path,
    work: &Value,
    scope: &str,
    operations: Option<Vec<String>>,
    delivered: Vec<String>,
    execution: &str,
) -> String {
    let text = |key: &str| work[key].as_str().map(str::to_owned);
    let prepared = grants
        .prepare(Grant {
            corpus: brain.to_string_lossy().into_owned(),
            scope: scope.into(),
            operations,
            identity: Some(Identity {
                instance: Some(execution.into()),
                participant: text("agent"),
                runtime: Some("owner-only-test".into()),
                expectation: text("expectation"),
                conversation: text("conversation"),
                run: text("run"),
                persona: None,
                host: None,
            }),
            delivered: Some(delivered),
        })
        .unwrap();
    prepared.activate().unwrap();
    let token = prepared.token().to_string();
    prepared.keep();
    token
}

/// A name no worker operation has: refused with nothing done -- 403 where the grant's operations
/// are judged, 422 where the native door (with no Python behind it) knows no such operation.
fn refused(status: u16, said: &Value, what: &str) {
    assert!(matches!(status, 403 | 422), "{what}: {status} {said}");
    assert!(said["error"].is_string(), "{what}: {said}");
    if status == 422 {
        assert!(said.to_string().contains("nothing was done"), "{what}: {said}");
    }
}

fn count(reader: &dyn RecordReader, sql: &'static str) -> usize {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut n = 0;
    scope
        .query(sql, &[], &mut |_| {
            n += 1;
            Ok(Flow::Continue)
        })
        .unwrap();
    n
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owner_only_acts_are_refused_at_a_worker_s_entry_points_and_proposals_are_accepted() {
    // This binary holds one test, so the process environment it sets cannot race another.
    unsafe {
        std::env::set_var("MENTIS_WRITE_DOOR", "rust");
        std::env::set_var("MENTIS_RUST_WRITES", "ladder_writes");
        std::env::set_var("MENTIS_DISPATCH", "rust");
    }
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("owner-only-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let brain = scratch.join("brain");
    mentis_record::Brain::create(&brain).unwrap();
    mentis_install::initialize_new_brain(&brain).unwrap();
    let work = side(&[brain.to_str().unwrap(), "with-rule"]);
    let rule = work["rule"].as_str().unwrap().to_owned();
    let dist = scratch.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    std::fs::write(
        dist.join("render-check.js"),
        "var MentisRenderCheck = { extractPost: function () { return {objects: []} }, \
         checkRendering: function () { return {blocks: 0, errors: 0, warnings: 0, problems: [], \
         types: [], about: []} }};",
    )
    .unwrap();
    std::fs::write(
        scratch.join("brain.owner-auth.json"),
        r#"{"format":1,"mode":"trusted-local"}"#,
    )
    .unwrap();
    // Anything forwarded reaches a listener that counts it and closes: every step here is native.
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_at = upstream.local_addr().unwrap();
    let reached = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counting = reached.clone();
    let absent = tokio::spawn(async move {
        while let Ok((stream, _)) = upstream.accept().await {
            counting.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(stream);
        }
    });
    let reader = front::brain::open::<front::brain::Opener>(&brain).unwrap();
    let running = front::start_with(
        Config {
            brain: brain.clone(),
            workspace: scratch.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: upstream_at,
            dist,
            // The server as it runs without Python: nothing a worker sends can reach another door.
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "owner-only-front".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["no-mars-here".into()],
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let address = running.address;
    let grants = running.native_grants();
    let serving = tokio::spawn(running.serve());
    tokio::time::sleep(Duration::from_millis(500)).await;
    let baseline = reached.load(std::sync::atomic::Ordering::SeqCst);

    let worker = mint(&grants, &brain, &work, "worker", None, vec![rule.clone()], "exe-worker");
    // A grant that holds the governed release operation for this Work (granted on the request).
    let releasing = mint(
        &grants,
        &brain,
        &work,
        "organising",
        Some(vec!["initiate_release".into()]),
        Vec::new(),
        "exe-releasing",
    );
    let conversation = work["conversation"].as_str().unwrap();
    let owner = work["owner"].as_str().unwrap();

    // THE PROPOSALS, through their real handler with valid data: accepted, nothing established.
    let (status, said) = op(address, &worker, "record_material", json!({
        "kind": "lesson", "body": {"text": "Warm the cache before measuring."},
        "basis": [conversation], "op_key": "oo-m1"})).await;
    assert_eq!(status, 200, "{said}");
    let lesson = said["entry"].as_str().expect("the lesson recorded").to_owned();
    let named: Vec<&str> = OWNER_ONLY.iter().flat_map(|(_, _, proposals, _)| proposals.iter().copied()).collect();
    assert_eq!(named, ["request_adoption", "propose_revision"]);
    let (status, said) = op(address, &worker, "request_adoption", json!({
        "entry": lesson, "because": "every measurement agreed once warmed",
        "op_key": "oo-ra"})).await;
    assert_eq!(status, 200, "{said}");
    assert!(said["request"].is_string(), "the owner is asked: {said}");
    let (status, said) = op(address, &worker, "propose_revision", json!({
        "of": rule, "body": {"text": "Keep the page under half a second."},
        "because": "the target moved", "op_key": "oo-pr"})).await;
    assert_eq!(status, 200, "{said}");
    let candidate = said["entry"].as_str().expect("the revision recorded").to_owned();
    assert!(said["request"].is_string(), "the owner is asked: {said}");

    // THE OWNER-ONLY ACTS, at every entry point a worker has: refused, nothing written.
    let acts_before = count(reader.as_ref(), "SELECT id FROM operational");
    let entries_before = count(reader.as_ref(), "SELECT id FROM entry");
    for (act, _, _, door) in OWNER_ONLY {
        for name in worker_ops(act) {
            let (status, said) =
                op(address, &worker, name, json!({"entry": lesson, "because": "x"})).await;
            refused(status, &said, &format!("{act}: {name}"));
        }
        match door {
            OwnerDoor::Route(path) => {
                let (status, said) = post(address, &worker, path, &json!({})).await;
                if said["kind"] == "CapabilityUnavailable" {
                    // A route only Python hosts (the Magnet panel's): with no Python behind this
                    // server it is not there for anyone, and nothing is done.
                    assert_eq!(status, 503, "{act}: {path}: {said}");
                    assert!(said.to_string().contains("nothing was done"), "{act}: {said}");
                } else {
                    assert_eq!(status, 403, "{act}: {path}: {said}");
                    let error = said["error"].as_str().unwrap_or_default();
                    assert!(error.contains("listed by `orient` as owner_only"), "{act}: {said}");
                    // FU-3, CR4-2: the refusal names the act only where the path alone is that
                    // act; the two routes whose act a body decides keep the pointer alone.
                    if ["/api/entries", "/api/conversations/c-1/turns"].contains(&path) {
                        assert!(error.ends_with("listed by `orient` as owner_only"), "{act}: {said}");
                        for (named, ..) in OWNER_ONLY {
                            assert!(!error.contains(named), "{named} named at {path}: {said}");
                        }
                    } else {
                        assert!(error.contains(&format!("{act}: the owner does this (")), "{act}: {said}");
                    }
                }
            }
            OwnerDoor::Command(command) => {
                let name = command.replace(' ', "_");
                let (status, said) = op(address, &worker, &name, json!({})).await;
                refused(status, &said, &format!("{act}: {name}"));
            }
            OwnerDoor::Refused(name, target) => {
                // Refused for that target to the worker's grant (whose Work the owner granted
                // `initiate_release`, so the door's authority in force admits the operation) and
                // to a grant that holds it outright.
                for token in [&worker, &releasing] {
                    for environment in [target, "day-to-day", "DAY-TO-DAY", "prod"] {
                        let (status, said) = op(address, token, name, json!({
                            "release": "r1", "environment": environment})).await;
                        assert_eq!(status, 403, "{act}: {environment}: {said}");
                        assert_eq!(said["refusal"]["boundary"], "owner-only", "{act}: {said}");
                        // FU-3: the operation's own refusal names the act.
                        assert!(
                            said["error"].as_str().unwrap().contains(&format!("{act}: the owner does this (")),
                            "{act}: {said}"
                        );
                    }
                }
            }
        }
    }
    // The owner's own doors on REAL records, presented with the worker's grant: refused, and
    // each refusal whose path alone is a governance act names it (FU-3).
    let governance = "establish, adopt or retire governance: the owner does this (";
    for (path, body) in [
        (format!("/api/entries/{lesson}/adopt"), json!({"attributed_to": owner, "because": "x"})),
        (format!("/api/entries/{candidate}/adopt"), json!({"attributed_to": owner, "because": "x"})),
        (format!("/api/entries/{lesson}/place"), json!({"attributed_to": owner, "whole_brain": true})),
    ] {
        let (status, said) = post(address, &worker, &path, &body).await;
        assert_eq!(status, 403, "{path}: {said}");
        let error = said["error"].as_str().unwrap_or_default();
        assert!(error.contains("listed by `orient` as owner_only"), "{path}: {said}");
        assert!(error.contains(governance), "{path}: {said}");
    }
    // A refusal that is not an owner-only act's by its path alone keeps the pointer: no act is
    // named. Among them (CR4-2) the owner's routes whose act a body decides, whatever the body
    // carries -- an `establish` or a plain finding at `/api/entries`, a Turn that grants or one
    // that does not -- because the door reads no body before refusing.
    for (path, body) in [
        ("/api/conversations".to_owned(), json!({"name": "Mine"})),
        ("/api/entries".to_owned(), json!({"kind": "finding", "body": {"text": "a plain finding"}})),
        ("/api/entries".to_owned(), json!({"kind": "rule", "body": {"text": "x"}, "establish": true})),
        (
            format!("/api/conversations/{conversation}/turns"),
            json!({"author": owner, "text": "noted", "expectation": work["expectation"]}),
        ),
        (
            format!("/api/conversations/{conversation}/turns"),
            json!({"author": owner, "text": "grant it", "grants": ["initiate_release"],
                   "expectation": work["expectation"]}),
        ),
    ] {
        let (status, said) = post(address, &worker, &path, &body).await;
        assert_eq!(status, 403, "{path}: {said}");
        let error = said["error"].as_str().unwrap_or_default();
        assert!(error.ends_with("listed by `orient` as owner_only"), "{path}: {said}");
        for (act, ..) in OWNER_ONLY {
            assert!(!error.contains(act), "{act} named on a plain refusal at {path}: {said}");
        }
    }
    assert_eq!(count(reader.as_ref(), "SELECT id FROM operational"), acts_before, "nothing acted");
    assert_eq!(count(reader.as_ref(), "SELECT id FROM entry"), entries_before, "nothing recorded");
    let stands = side(&[brain.to_str().unwrap(), "stands", &lesson, &candidate, &rule]);
    assert_eq!(
        stands,
        json!({lesson.clone(): false, candidate.clone(): false, rule.clone(): true}),
        "proposals establish nothing; the owner's rule still stands"
    );
    assert_eq!(
        reached.load(std::sync::atomic::Ordering::SeqCst),
        baseline,
        "nothing was handed to Python"
    );
    serving.abort();
    absent.abort();
}
