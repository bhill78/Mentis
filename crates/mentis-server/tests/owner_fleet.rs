//! Fleet is additive to the real owner-auth socket route. No Brain is opened.
use mentis_record::{ReadClass, ReadScope, RecordError, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

struct NoRecord;
impl RecordReader for NoRecord {
    fn read_scope(&self, _: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
        Err(RecordError::Sqlite {
            detail: "no Brain in owner fleet tests".into(),
        })
    }
    fn corpus_id(&self) -> &str {
        ""
    }
}

struct Fixture {
    address: SocketAddr,
    dir: PathBuf,
    shared: Arc<front::Shared>,
    serving: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.serving.abort();
    }
}
async fn fixture(name: &str, exposed: bool, trusted: bool) -> Fixture {
    let dir =
        std::env::temp_dir().join(format!("mentis-owner-fleet-{}-{name}", std::process::id()));
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::create_dir_all(dir.join("brain")).unwrap();
    std::fs::write(dir.join("dist/index.html"), "fixture").unwrap();
    let rows: Vec<Value> = [("live-cookie", "cookie", 9e12), ("live-bearer", "bearer", 9e12),
        ("expired-owner", "bearer", 1.0), ("node-token", "node", 9e12)].into_iter().map(|(token, kind, expires)| {
        let digest: String = Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        json!({"sha256": digest, "kind": kind, "expires": expires, "node": "paired-1", "label": "Worker"})
    }).collect();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({"format": 1, "install": "fleet-test",
        "mode": if trusted { "trusted-local" } else { "authenticated" },
        "passphrase": if trusted { Value::Null } else { json!({"scheme": "scrypt"}) }, "sessions": rows})
        .to_string(),
    )
    .unwrap();
    let running = front::start_with(
        Config {
            brain: dir.join("brain"),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist: dir.join("dist"),
            route_table: None,
            secret: "private-boot-secret".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["no-mars-here".into()],
            lanes: None,
            public_origin: exposed.then(|| "https://fleet.example".into()),
        },
        Arc::new(NoRecord),
    )
    .await
    .unwrap_or_else(|front::Refused(why)| panic!("{why}"));
    Fixture {
        address: running.address,
        dir,
        shared: running.shared.clone(),
        serving: tokio::spawn(running.serve()),
    }
}
async fn ask(f: &Fixture, headers: &str) -> String {
    let mut socket = TcpStream::connect(f.address).await.unwrap();
    socket.write_all(format!("GET /api/owner/security HTTP/1.1\r\nHost: 127.0.0.1\r\n{headers}Connection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), socket.read_to_end(&mut answer))
        .await
        .unwrap()
        .unwrap();
    String::from_utf8(answer).unwrap()
}
fn body(answer: &str) -> Value {
    serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[tokio::test]
async fn fleet_refuses_missing_invalid_expired_node_and_boot_credentials() {
    let f = fixture("negative", true, false).await;
    for header in [
        "",
        "Authorization: Bearer invalid\r\n",
        "Authorization: Bearer expired-owner\r\n",
        "Authorization: Bearer node-token\r\n",
        "Authorization: Bearer private-boot-secret\r\n",
        "X-Mentis-Secret: private-boot-secret\r\n",
        "Cookie: mentis_owner_fleet-test=invalid\r\n",
    ] {
        let answer = ask(&f, header).await;
        assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
        assert!(body(&answer).get("fleet").is_none());
    }
}

#[tokio::test]
async fn fleet_accepts_cookie_and_bearer_and_preserves_security_fields() {
    let f = fixture("positive", true, false).await;
    for header in [
        "Authorization: Bearer live-bearer\r\n",
        "Cookie: mentis_owner_fleet-test=live-cookie\r\n",
    ] {
        let answer = ask(&f, header).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        let public = body(&answer);
        for field in [
            "devices",
            "nodes",
            "node_links",
            "passphrase",
            "mfa",
            "providers",
            "current",
            "mode",
        ] {
            assert!(public.get(field).is_some(), "missing {field}");
        }
        assert_eq!(public["fleet"]["format"], 1);
        assert_eq!(public["fleet"]["machines"].as_array().unwrap().len(), 2);
        assert_eq!(
            public["fleet"]["machines"][0]["freshness"]["state"],
            "measured"
        );
        let unlinked = &public["fleet"]["machines"][1];
        assert_eq!(unlinked["status"], "not linked");
        assert_eq!(unlinked["freshness"]["state"], "unknown");
        assert!(unlinked["measured"]["cpus"].is_null());
        for private in [
            "private-boot-secret",
            "live-cookie",
            "live-bearer",
            "node-token",
            "sha256",
            "workspaces",
            "mars.exe",
        ] {
            assert!(!answer.contains(private), "leaked {private}");
        }
        assert!(!answer.contains(&*f.dir.to_string_lossy()));
    }
}

#[tokio::test]
async fn fleet_on_loopback_still_requires_owner_unless_explicitly_trusted_local() {
    let f = fixture("local-auth", false, false).await;
    // The owner route itself checks authentication even without the exposed-front gate.
    assert!(ask(&f, "").await.starts_with("HTTP/1.1 401"));
    let trusted = fixture("trusted", false, true).await;
    let answer = ask(&trusted, "").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(body(&answer)["mode"], "trusted-local");
}

#[tokio::test]
async fn fleet_filters_real_link_facts_and_uses_server_receipt_time() {
    let f = fixture("remote", true, false).await;
    let (mut remote, server) = tokio::io::duplex(16384);
    let (reader, writer) = tokio::io::split(server);
    let link = f.shared.mars().attach("paired-1", None, reader, writer);
    let hello = json!({"jsonrpc": "2.0", "method": "_mentis/node", "params": {
        "workspaces": ["C:/private/work"], "mars": "C:/private/mars.exe", "secret": "hello-secret",
        "platform": "windows-x86_64", "received_at": 1.0,
        "capabilities": ["repo:mentis"], "jobs": {"slots": 2, "cpus": 4, "env": ["PRIVATE_KEY"]},
        "machine": {"cpus": 12, "memory_total_mb": 16000, "memory_available_mb": 8000,
            "unavailable": {"disk": "C:/private/disk"}, "cpu_pct": 99}
    }});
    remote
        .write_all(format!("{hello}\n").as_bytes())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while link.facts().is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let answer = ask(&f, "Authorization: Bearer live-bearer\r\n").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let machine = body(&answer)["fleet"]["machines"][1].clone();
    assert_eq!(machine["freshness"]["state"], "measured");
    assert!(machine["freshness"]["received_at"].as_f64().unwrap() > 1.0);
    assert_eq!(machine["declared"]["job_slots"], 2);
    assert_eq!(machine["measured"]["cpus"], 12);
    assert!(machine["measured"]["cpu_utilization_pct"].is_null());
    for private in ["C:/private", "hello-secret", "PRIVATE_KEY", "cpu_pct"] {
        assert!(!answer.contains(private), "leaked {private}: {answer}");
    }
    link.cut();
}
