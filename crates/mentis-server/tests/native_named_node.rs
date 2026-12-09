//! A request that names its execution node gets that node or a recorded refusal, through the
//! production hand-off: the request's recorded `constraints.node` reaches native selection.
//!
//! The linked-node placements themselves (by id, by label, a runtime the node lacks, a held
//! runtime) are `mars::selection`'s unit tests; this proves the record-to-selection wiring.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const SECRET: &str = "native-named-node-test-secret";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> PathBuf {
    std::env::var_os("MENTIS_PARITY_PYTHON")
        .map(PathBuf::from)
        .expect("MENTIS_PARITY_PYTHON names the oracle")
}

fn seed(mode: &str) -> (PathBuf, Value) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-{mode}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let made = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/native_managed_side.py"))
        .arg(&root)
        .arg(mode)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    (root, serde_json::from_slice(&made.stdout).unwrap())
}

/// The acts recorded under the request or under its run: `(act, because, detail)`.
fn acts(reader: &dyn RecordReader, request: &str) -> Vec<(String, String, Value)> {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut out = Vec::new();
    scope
        .query(
            "SELECT o.act, o.because, o.detail FROM operational o \
             WHERE o.caused_by = ?1 OR o.caused_by IN \
               (SELECT id FROM operational WHERE act = 'execution-started' AND caused_by = ?1) \
             ORDER BY o.seq",
            &[Param::Text(request)],
            &mut |row| {
                out.push((
                    row.value(0)?.text().unwrap_or_default().to_owned(),
                    row.value(1)?.text().unwrap_or_default().to_owned(),
                    row.value(2)?
                        .text()
                        .and_then(|detail| serde_json::from_str(detail).ok())
                        .unwrap_or(Value::Null),
                ));
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    out
}

async fn dispatched(mode: &str) -> Vec<(String, String, Value)> {
    let (root, seeded) = seed(mode);
    let request = seeded["request"].as_str().unwrap().to_owned();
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
            secret: SECRET.into(),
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
    let body = json!({"expectation": request}).to_string();
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "POST /private/dispatch HTTP/1.1\r\nHost: 127.0.0.1\r\n\
                 X-Mentis-Boot-Secret: {SECRET}\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    assert!(
        String::from_utf8_lossy(&response).starts_with("HTTP/1.1 202"),
        "{}",
        String::from_utf8_lossy(&response)
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let recorded = loop {
        let recorded = acts(reader.as_ref(), &request);
        if recorded
            .iter()
            .any(|(act, _, _)| act == "result-returned" || act == "delivery-failed")
        {
            break recorded;
        }
        assert!(
            Instant::now() < deadline,
            "{mode}: the request recorded neither an end nor a refusal: {recorded:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    serving.abort();
    drop(reader);
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(credential);
    recorded
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_naming_its_node_runs_there_or_is_refused_in_the_record() {
    // This integration-test binary contains one test, so its launch setting cannot race another.
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };

    // Named node and runtime that exist: exactly that placement, and the start says what was asked.
    let ran = dispatched("named-node-local").await;
    let start = ran
        .iter()
        .find(|(act, _, _)| act == "execution-started")
        .expect("the named placement started");
    assert_eq!(start.2["requested_node"], "local");
    assert_eq!(start.2["requested_runtime"], "native-stand-in");
    assert_eq!(start.2["selected_runtime"], "native-stand-in");
    assert_eq!(start.2["selection"]["placement"]["node"], "local");
    assert!(ran.iter().any(|(act, _, _)| act == "result-returned"));
    // ITS SENT RECEIPT names the node it was handed to, and its spans tile what was sent; the
    // end keeps the same digest (delivery observability, A-1).
    let receipts: Vec<_> = ran.iter().filter(|(act, _, _)| act == "prompt-sent").collect();
    assert_eq!(receipts.len(), 1, "{ran:?}");
    let receipt = &receipts[0].2;
    assert_eq!(receipt["node"], "local");
    assert_eq!(receipt["payload"], "full");
    assert_eq!(receipt["manifest_ok"], true, "{receipt}");
    let end = ran.iter().find(|(act, _, _)| act == "result-returned").unwrap();
    assert_eq!(end.2["sent_digest"]["sha256"], receipt["sha256"]);
    assert_eq!(end.2["sent_digest"]["receipt"], "written");
    assert!(start.2["delivery_plan"].is_object(), "{}", start.2);

    // A node that is not linked: no run is started anywhere; the refusal is recorded with why.
    let refused = dispatched("named-node-unlinked").await;
    assert!(
        refused.iter().all(|(act, _, _)| act != "execution-started"),
        "a named node that is not linked must not be substituted: {refused:?}"
    );
    let failure = refused
        .iter()
        .find(|(act, _, _)| act == "delivery-failed")
        .unwrap();
    assert_eq!(
        failure.1,
        "execution node laptop is not linked to this server now (linked: local)"
    );
    assert_eq!(failure.2["before_execution_started"], true);
    // The words are the act's own evidence too (B3b), not only its `because` and the log.
    assert_eq!(failure.2["reason"], failure.1.as_str(), "{failure:?}");
    assert_eq!(failure.2["stage"], "selection-or-summon");
    assert_eq!(failure.2["requested"]["node"], "laptop");
    assert_eq!(failure.2["requested"]["runtime"], "native-stand-in");

    // THE WORK STAYS WHERE IT RAN (distaccept E-15): a continuation naming no node and no
    // repository is not started elsewhere when the node its earlier run ran on is gone...
    // A review's repository metadata (`{review_of: ...}`, on the earlier request or on the
    // continuation itself) names no place, so it does not hide the Work's node either (rev3).
    for mode in [
        "continues-ran-elsewhere",
        "continues-reviewed-elsewhere",
        "continues-as-review-elsewhere",
    ] {
        let kept = dispatched(mode).await;
        assert!(
            kept.iter().all(|(act, _, _)| act != "execution-started"),
            "{mode}: a continuation must not be started away from its Work: {kept:?}"
        );
        let failure = kept
            .iter()
            .find(|(act, _, _)| act == "delivery-failed")
            .unwrap_or_else(|| panic!("{mode}: the refusal is recorded: {kept:?}"));
        assert!(
            failure.1.starts_with(
                "the Work this continues last ran in \"/srv/work/checkout\" on execution node \
                 node-gone (run "
            ) && failure.1.ends_with(
                "): its continuation runs there; execution node node-gone is not linked to \
                 this server now, so it is not started elsewhere (name a node or a repository \
                 to place it there)"
            ),
            "{mode}: {failure:?}"
        );
        assert_eq!(failure.2["before_execution_started"], true, "{mode}");
        assert_eq!(failure.2["reason"], failure.1.as_str(), "{mode}: {failure:?}");
    }
    // ...and runs in its earlier workspace when that is on this machine.
    let here = dispatched("continues-ran-here").await;
    let start = here
        .iter()
        .find(|(act, _, _)| act == "execution-started")
        .unwrap_or_else(|| panic!("the continuation started: {here:?}"));
    assert!(
        start.2["workspace"]
            .as_str()
            .is_some_and(|workspace| workspace.ends_with("earlier-checkout")),
        "{start:?}"
    );

    // B3d: a named runtime its node's MARS reports NOT SIGNED IN (the agent's own report) is
    // refused before anything starts, and the act says why; it never starts to fail on
    // `auth_required` after the run began.
    unsafe { std::env::set_var("MENTIS_STAND_IN_SIGNED_OUT", "1") };
    let signed_out = dispatched("named-node-signed-out").await;
    unsafe { std::env::remove_var("MENTIS_STAND_IN_SIGNED_OUT") };
    assert!(
        signed_out.iter().all(|(act, _, _)| act != "execution-started"),
        "a runtime that is not signed in must not be started: {signed_out:?}"
    );
    let failure = signed_out
        .iter()
        .find(|(act, _, _)| act == "delivery-failed")
        .unwrap_or_else(|| panic!("the refusal is recorded: {signed_out:?}"));
    assert_eq!(failure.2["before_execution_started"], true);
    assert!(
        failure.1.contains("native-stand-in on node local: the runtime is not signed in"),
        "{failure:?}"
    );
    assert_eq!(failure.2["reason"], failure.1.as_str(), "{failure:?}");

    // A runtime that cannot be started on the named node: the failure keeps the node that was
    // asked for and what MARS said went wrong.
    unsafe { std::env::set_var("MENTIS_STAND_IN_REFUSE_SESSION", "1") };
    let broken = dispatched("named-node-refused").await;
    unsafe { std::env::remove_var("MENTIS_STAND_IN_REFUSE_SESSION") };
    let failure = broken
        .iter()
        .find(|(act, _, _)| act == "delivery-failed")
        .unwrap_or_else(|| panic!("a failed summon is recorded: {broken:?}"));
    assert_eq!(failure.2["before_execution_started"], true);
    assert_eq!(failure.2["requested"]["node"], "local", "{failure:?}");
    assert_eq!(failure.2["requested"]["runtime"], "native-stand-in");
    assert!(
        failure.2["traceback"]
            .as_str()
            .is_some_and(|said| said.contains("spawn EFTYPE")),
        "{failure:?}"
    );
}
