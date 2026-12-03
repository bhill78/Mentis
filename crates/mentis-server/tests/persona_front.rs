//! Python-free end-to-end proof for Personas, Conversation instructions, and Participant
//! management (`rename`, `runtime-default`, `designated-persona`) on a fresh `Brain::create`
//! served with `route-table.no-python.json` and no Python upstream:
//!
//! 1. Verifies owner authentication, `X-Mentis-Client`, cross-origin `Origin`, worker grant,
//!    `X-Mentis-Brain`, and `Content-Type` enforcement across all five routes.
//! 2. Exercises the real Quiet workflow: create & establish a Persona, add a Conversation
//!    instruction, add a Participant, rename it, set its default runtime against MARS's catalogue,
//!    designate its Persona, verify the native read routes reflect every change, dispatch a real
//!    ask-participant turn that inherits the designated Persona, default runtime, and Conversation
//!    instruction, then clear the designation and switch to runtime-auto.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TOKEN: &str = "persona-front-owner-token";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn interpreter() -> String {
    std::env::var("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON plays the stand-in MARS")
}

async fn send(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Value>,
    extra_headers: &str,
    content_type: Option<&str>,
) -> (u16, Value) {
    let body = body.map(Value::to_string).unwrap_or_default();
    let framing = if method == "GET" {
        String::new()
    } else if body.is_empty() {
        "Content-Length: 0\r\n".to_owned()
    } else {
        let ctype = content_type.unwrap_or("application/json");
        format!("Content-Type: {ctype}\r\nContent-Length: {}\r\n", body.len())
    };
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: {address}\r\n{extra_headers}{framing}\
                 Connection: close\r\n\r\n{body}"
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
        serde_json::from_slice(&response[split + 4..]).unwrap_or(Value::Null),
    )
}

fn under(reader: &dyn RecordReader, request: &str) -> Vec<String> {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut acts = Vec::new();
    scope
        .query(
            "SELECT act || ' ' || COALESCE(detail, '') FROM operational WHERE caused_by = ?1 \
             OR caused_by IN (SELECT id FROM operational WHERE caused_by = ?1) ORDER BY seq",
            &[Param::Text(request)],
            &mut |row| {
                acts.push(row.value(0)?.text().unwrap_or_default().to_owned());
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    acts
}

fn deliveries_for(reader: &dyn RecordReader, participant: &str) -> Vec<String> {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut out = Vec::new();
    scope
        .query(
            "SELECT COALESCE(behavioural_sources, '') FROM delivery WHERE participant = ?1 ORDER BY seq",
            &[Param::Text(participant)],
            &mut |row| {
                out.push(row.value(0)?.text().unwrap_or_default().to_owned());
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fresh_brain_without_python_manages_personas_instructions_and_participants_end_to_end() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("persona-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    mentis_record::Brain::create(&root).unwrap();
    let (owner, welcome) = mentis_install::initialize_new_brain(&root).unwrap();

    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    std::fs::write(
        dist.join("render-check.js"),
        "var MentisRenderCheck = {\
         extractPost: function () { return {objects: []} },\
         checkRendering: function () { return {blocks: 0, errors: 0, warnings: 0, \
                                                problems: [], types: [], about: []} }};",
    )
    .unwrap();
    let digest: String = Sha256::digest(TOKEN.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({"format": 1, "install": "persona-front", "passphrase": {},
               "sessions": [{"sha256": digest, "expires": 4_000_000_000_u64, "kind": "bearer"}]})
        .to_string(),
    )
    .unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();

    // One test in this integration binary, so launch settings do not race another test.
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    unsafe { std::env::set_var("MENTIS_RUST_WRITES", mentis_install::runtime::CORE_WRITES) };

    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "persona-front".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec![
                interpreter(),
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

    let signed = format!("X-Mentis-Client: 1\r\nAuthorization: Bearer {TOKEN}\r\n");

    // 1. Add an agent participant so we can exercise every route on real ids.
    let (status, added) = send(
        address,
        "POST",
        &format!("/api/conversations/{welcome}/participants"),
        Some(&json!({"alias": "@Helper", "author": owner, "op": "add-helper"})),
        &signed,
        None,
    )
    .await;
    assert_eq!(status, 200, "{added}");
    let helper = added["participant"].as_str().unwrap().to_owned();

    // 2. Door/CSRF/auth/brain/content-type checks across all five routes.
    let routes = [
        "/api/personas".to_owned(),
        format!("/api/conversations/{welcome}/instructions"),
        format!("/api/participants/{helper}/rename"),
        format!("/api/participants/{helper}/runtime-default"),
        format!("/api/participants/{helper}/designated-persona"),
    ];
    for route in &routes {
        // Missing owner auth -> 401
        let (st, body) = send(address, "POST", route, Some(&json!({})), "X-Mentis-Client: 1\r\n", None).await;
        assert_eq!(st, 401, "expected 401 unauthenticated on {route}: {body}");
        // Missing X-Mentis-Client -> 403
        let (st, body) = send(
            address,
            "POST",
            route,
            Some(&json!({})),
            &format!("Authorization: Bearer {TOKEN}\r\n"),
            None,
        )
        .await;
        assert_eq!(st, 403, "expected 403 missing client header on {route}: {body}");
        // Cross-origin CSRF -> 403
        let (st, body) = send(
            address,
            "POST",
            route,
            Some(&json!({})),
            &format!("{signed}Origin: https://evil.example\r\n"),
            None,
        )
        .await;
        assert_eq!(st, 403, "expected 403 cross-origin on {route}: {body}");
        // Worker grant rejected at API door -> 403
        let (st, body) = send(
            address,
            "POST",
            route,
            Some(&json!({})),
            &format!("{signed}X-Mentis-Worker: some-grant\r\n"),
            None,
        )
        .await;
        assert_eq!(st, 403, "expected 403 worker grant on {route}: {body}");
        // Wrong X-Mentis-Brain -> 409
        let (st, body) = send(
            address,
            "POST",
            route,
            Some(&json!({})),
            &format!("{signed}X-Mentis-Brain: wrong-brain-id\r\n"),
            None,
        )
        .await;
        assert_eq!(st, 409, "expected 409 wrong brain on {route}: {body}");
        // Wrong Content-Type -> 415
        let (st, body) = send(
            address,
            "POST",
            route,
            Some(&json!({})),
            &signed,
            Some("text/plain"),
        )
        .await;
        assert_eq!(st, 415, "expected 415 wrong content-type on {route}: {body}");
    }

    // 3. Personas: propose (not listed in GET /api/personas), then establish (listed!).
    let (st, proposed) = send(
        address,
        "POST",
        "/api/personas",
        Some(&json!({
            "name": "DraftPersona",
            "behaviour": "Only proposed.",
            "attributed_to": owner,
        })),
        &signed,
        None,
    )
    .await;
    assert_eq!(st, 200, "{proposed}");
    assert_eq!(proposed["standing"]["stands"], false, "{proposed}");

    let (st, created) = send(
        address,
        "POST",
        "/api/personas",
        Some(&json!({
            "name": "Researcher",
            "behaviour": "Verify every fact from the record.",
            "about": "careful analysis",
            "attributed_to": owner,
            "establish": true,
        })),
        &signed,
        None,
    )
    .await;
    assert_eq!(st, 200, "{created}");
    assert_eq!(created["standing"]["stands"], true, "{created}");
    let persona_id = created["persona"].as_str().unwrap().to_owned();

    let (st, listed) = send(address, "GET", "/api/personas", None, &signed, None).await;
    assert_eq!(st, 200, "{listed}");
    let personas = listed["personas"].as_array().unwrap();
    assert!(
        personas.iter().any(|p| p["persona"] == persona_id && p["name"] == "Researcher"),
        "established persona missing from GET /api/personas: {listed}"
    );
    assert!(
        !personas.iter().any(|p| p["name"] == "DraftPersona"),
        "proposed persona should not appear in GET /api/personas: {listed}"
    );

    // 4. Conversation instructions: non-owner establish refused, owner establish succeeds & reads back.
    let (st, refused) = send(
        address,
        "POST",
        &format!("/api/conversations/{welcome}/instructions"),
        Some(&json!({
            "text": "Agent tries to establish.",
            "attributed_to": helper,
            "establish": true,
        })),
        &signed,
        None,
    )
    .await;
    assert_eq!(st, 200, "{refused}");
    assert!(
        refused["error"].as_str().unwrap_or("").contains("only the owner may establish"),
        "{refused}"
    );

    let (st, instr) = send(
        address,
        "POST",
        &format!("/api/conversations/{welcome}/instructions"),
        Some(&json!({
            "text": "Keep answers concise and grounded.",
            "about": "style",
            "attributed_to": owner,
            "establish": true,
        })),
        &signed,
        None,
    )
    .await;
    assert_eq!(st, 200, "{instr}");
    assert_eq!(instr["governs"], true, "{instr}");
    assert_eq!(instr["standing"]["stands"], true, "{instr}");
    let instr_id = instr["entry"].as_str().unwrap().to_owned();

    let (st, conv_get) = send(
        address,
        "GET",
        &format!("/api/conversations/{welcome}"),
        None,
        &signed,
        None,
    )
    .await;
    assert_eq!(st, 200, "{conv_get}");
    let conv_instrs = conv_get["instructions"].as_array().unwrap();
    assert!(
        conv_instrs
            .iter()
            .any(|row| row["id"] == instr_id && row["text"] == "Keep answers concise and grounded."),
        "GET /api/conversations/{welcome} instructions did not return {instr_id}: {conv_get}"
    );
    let (st, governs) = send(
        address,
        "GET",
        &format!("/api/conversations/{welcome}/governs"),
        None,
        &signed,
        None,
    )
    .await;
    assert_eq!(st, 200, "{governs}");
    assert!(
        governs["governing"].as_array().unwrap().iter().any(|row| {
            row["entry"] == instr_id
                && row["kind"] == "conversation-instruction"
                && row["placed"] == json!(["conversation"])
                && row["text"] == "Keep answers concise and grounded."
        }),
        "GET /api/conversations/{welcome}/governs did not return {instr_id}: {governs}"
    );

    // 5. Rename Participant: @Helper -> @Analyst.
    let (st, renamed) = send(
        address,
        "POST",
        &format!("/api/participants/{helper}/rename"),
        Some(&json!({
            "alias": "Analyst",
            "attributed_to": owner,
            "because": "role clarity",
        })),
        &signed,
        None,
    )
    .await;
    assert_eq!(st, 200, "{renamed}");
    assert_eq!(renamed["ok"], true, "{renamed}");
    assert_eq!(renamed["alias"], "@Analyst", "{renamed}");
    assert_eq!(renamed["was"], "@Helper", "{renamed}");

    // 6. Runtime default: unknown refused against stand-in MARS, known ("native-stand-in") accepted.
    let (st, bad_rt) = send(
        address,
        "POST",
        &format!("/api/participants/{helper}/runtime-default"),
        Some(&json!({"runtime": "bogus-runtime", "attributed_to": owner})),
        &signed,
        None,
    )
    .await;
    assert_eq!(st, 200, "{bad_rt}");
    assert_eq!(bad_rt["known"], json!(["native-stand-in"]), "{bad_rt}");

    let (st, good_rt) = send(
        address,
        "POST",
        &format!("/api/participants/{helper}/runtime-default"),
        Some(&json!({"runtime": "native-stand-in", "attributed_to": owner})),
        &signed,
        None,
    )
    .await;
    assert_eq!(st, 200, "{good_rt}");
    assert_eq!(good_rt["default_runtime"], "native-stand-in", "{good_rt}");
    assert_eq!(good_rt["runtime_mode"], "default", "{good_rt}");

    // 7. Designate Persona on @Analyst.
    let (st, desig) = send(
        address,
        "POST",
        &format!("/api/participants/{helper}/designated-persona"),
        Some(&json!({
            "persona": persona_id,
            "attributed_to": owner,
            "because": "research lead",
        })),
        &signed,
        None,
    )
    .await;
    assert_eq!(st, 200, "{desig}");
    assert_eq!(desig["designated_persona"]["resolved"], true, "{desig}");
    assert_eq!(desig["designated_persona"]["persona"], persona_id, "{desig}");
    assert_eq!(desig["designated_persona"]["name"], "Researcher", "{desig}");
    assert_eq!(desig["designated_persona"]["source"], "designation", "{desig}");

    // Verify GET /api/participants reflects rename, runtime-default, and designated-persona.
    let (st, people) = send(address, "GET", "/api/participants", None, &signed, None).await;
    assert_eq!(st, 200, "{people}");
    let analyst = people["participants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["participant"] == helper)
        .unwrap_or_else(|| panic!("participant {helper} missing from {people}"));
    assert_eq!(analyst["alias"], "@Analyst", "{analyst}");
    assert_eq!(analyst["default_runtime"], "native-stand-in", "{analyst}");
    assert_eq!(analyst["runtime_mode"], "default", "{analyst}");
    assert_eq!(analyst["designated_persona"]["persona"], persona_id, "{analyst}");

    // 8. Dispatch real work to @Analyst with runtime=null, persona=null: native dispatch uses the
    //    declared runtime default, designated Persona, and Conversation instruction.
    let post = json!({
        "conversation": welcome,
        "author": owner,
        "text": "Report status.",
        "parts": [{"type": "text", "text": "Report status."}],
        "addressed_to": [helper],
        "topics": [],
        "because": null,
        "action": "ask-participant",
        "op": "ask-analyst",
        "dispatch": [{
            "participant": helper,
            "runtime": null,
            "model": null,
            "effort": null,
            "persona": null,
            "new_instance": false,
            "coordinate": false,
        }]
    });
    let (st, posted) = send(address, "POST", "/fluid/api/posts", Some(&post), &signed, None).await;
    assert_eq!(st, 200, "{posted}");
    assert_eq!(posted["dispatched"], 1, "{posted}");
    let request = posted["expectations"][0].as_str().unwrap().to_owned();

    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let acts = under(reader.as_ref(), &request);
        if acts.iter().any(|a| a.starts_with("expectation-met ")) {
            assert!(
                acts.iter().any(|a| a.starts_with("execution-started ") && a.contains(&persona_id)),
                "execution-started did not carry designated persona {persona_id}: {acts:#?}"
            );
            assert!(
                acts.iter().any(|a| a.starts_with("execution-started ") && a.contains("native-stand-in")),
                "execution-started did not use default runtime native-stand-in: {acts:#?}"
            );
            break;
        }
        assert!(Instant::now() < deadline, "dispatch did not finish: {acts:#?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Verify delivery carried the established Conversation instruction and Persona.
    let delivered = deliveries_for(reader.as_ref(), &helper);
    assert!(
        delivered.iter().any(|s| s.contains(&instr_id) && s.contains(&persona_id)),
        "delivery behavioural_sources missing instruction {instr_id} or persona {persona_id}: {delivered:#?}"
    );

    // 9. End designation and switch runtime-default to runtime-auto.
    let (st, ended) = send(
        address,
        "POST",
        &format!("/api/participants/{helper}/designated-persona"),
        Some(&json!({"persona": null, "attributed_to": owner})),
        &signed,
        None,
    )
    .await;
    assert_eq!(st, 200, "{ended}");
    assert_eq!(ended["designated_persona"]["resolved"], false, "{ended}");
    assert_eq!(ended["ended"].as_array().unwrap().len(), 1, "{ended}");

    let (st, auto_rt) = send(
        address,
        "POST",
        &format!("/api/participants/{helper}/runtime-default"),
        Some(&json!({"runtime": null, "attributed_to": owner})),
        &signed,
        None,
    )
    .await;
    assert_eq!(st, 200, "{auto_rt}");
    assert_eq!(auto_rt["default_runtime"], Value::Null, "{auto_rt}");
    assert_eq!(auto_rt["runtime_mode"], "auto", "{auto_rt}");

    serving.abort();

    // Brain integrity verified natively without Python.
    let verifier = front::brain::verifier();
    let verified: Value = serde_json::from_str(
        &front::brain::verify_record_report::<front::brain::Opener, _>(&root, &verifier).unwrap(),
    )
    .unwrap();
    assert_eq!(verified["intact"], true, "chain verify failed: {verified}");
}
