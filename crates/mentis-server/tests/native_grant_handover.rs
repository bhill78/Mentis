//! A natively dispatched run's call to an operation Python still answers, through the front to a
//! real Python server: admitted under the grant the front holds for the run, and a caller that
//! says such a grant for itself is refused.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::Value;

const SECRET: &str = "native-resumption-test-secret";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> PathBuf {
    std::env::var_os("MENTIS_PARITY_PYTHON")
        .map(PathBuf::from)
        .expect("MENTIS_PARITY_PYTHON names the oracle")
}

fn seed_brain() -> (PathBuf, Value) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-grant-handover-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let made = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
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
        let mut process = Command::new(python())
            .current_dir(repo_root())
            .env("PYTHONPATH", repo_root())
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("PYTHONIOENCODING", "utf-8")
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_run_s_forwarded_call_is_admitted_by_its_own_grant_and_no_other() {
    let (root, seeded) = seed_brain();
    let child = seeded["child"].as_str().unwrap().to_owned();
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let upstream = Python::start(&root);
    let log = root.join("forwarded.jsonl");
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();

    // This integration-test binary contains one test, so its launch setting cannot race another.
    unsafe {
        std::env::set_var("MENTIS_DISPATCH", "rust");
        std::env::set_var("MENTIS_FORWARD_LOG", &log);
    }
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
            mars: vec![
                python().to_string_lossy().into_owned(),
                repo_root()
                    .join("tests/fakes/mars_native_forward_stand_in.py")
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
    let serving = tokio::spawn(running.serve());

    // Native startup recovery runs the delegated piece, which asks Python's `orient` twice.
    let deadline = Instant::now() + Duration::from_secs(60);
    let said: Value = loop {
        if let Some(line) = std::fs::read_to_string(&log)
            .ok()
            .and_then(|text| text.lines().next().map(str::to_owned))
            && let Ok(said) = serde_json::from_str(&line)
        {
            break said;
        }
        assert!(
            Instant::now() < deadline,
            "the run asked nothing: child runs ended {}",
            ended(reader.as_ref(), &child)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let own = &said["own"];
    assert_eq!(own["status"], 200, "{said}");
    // Python answers it as this run's authority reads, which is the delegated work's.
    let may: Vec<&str> = own["body"]["you_may"]
        .as_array()
        .expect("what the run may do")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        may.contains(&"orient") && may.contains(&"delegate"),
        "{may:?}"
    );
    assert!(
        !may.contains(&"request_adoption") && !may.contains(&"establish"),
        "{may:?}"
    );
    // A token nobody holds, saying a grant for itself: the front takes the header out.
    assert_eq!(said["forged"]["status"], 403, "{said}");
    assert!(
        said["forged"]["body"]
            .as_str()
            .is_some_and(|body| body.contains("live worker grant")),
        "{said}"
    );

    serving.abort();
    drop(reader);
    drop(upstream);
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(credential);
}
