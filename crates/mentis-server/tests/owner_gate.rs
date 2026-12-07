//! An EXPOSED front gates every API read on an owner session (server readiness, `front/owner.rs`),
//! on real sockets with a stand-in where Python goes. A loopback front with no public origin is
//! unchanged: that is every other test in this crate.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use mentis_record::{ReadClass, ReadScope, RecordError, RecordReader};
use mentis_server::front::{self, Config, Running};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SECRET: &str = "the-boot-secret";
const OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
const ORIGIN: &str = "https://mentis.example.ts.net";

struct NoRecord;

impl RecordReader for NoRecord {
    fn read_scope(&self, _class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
        Err(RecordError::Sqlite {
            detail: "not in these tests".into(),
        })
    }

    fn corpus_id(&self) -> &str {
        ""
    }
}

/// Answers OK to everything but the mirror's questions, and keeps each head it was sent.
async fn stand_in() -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let kept = kept.clone();
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                let mut chunk = [0; 8192];
                while !buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(got) => buffer.extend_from_slice(&chunk[..got]),
                    }
                }
                let head = String::from_utf8_lossy(&buffer).into_owned();
                if head.starts_with("GET /private/") {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    return;
                }
                kept.lock().unwrap().push(head);
                let _ = stream.write_all(OK).await;
            });
        }
    });
    (address, seen)
}

async fn oidc_discovery() -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let served_origin = origin.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let origin = served_origin.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                    let Ok(got) = stream.read(&mut chunk).await else {
                        return;
                    };
                    if got == 0 {
                        return;
                    }
                    request.extend_from_slice(&chunk[..got]);
                }
                let discovery = String::from_utf8_lossy(&request)
                    .starts_with("GET /.well-known/openid-configuration ");
                let body = if discovery {
                    serde_json::json!({
                        "issuer": origin,
                        "authorization_endpoint": format!("{origin}/authorize"),
                        "token_endpoint": format!("{origin}/token"),
                        "jwks_uri": format!("{origin}/jwks"),
                        "response_types_supported": ["code"],
                        "subject_types_supported": ["public"],
                        "id_token_signing_alg_values_supported": ["RS256"],
                        "code_challenge_methods_supported": ["S256"]
                    })
                } else {
                    serde_json::json!({"keys": []})
                }
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    origin
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A scratch Brain folder and its credential beside it, holding `sessions` (token, expires).
fn scratch(name: &str, credential: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mentis-gate-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("brain")).unwrap();
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::write(dir.join("dist/index.html"), "<index>").unwrap();
    std::fs::write(dir.join("brain.owner-auth.json"), credential).unwrap();
    dir
}

fn credential(sessions: &[(&str, f64)]) -> String {
    let rows: Vec<serde_json::Value> = sessions
        .iter()
        .map(|(token, expires)| {
            serde_json::json!({"sha256": hex(Sha256::digest(token.as_bytes()).as_slice()),
                               "kind": "cookie", "expires": expires})
        })
        .collect();
    serde_json::json!({"format": 1, "install": "inst1", "passphrase": {"scheme": "scrypt"},
                       "sessions": rows})
    .to_string()
}

fn config(dir: &std::path::Path, upstream: SocketAddr, origin: Option<&str>) -> Config {
    let table = dir.join("routes.json");
    std::fs::write(
        &table,
        r#"{"format":1,"routes":[{"id":"pulse","method":"GET","path":"/api/pulse","owner":"rust"},
            {"id":"static","method":"GET","path":"*","owner":"rust"}]}"#,
    )
    .unwrap();
    Config {
        brain: dir.join("brain"),
        workspace: dir.to_path_buf(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream,
        dist: dir.join("dist"),
        route_table: Some(table),
        secret: SECRET.into(),
        drain_limit: Duration::from_secs(5),
        mars: vec!["no-mars-here".into()],
        lanes: None,
        public_origin: origin.map(str::to_owned),
    }
}

async fn up(config: Config) -> Result<SocketAddr, String> {
    let running: Running = front::start_with(config, Arc::new(NoRecord))
        .await
        .map_err(|front::Refused(why)| why)?;
    let address = running.address;
    tokio::spawn(running.serve());
    Ok(address)
}

async fn ask(address: SocketAddr, path: &str, extra: &str) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: mentis.example.ts.net\r\nX-Mentis-Client: 1\r\n{extra}Connection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut got = Vec::new();
    let _ = stream.read_to_end(&mut got).await;
    String::from_utf8_lossy(&got).into_owned()
}

async fn post(address: SocketAddr, path: &str, body: &str, extra: &str) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: mentis.example.ts.net\r\nX-Mentis-Client: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut got = Vec::new();
    let _ = stream.read_to_end(&mut got).await;
    String::from_utf8_lossy(&got).into_owned()
}

fn cookie(answer: &str) -> String {
    answer
        .lines()
        .find_map(|line| line.strip_prefix("Set-Cookie: "))
        .and_then(|line| line.split(';').next())
        .unwrap_or_else(|| panic!("no cookie in {answer}"))
        .to_owned()
}

fn json_body(answer: &str) -> serde_json::Value {
    serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
}

fn totp(secret: &str) -> String {
    let mut held = 0u32;
    let mut bits = 0u32;
    let mut key = Vec::new();
    for byte in secret.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'2'..=b'7' => byte - b'2' + 26,
            _ => panic!("bad base32 secret"),
        };
        held = (held << 5) | u32::from(value);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            key.push((held >> bits) as u8);
            held &= (1u32 << bits).saturating_sub(1);
        }
    }
    let counter = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 30;
    let mut mac = Hmac::<Sha1>::new_from_slice(&key).unwrap();
    mac.update(&counter.to_be_bytes());
    let bytes = mac.finalize().into_bytes();
    let offset = usize::from(bytes[19] & 15);
    let value = (u32::from(bytes[offset] & 0x7f) << 24)
        | (u32::from(bytes[offset + 1]) << 16)
        | (u32::from(bytes[offset + 2]) << 8)
        | u32::from(bytes[offset + 3]);
    format!("{:06}", value % 1_000_000)
}

fn status(answer: &str) -> &str {
    answer.lines().next().unwrap_or("")
}

const LATER: f64 = 4_000_000_000.0;

#[tokio::test(flavor = "multi_thread")]
async fn an_exposed_front_answers_api_reads_only_for_a_live_owner_session() {
    let (python, seen) = stand_in().await;
    let dir = scratch("gate", &credential(&[("live", LATER), ("gone", 1.0)]));
    let front = up(config(&dir, python, Some(ORIGIN))).await.unwrap();

    // Forwarded (Python's) and front-owned reads alike: refused here, never forwarded.
    for path in ["/api/conversations", "/fluid/api/posts", "/api/pulse", "/fluid/api/operations/board"] {
        let got = ask(front, path, "").await;
        assert!(status(&got).contains("401"), "{path}: {got}");
        assert!(got.contains("OwnerAuthRequired"), "{got}");
    }
    let expired = ask(
        front,
        "/api/conversations",
        "Cookie: mentis_owner_inst1=gone\r\n",
    )
    .await;
    assert!(status(&expired).contains("401"), "{expired}");
    let wrong = ask(
        front,
        "/api/conversations",
        "Cookie: mentis_owner_x=live\r\n",
    )
    .await;
    assert!(status(&wrong).contains("401"), "{wrong}");
    assert!(seen.lock().unwrap().is_empty());

    // The two a login needs, and the interface's files, stay open.
    assert!(status(&ask(front, "/api/server", "").await).contains("200"));
    assert!(status(&ask(front, "/api/owner/session", "").await).contains("200"));
    assert!(status(&ask(front, "/", "").await).contains("200"));

    // A live session, by cookie or bearer, goes on as before.
    let cookie = ask(
        front,
        "/api/conversations",
        "Cookie: a=1; mentis_owner_inst1=live\r\n",
    )
    .await;
    assert!(status(&cookie).contains("200"), "{cookie}");
    let bearer = ask(front, "/fluid/api/posts", "Authorization: Bearer live\r\n").await;
    assert!(status(&bearer).contains("200"), "{bearer}");

    // A session ended in the file (revoke) is refused from the next request on.
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        credential(&[("other", LATER)]),
    )
    .unwrap();
    let revoked = ask(
        front,
        "/api/conversations",
        "Cookie: mentis_owner_inst1=live\r\n",
    )
    .await;
    assert!(status(&revoked).contains("401"), "{revoked}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_public_origins_host_is_admitted_and_an_unknown_host_still_is_not() {
    let (python, _) = stand_in().await;
    let dir = scratch("host", &credential(&[("live", LATER)]));
    let front = up(config(&dir, python, Some("https://mentis.home.arpa")))
        .await
        .unwrap();
    for (host, want) in [
        ("mentis.home.arpa", "HTTP/1.1 200"),
        ("evil.example", "HTTP/1.1 421"),
    ] {
        let mut stream = TcpStream::connect(front).await.unwrap();
        let request = format!(
            "GET /api/conversations HTTP/1.1\r\nHost: {host}\r\nX-Mentis-Client: 1\r\nCookie: mentis_owner_inst1=live\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut got = Vec::new();
        let _ = stream.read_to_end(&mut got).await;
        let got = String::from_utf8_lossy(&got).into_owned();
        assert!(got.starts_with(want), "{host}: {got}");
    }
    // Unauthenticated with an unknown Host: the Host refusal keeps its place first.
    let mut stream = TcpStream::connect(front).await.unwrap();
    stream
        .write_all(b"GET /api/conversations HTTP/1.1\r\nHost: evil.example\r\nX-Mentis-Client: 1\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut got = Vec::new();
    let _ = stream.read_to_end(&mut got).await;
    assert!(String::from_utf8_lossy(&got).starts_with("HTTP/1.1 421"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exposed_front_refuses_to_start_in_trusted_local_mode() {
    let (python, _) = stand_in().await;
    let dir = scratch(
        "trusted",
        r#"{"format": 1, "install": "inst1", "mode": "trusted-local", "sessions": []}"#,
    );
    let why = up(config(&dir, python, Some(ORIGIN))).await.unwrap_err();
    assert!(
        why.contains("trusted-local") && why.contains("reached over a network"),
        "{why}"
    );
    // The same file on a loopback front with no public origin: as before, it starts.
    assert!(up(config(&dir, python, None)).await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_loopback_front_does_not_gate_reads() {
    let (python, seen) = stand_in().await;
    let dir = scratch("loopback", &credential(&[]));
    let front = up(config(&dir, python, None)).await.unwrap();
    let mut stream = TcpStream::connect(front).await.unwrap();
    stream
        .write_all(b"GET /api/conversations HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Mentis-Client: 1\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut got = Vec::new();
    let _ = stream.read_to_end(&mut got).await;
    assert_eq!(got, OK);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn first_run_login_session_and_logout_are_entirely_rust_owned() {
    let (python, seen) = stand_in().await;
    let dir = scratch("rust-owner-http", "{}");
    std::fs::remove_file(dir.join("brain.owner-auth.json")).unwrap();
    let front = up(config(&dir, python, Some(ORIGIN))).await.unwrap();

    let setup_code = std::fs::read_to_string(dir.join("brain.owner-auth.json.setup")).unwrap();
    let setup = post(
        front,
        "/api/owner/setup",
        &serde_json::json!({
            "setup_code": setup_code.trim(),
            "passphrase": "a sufficiently long owner passphrase"
        })
        .to_string(),
        "",
    )
    .await;
    assert!(status(&setup).contains("200"), "{setup}");
    assert!(setup.contains("; Secure"), "HTTPS setup cookie: {setup}");
    let first = cookie(&setup);
    assert!(!dir.join("brain.owner-auth.json.setup").exists());

    let session = ask(front, "/api/owner/session", &format!("Cookie: {first}\r\n")).await;
    assert!(session.contains(r#""authenticated":true"#), "{session}");
    assert!(session.contains(r#""via":"cookie""#), "{session}");
    let security = ask(
        front,
        "/api/owner/security",
        &format!("Cookie: {first}\r\n"),
    )
    .await;
    assert!(security.contains(r#""provider":"local""#), "{security}");

    let logout = post(
        front,
        "/api/owner/logout",
        "{}",
        &format!("Cookie: {first}\r\n"),
    )
    .await;
    assert!(logout.contains(r#""ended":true"#), "{logout}");
    let ended = ask(front, "/api/owner/session", &format!("Cookie: {first}\r\n")).await;
    assert!(ended.contains(r#""authenticated":false"#), "{ended}");

    let refused = post(
        front,
        "/api/owner/login",
        r#"{"passphrase":"not the passphrase"}"#,
        "",
    )
    .await;
    assert!(status(&refused).contains("401"), "{refused}");
    assert!(refused.contains("OwnerAuthFailed"), "{refused}");

    let recovery = "abcd-efgh-jkmn-pqrs";
    let mut hash = Sha256::new();
    hash.update(b"mentis-recovery\0abcdefghjkmnpqrs");
    let digest = hex(hash.finalize().as_slice());
    let credential_path = dir.join("brain.owner-auth.json");
    let mut credential: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&credential_path).unwrap()).unwrap();
    credential["mfa"] = serde_json::json!({
        "totp": {"secret": "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", "algorithm": "SHA1",
                 "digits": 6, "period": 30, "enrolled": 1},
        "recovery": [digest]
    });
    std::fs::write(
        &credential_path,
        serde_json::to_vec_pretty(&credential).unwrap(),
    )
    .unwrap();
    let needs_code = post(
        front,
        "/api/owner/login",
        r#"{"passphrase":"a sufficiently long owner passphrase"}"#,
        "",
    )
    .await;
    assert!(
        needs_code.contains("OwnerSecondFactorRequired"),
        "{needs_code}"
    );

    let login = post(
        front,
        "/api/owner/login",
        &serde_json::json!({
            "passphrase": "a sufficiently long owner passphrase",
            "code": recovery
        })
        .to_string(),
        "",
    )
    .await;
    assert!(status(&login).contains("200"), "{login}");
    let logged_in = cookie(&login);
    let session = ask(
        front,
        "/api/owner/session",
        &format!("Cookie: {logged_in}\r\n"),
    )
    .await;
    assert!(session.contains(r#""authenticated":true"#), "{session}");

    assert!(
        seen.lock().unwrap().is_empty(),
        "owner auth never reached Python"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn device_settings_and_passphrase_change_are_rust_owned() {
    let (python, seen) = stand_in().await;
    let dir = scratch("rust-owner-settings", "{}");
    let file = dir.join("brain.owner-auth.json");
    mentis_install::owner_auth::Credential::new(file)
        .set_passphrase("the original owner passphrase")
        .unwrap();
    let front = up(config(&dir, python, Some(ORIGIN))).await.unwrap();

    let login = post(
        front,
        "/api/owner/login",
        r#"{"passphrase":"the original owner passphrase"}"#,
        "",
    )
    .await;
    let first = cookie(&login);
    let bearer = post(
        front,
        "/api/owner/login",
        r#"{"passphrase":"the original owner passphrase","token":true,"label":"owner tool"}"#,
        "",
    )
    .await;
    let bearer = json_body(&bearer)["token"].as_str().unwrap().to_owned();

    let security = ask(
        front,
        "/api/owner/security",
        &format!("Cookie: {first}\r\n"),
    )
    .await;
    assert!(status(&security).contains("200"), "{security}");
    let picture = json_body(&security);
    assert_eq!(picture["devices"].as_array().unwrap().len(), 2, "{picture}");
    assert_eq!(picture["providers"], serde_json::json!([]));
    let pairing_off = post(
        front,
        "/api/owner/nodes/pair",
        r#"{"label":"devbox"}"#,
        &format!("Cookie: {first}\r\n"),
    )
    .await;
    assert!(status(&pairing_off).contains("409"), "{pairing_off}");
    assert!(pairing_off.contains("NodeLinksOff"), "{pairing_off}");
    let tool = picture["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "bearer")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let revoked = post(
        front,
        "/api/owner/sessions/revoke",
        &serde_json::json!({"id": tool}).to_string(),
        &format!("Cookie: {first}\r\n"),
    )
    .await;
    assert_eq!(json_body(&revoked)["was_current"], false);
    let bearer_session = ask(
        front,
        "/api/owner/session",
        &format!("Authorization: Bearer {bearer}\r\n"),
    )
    .await;
    assert_eq!(json_body(&bearer_session)["authenticated"], false);

    let other = post(
        front,
        "/api/owner/login",
        r#"{"passphrase":"the original owner passphrase","token":true}"#,
        "",
    )
    .await;
    assert!(json_body(&other)["token"].is_string());
    let others = post(
        front,
        "/api/owner/sessions/others",
        "{}",
        &format!("Cookie: {first}\r\n"),
    )
    .await;
    assert_eq!(json_body(&others)["ended"], 1);

    let changed = post(
        front,
        "/api/owner/passphrase",
        r#"{"current":"the original owner passphrase","new":"the replacement owner passphrase"}"#,
        &format!("Cookie: {first}\r\n"),
    )
    .await;
    assert!(status(&changed).contains("200"), "{changed}");
    let replacement = cookie(&changed);
    let old = ask(front, "/api/owner/session", &format!("Cookie: {first}\r\n")).await;
    assert_eq!(json_body(&old)["authenticated"], false);
    let new = ask(
        front,
        "/api/owner/session",
        &format!("Cookie: {replacement}\r\n"),
    )
    .await;
    assert_eq!(json_body(&new)["authenticated"], true);
    let old_proof = post(
        front,
        "/api/owner/login",
        r#"{"passphrase":"the original owner passphrase"}"#,
        "",
    )
    .await;
    assert!(status(&old_proof).contains("401"), "{old_proof}");
    let new_proof = post(
        front,
        "/api/owner/login",
        r#"{"passphrase":"the replacement owner passphrase"}"#,
        "",
    )
    .await;
    assert!(status(&new_proof).contains("200"), "{new_proof}");
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn oidc_provider_settings_are_rust_owned_and_never_return_the_secret() {
    let (python, seen) = stand_in().await;
    let dir = scratch("rust-owner-providers", "{}");
    let file = dir.join("brain.owner-auth.json");
    mentis_install::owner_auth::Credential::new(file)
        .set_passphrase("the provider settings passphrase")
        .unwrap();
    let issuer = oidc_discovery().await;
    let front = up(config(&dir, python, Some(ORIGIN))).await.unwrap();
    let login = post(
        front,
        "/api/owner/login",
        r#"{"passphrase":"the provider settings passphrase"}"#,
        "",
    )
    .await;
    let owner = cookie(&login);

    let without_proof = post(
        front,
        "/api/owner/providers/save",
        r#"{"name":"corp","issuer":"http://127.0.0.1:9","client_id":"mentis","client_secret":"super-private-value"}"#,
        &format!("Cookie: {owner}\r\n"),
    )
    .await;
    assert!(status(&without_proof).contains("401"), "{without_proof}");
    let insecure = post(
        front,
        "/api/owner/providers/save",
        r#"{"name":"corp","issuer":"http://example.com","client_id":"mentis","client_secret":"super-private-value","passphrase":"the provider settings passphrase"}"#,
        &format!("Cookie: {owner}\r\n"),
    )
    .await;
    assert!(status(&insecure).contains("400"), "{insecure}");
    let saved = post(
        front,
        "/api/owner/providers/save",
        &serde_json::json!({"name":"corp","label":"Corporate sign-in","issuer":issuer,
            "client_id":"mentis","client_secret":"super-private-value",
            "passphrase":"the provider settings passphrase"})
        .to_string(),
        &format!("Cookie: {owner}\r\n"),
    )
    .await;
    assert!(status(&saved).contains("200"), "{saved}");
    assert!(!saved.contains("super-private-value"), "{saved}");

    let security = ask(
        front,
        "/api/owner/security",
        &format!("Cookie: {owner}\r\n"),
    )
    .await;
    let picture = json_body(&security);
    assert_eq!(picture["providers"][0]["id"], "oidc:corp");
    assert_eq!(picture["providers"][0]["has_secret"], true);
    assert_eq!(picture["providers"][0]["bound"], serde_json::json!([]));
    assert!(!security.contains("super-private-value"), "{security}");
    let page = ask(front, "/owner/login", "").await;
    assert!(page.contains("Sign in with Corporate sign-in"), "{page}");
    let begun = ask(front, "/owner/oidc/start?provider=corp&next=/quiet2", "").await;
    assert!(status(&begun).contains("302"), "{begun}");
    assert!(begun.contains("code_challenge_method=S256"), "{begun}");
    assert!(begun.contains("Set-Cookie: mentis_oidc_"), "{begun}");
    let expired = ask(front, "/owner/oidc/callback?state=not-held", "").await;
    assert!(status(&expired).contains("400"), "{expired}");

    let removed = post(
        front,
        "/api/owner/providers/remove",
        r#"{"name":"corp"}"#,
        &format!("Cookie: {owner}\r\n"),
    )
    .await;
    assert_eq!(json_body(&removed)["ok"], true);
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn mfa_enrolment_recovery_and_disable_are_rust_owned() {
    let (python, seen) = stand_in().await;
    let dir = scratch("rust-owner-mfa", "{}");
    let file = dir.join("brain.owner-auth.json");
    mentis_install::owner_auth::Credential::new(file)
        .set_passphrase("the MFA settings passphrase")
        .unwrap();
    let front = up(config(&dir, python, Some(ORIGIN))).await.unwrap();
    let login = post(
        front,
        "/api/owner/login",
        r#"{"passphrase":"the MFA settings passphrase"}"#,
        "",
    )
    .await;
    let owner = cookie(&login);

    let begun = post(
        front,
        "/api/owner/mfa/begin",
        r#"{"passphrase":"the MFA settings passphrase"}"#,
        &format!("Cookie: {owner}\r\n"),
    )
    .await;
    assert!(status(&begun).contains("200"), "{begun}");
    let begun = json_body(&begun);
    let secret = begun["secret"].as_str().unwrap();
    assert!(
        begun["uri"]
            .as_str()
            .unwrap()
            .starts_with("otpauth://totp/")
    );
    let confirmed = post(
        front,
        "/api/owner/mfa/confirm",
        &serde_json::json!({"code": totp(secret)}).to_string(),
        &format!("Cookie: {owner}\r\n"),
    )
    .await;
    assert!(status(&confirmed).contains("200"), "{confirmed}");
    let recovery = json_body(&confirmed)["recovery_codes"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(recovery.len(), 10);

    let security = ask(
        front,
        "/api/owner/security",
        &format!("Cookie: {owner}\r\n"),
    )
    .await;
    assert_eq!(json_body(&security)["mfa"]["enabled"], true);
    let rotated = post(
        front,
        "/api/owner/mfa/recovery",
        &serde_json::json!({
            "passphrase": "the MFA settings passphrase",
            "code": recovery[0]
        })
        .to_string(),
        &format!("Cookie: {owner}\r\n"),
    )
    .await;
    assert!(status(&rotated).contains("200"), "{rotated}");
    let rotated = json_body(&rotated)["recovery_codes"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(rotated.len(), 10);
    let disabled = post(
        front,
        "/api/owner/mfa/disable",
        &serde_json::json!({
            "passphrase": "the MFA settings passphrase",
            "code": rotated[0]
        })
        .to_string(),
        &format!("Cookie: {owner}\r\n"),
    )
    .await;
    assert!(status(&disabled).contains("200"), "{disabled}");
    let security = ask(
        front,
        "/api/owner/security",
        &format!("Cookie: {owner}\r\n"),
    )
    .await;
    assert_eq!(json_body(&security)["mfa"]["enabled"], false);
    assert!(seen.lock().unwrap().is_empty());
}

/// SECVERIFY (area 4): Python refuses EVERY state-changing request whose `Origin` is not this
/// server's, before anything else is looked at (`_Handler.do_POST` -> `_refused_origin`). The
/// front applied that only to its native stop/control doors: its owner login/logout/revoke doors
/// and the native writes (record-only posts, Conversation turns, Sources, perspectives) went on
/// for a foreign Origin. Not reachable from a browser alone (each also needs `X-Mentis-Client`,
/// and a preflight grants nothing), but it is the first check Python makes, and here it was not
/// made at all.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_from_another_origin_is_refused_by_every_door_the_front_answers() {
    let (python, seen) = stand_in().await;
    let dir = scratch("foreign-origin", &credential(&[("live", LATER)]));
    let config = config(&dir, python, Some(ORIGIN));
    std::fs::write(
        config.route_table.as_ref().unwrap(),
        r#"{"format":1,"routes":[
            {"id":"record-only-post","method":"POST","path":"/fluid/api/posts","owner":"rust"},
            {"id":"conversation-turns","method":"POST","path":"/api/conversations/{}/turns","owner":"rust"},
            {"id":"conversation-participants","method":"POST","path":"/api/conversations/{}/participants","owner":"rust"},
            {"id":"source-plan","method":"POST","path":"/api/sources/plan","owner":"rust"},
            {"id":"source-bind","method":"POST","path":"/api/sources/bind","owner":"rust"},
            {"id":"magnet-perspective-create","method":"POST","path":"/fluid/api/magnets/{}/perspectives","owner":"rust"},
            {"id":"magnet-activate","method":"POST","path":"/fluid/api/magnets/{}/activate","owner":"rust"},
            {"id":"static","method":"GET","path":"*","owner":"rust"}]}"#,
    )
    .unwrap();
    let front = up(config).await.unwrap();
    let live = "Cookie: mentis_owner_inst1=live\r\n";
    for path in [
        "/api/owner/logout",
        "/api/owner/sessions/revoke",
        "/api/owner/login",
        "/fluid/api/posts",
        "/api/conversations/c-1/turns",
        "/api/conversations/c-1/participants",
        "/api/sources/plan",
        "/api/sources/bind",
        "/fluid/api/magnets/m-1/perspectives",
        "/fluid/api/magnets/m-1/activate",
    ] {
        for origin in ["https://evil.example", "null"] {
            let got = post(
                front,
                path,
                r#"{"all": true, "passphrase": "x"}"#,
                &format!("{live}Origin: {origin}\r\n"),
            )
            .await;
            assert!(status(&got).contains("403"), "{path} from {origin}: {got}");
            assert!(got.contains("PermissionError"), "{path}: {got}");
        }
    }
    assert!(seen.lock().unwrap().is_empty(), "nothing reached Python");
    // the session the foreign requests tried to end is still live, and this server's own
    // origin is admitted as before
    let session = ask(front, "/api/owner/session", live).await;
    assert_eq!(json_body(&session)["authenticated"], true, "{session}");
    let logout = post(
        front,
        "/api/owner/logout",
        "{}",
        &format!("{live}Origin: {ORIGIN}\r\n"),
    )
    .await;
    assert!(status(&logout).contains("200"), "{logout}");
}
