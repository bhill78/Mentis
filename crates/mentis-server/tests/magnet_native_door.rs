//! A natively dispatched Magnet run at the agent door, for a Magnet this Brain does not hold: its
//! confinement cannot be confirmed, so every call is refused, by the front where it confines the
//! read itself (`magnet_scope`, `kinds`/`capabilities`/`history`/`resolve`) and by Python, handed
//! the grant, for the rest. A real front and a real Python server. (The name is kept from when the
//! front confined nothing; `tests/magnet_scope.rs` holds the front's confinement to Python's.)

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use mentis_server::front::grants::{Grant, Identity};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const SECRET: &str = "magnet-native-door-secret";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let executable =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut command = Command::new(executable);
    command
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    command
}

fn seed_brain() -> (PathBuf, Value) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("magnet-native-door-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let made = python()
        .arg(repo_root().join("crates/mentis-server/tests/support/resumption_side.py"))
        .arg("wiring")
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    (root, serde_json::from_slice(&made.stdout).unwrap())
}

/// Python's server over the test's Brain, holding the front's boot secret; ended when dropped.
struct Python {
    process: Child,
    address: std::net::SocketAddr,
}

impl Python {
    fn start(root: &Path) -> Python {
        let mut process = python()
            .arg(repo_root().join("crates/mentis-server/tests/support/handover_upstream.py"))
            .arg(root)
            .arg(SECRET)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut said)
            .unwrap();
        let port: u16 = said.trim().parse().expect("the port Python serves");
        Python {
            process,
            address: ([127, 0, 0, 1], port).into(),
        }
    }
}

impl Drop for Python {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// One worker call: its status and body.
async fn ask(
    front: std::net::SocketAddr,
    brain: &Path,
    token: &str,
    op: &str,
    args: Value,
) -> (u16, String) {
    let body = json!({"corpus": brain.to_str().unwrap(), "op": op, "args": args}).to_string();
    let request = format!(
        "POST /api/worker HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\n\
         X-Mentis-Worker: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        front.port(),
        body.len()
    );
    let mut stream = TcpStream::connect(front).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(60), stream.read_to_end(&mut answer)).await;
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let status = answer
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .unwrap_or_else(|| panic!("{op}: no answer: {answer}"));
    let body = answer.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    (status, body.to_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_magnet_run_is_answered_by_python_s_confinement_never_here() {
    let (root, seeded) = seed_brain();
    let id = |name: &str| seeded[name].as_str().unwrap().to_owned();
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let upstream = Python::start(&root);
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();

    // This integration-test binary contains one test, so its launch setting cannot race another.
    // Leases are written here when the family is on: a Magnet's claim must still go to Python.
    unsafe { std::env::set_var("MENTIS_RUST_WRITES", "leases") };
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: root.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: upstream.address,
            dist,
            route_table: None,
            secret: SECRET.into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["no-mars-here".into()],
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let front = running.address;
    let grants = running.native_grants();
    let serving = tokio::spawn(running.serve());

    let grant = |scope: &str, execution: &str| {
        let prepared = grants
            .prepare(Grant {
                corpus: id("brain"),
                scope: scope.into(),
                operations: Some(Vec::new()),
                identity: Some(Identity {
                    instance: Some(execution.into()),
                    participant: Some(id("agent")),
                    runtime: Some("native-stand-in".into()),
                    expectation: Some(id("parent")),
                    conversation: None,
                    run: None,
                    persona: None,
                    host: None,
                }),
                delivered: Some(Vec::new()),
            })
            .unwrap();
        prepared.activate().unwrap();
        prepared
    };

    // A Magnet this Brain does not hold: Python confirms no scope for it, so every call is refused.
    // Each of these the front answers or writes itself for an ordinary run.
    let magnet = grant("magnet:mag-0000000000", "exe-magnet");
    for (op, args) in [
        ("orient", json!({})),
        ("resolve", json!({"ref": id("agent")})),
        ("history", json!({"participant": id("agent")})),
        ("kinds", json!({})),
        ("capabilities", json!({})),
        (
            "claim_resource",
            json!({"resource": "port:1", "op_key": "magnet-claim"}),
        ),
    ] {
        let (status, body) = ask(front, &root, magnet.token(), op, args).await;
        assert_eq!(status, 403, "{op}: {body}");
        assert!(body.contains("Magnet"), "{op}: {body}");
    }

    // The same reads from an ordinary run are the front's own: answered with Python gone.
    let ordinary = grant("worker", "exe-ordinary");
    drop(upstream);
    for (op, args) in [
        ("kinds", json!({})),
        ("resolve", json!({"ref": id("agent")})),
    ] {
        let (status, body) = ask(front, &root, ordinary.token(), op, args).await;
        assert_eq!(status, 200, "{op}: {body}");
    }
    // And a Magnet's is never answered as an ordinary run's: refused, here or by Python.
    let (status, body) = ask(front, &root, magnet.token(), "kinds", json!({})).await;
    assert_ne!(status, 200, "{body}");

    serving.abort();
    drop(reader);
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(credential);
}
