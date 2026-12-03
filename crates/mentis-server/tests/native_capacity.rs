//! `GET /api/capacity` without Python: the native view of what MARS answers, compared with the
//! real Python route over the same answers, and the route at the front's door over a MARS
//! stand-in with Python absent.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py};
use mentis_server::front::{self, Config};
use mentis_server::mars::NodeOffer;
use mentis_server::zone::HostZone;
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

fn epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn oracle(asked: &Value) -> Vec<Py> {
    let mut child = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/capacity_side.py"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(asked.to_string().as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "capacity oracle: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    let out = String::from_utf8_lossy(&done.stdout);
    let last = out
        .lines()
        .rev()
        .find(|line| line.starts_with('{'))
        .unwrap();
    pyjson::loads(last)
        .unwrap()
        .get("answers")
        .and_then(Py::as_list)
        .unwrap()
        .to_vec()
}

/// What cannot be equal, or is not Python's order: an instant either side took itself, and the key
/// order of the two objects MARS words (`model_groups`, `local`), which the front's MARS link
/// holds sorted.
fn comparable(value: &Py, key: &str, sort: bool, now: f64) -> Py {
    match value {
        Py::Dict(items) => {
            let sort = sort || key == "model_groups" || key == "local";
            let mut items: Vec<(String, Py)> = items
                .iter()
                .map(|(name, held)| (name.clone(), comparable(held, name, sort, now)))
                .collect();
            if sort {
                items.sort_by(|a, b| a.0.cmp(&b.0));
            }
            Py::Dict(items)
        }
        Py::List(items) => Py::List(
            items
                .iter()
                .map(|held| comparable(held, "", sort, now))
                .collect(),
        ),
        Py::Float(at) if key == "observed_at" && (*at - now).abs() < 600.0 => Py::str("<now>"),
        other => other.clone(),
    }
}

fn scenarios(now: f64) -> Vec<Value> {
    let soon = (now as i64) + 3 * 3600;
    let past = (now as i64) - 3 * 3600;
    let backend = |id: &str, available: bool| {
        json!({"id": id, "kind": "acp", "installed": true, "available": available,
               "models": [], "efforts": [], "supports": {}})
    };
    vec![
        // A subscription runtime with an account window, a model-scoped one and a five-hour one;
        // fractions as integers and floats, instants as MARS words them.
        json!({"backends": [backend("claude", true), backend("codex", true),
                            backend("signed-out", false)],
               "capacity": {
                   "claude": {"plan": "max", "observedAt": now - 5.0, "windows": [
                       {"label": "five_hour", "usedFraction": 0.25, "windowSeconds": 18000,
                        "resetsAt": soon},
                       {"label": "seven_day", "usedFraction": 1, "windowSeconds": 604800,
                        "resetsAt": soon + 86400},
                       {"label": "seven_day_fable", "usedFraction": 0,
                        "resetsAt": soon as f64 + 0.5, "modelGroup": "fable"},
                       {"label": "no_reset", "usedFraction": "half"},
                       {"label": "", "usedFraction": 0.5},
                       {"usedFraction": 0.5},
                       "not a window"],
                       "modelGroups": {"claude-fable": "fable", "another": null}},
                   // Every window past its reset: established, and the reason says when.
                   "codex": {"plan": "pro", "observedAt": now - 90000.0, "windows": [
                       {"label": "primary", "usedFraction": 0.9, "resetsAt": past - 7200},
                       {"label": "secondary", "usedFraction": true, "resetsAt": past}]},
                   "signed-out": {"plan": "free", "windows": []}}}),
        // Grouped windows, a runtime reporting notes only, a pending one, one with no report, a
        // report that is not an object, and a local model server's resources.
        json!({"backends": [backend("antigravity", true), backend("kimi", true),
                            backend("slow", true), backend("silent", true),
                            backend("odd", true), backend("local", true),
                            backend("planned", true)],
               "capacity": {
                   "antigravity": {"observedAt": now - 1.0, "windows": [
                       {"label": "5h", "usedFraction": 0.5, "resetsAt": soon, "group": "gemini"},
                       {"label": "5h", "usedFraction": 1.0, "resetsAt": soon, "group": "other"}],
                       "modelGroups": {"b-model": "other", "a-model": "gemini"}},
                   "kimi": {"notes": ["no usage endpoint answers", "second"], "plan": ""},
                   "slow": {"pending": true, "plan": "max", "windows": [
                       {"label": "x", "usedFraction": 0.1}]},
                   "odd": "nothing",
                   "local": {"local": {"servers": [{"name": "ollama", "reachable": false}],
                                       "unavailable": {"throughput": "not measured"}}},
                   "planned": {"plan": "team"}}}),
        // MARS answering no capacity at all.
        json!({"backends": [backend("claude", true)], "capacity": {}}),
        // And no runtime at all.
        json!({"backends": [], "capacity": {}}),
    ]
}

#[test]
fn the_native_view_is_what_python_answers_for_the_same_mars_report() {
    let now = epoch();
    let asked = scenarios(now);
    let python = oracle(&Value::Array(asked.clone()));
    assert_eq!(python.len(), asked.len());
    for (number, (one, expected)) in asked.iter().zip(&python).enumerate() {
        let offer = NodeOffer {
            node: "local".into(),
            generation: 1,
            facts: None,
            backends: one["backends"].as_array().unwrap().clone(),
            capacity: one["capacity"].clone(),
            backends_error: None,
            capacity_error: None,
        };
        let native = mentis_server::mars::capacity_view::view(&offer, epoch(), &HostZone);
        assert_eq!(
            comparable(&native, "", false, now).dumps(),
            comparable(expected, "", false, now).dumps(),
            "scenario {number}"
        );
    }
}

async fn ask(address: std::net::SocketAddr, headers: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "GET /api/capacity HTTP/1.1\r\nHost: 127.0.0.1\r\n{headers}Connection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let response = String::from_utf8(response).unwrap();
    let status = response.split(' ').nth(1).unwrap().parse().unwrap();
    let body = response.split_once("\r\n\r\n").unwrap().1.to_owned();
    (status, body)
}

/// What Python's route answers before any reading: a MARS that offers nothing.
const NOT_YET_READ: &str = r#"{"capacity": {}}"#;

/// Ask until the background probe's reading is given (bounded).
async fn read_once_probed(address: std::net::SocketAddr) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let (status, body) = ask(address, "X-Mentis-Client: 1\r\n").await;
        assert_eq!(status, 200, "{body}");
        if body != NOT_YET_READ {
            return body;
        }
        assert!(std::time::Instant::now() < deadline, "the probe never landed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// m3walks finding A (`probe-hung-32d6e03e.json`): a MARS that started and never answers held
/// this read 30 s on the first probe and again each minute. It is answered at once, every time,
/// with the answer before any reading, while one probe waits on MARS in the background.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hung_mars_never_holds_the_capacity_read() {
    let root = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
        .join(format!("hung-capacity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let made = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .args([
            "-c",
            "import sys; from mentis.api import create_corpus; create_corpus(sys.argv[1]).close()",
        ])
        .arg(&root)
        .status()
        .unwrap();
    assert!(made.success());
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: root.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: None,
            secret: "hung-capacity-test".into(),
            drain_limit: Duration::from_secs(2),
            // `mars stdio` that starts and never says anything (the m3walks probe used `sleep`).
            mars: vec![
                python().to_string_lossy().into_owned(),
                "-c".into(),
                "import time; time.sleep(90)".into(),
            ],
            lanes: None,
            public_origin: None,
        },
        reader,
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());
    for _ in 0..3 {
        let asked = std::time::Instant::now();
        let (status, body) = ask(address, "X-Mentis-Client: 1\r\n").await;
        let took = asked.elapsed();
        assert_eq!(status, 200, "{body}");
        assert!(
            took < Duration::from_secs(3),
            "/api/capacity waited {took:?} on a hung MARS"
        );
        assert_eq!(body, NOT_YET_READ);
    }
    serving.abort();
    let _ = std::fs::remove_file(credential);
}

/// The front answers it from its own MARS with nothing behind it, shares one reading, and keeps
/// the door Python's route had.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_front_answers_capacity_from_its_own_mars_with_python_absent() {
    let root = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
        .join(format!("native-capacity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let made = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .args([
            "-c",
            "import sys; from mentis.api import create_corpus; create_corpus(sys.argv[1]).close()",
        ])
        .arg(&root)
        .status()
        .unwrap();
    assert!(made.success());
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: root.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: None,
            secret: "native-capacity-test".into(),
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
        reader,
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());

    // The first read is answered before any reading (it never waits for MARS); the one probe it
    // started is what a later read gives.
    let (status, first) = ask(address, "X-Mentis-Client: 1\r\n").await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first, NOT_YET_READ);
    let body = read_once_probed(address).await;
    let answered: Value = serde_json::from_str(&body).unwrap();
    let row = &answered["capacity"]["native-stand-in"];
    assert_eq!(row["established"], json!(false), "{body}");
    assert_eq!(row["why_not"], json!("this runtime reports no capacity"));
    assert_eq!(row["windows"], json!([]));
    // One reading is shared for a minute: the same bytes, its instant with them.
    let (_, again) = ask(address, "X-Mentis-Client: 1\r\n").await;
    assert_eq!(again, body);
    let (status, refused) = ask(address, "").await;
    assert_eq!(status, 403, "{refused}");
    let (status, refused) = ask(
        address,
        "X-Mentis-Client: 1\r\nX-Mentis-Worker: a-worker-grant\r\n",
    )
    .await;
    assert_eq!(status, 403, "{refused}");
    serving.abort();
    let _ = std::fs::remove_file(credential);
}
