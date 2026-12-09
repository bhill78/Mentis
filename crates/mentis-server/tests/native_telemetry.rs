//! Execution telemetry parity, end to end: one scripted MARS transcript dispatched through the
//! retained Python dispatcher (the oracle) and through the native dispatcher, and the run's start
//! and end acts each recorded compared field by field.
//!
//! Neither side is a copy of the other here. Python runs `mentis.web.dispatch.dispatch` with the
//! real `MarsExecution`; Rust runs the launch-selected native dispatch behind the front. Both talk
//! ACP to the same stand-in (`tests/fakes/mars_telemetry_stand_in.py`). What cannot be equal is
//! named before comparing (record ids by role, wall-clock instants, the stand-in's process id), and
//! the differences that are by design (`ACCEPTED`) and the parity defects not yet fixed (`OPEN`) are
//! listed, each with its reason, in `tests/support/native_telemetry_e2e_side.py`. Anything else
//! fails, so this pins every other field of the run's start and end acts.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const SECRET: &str = "native-telemetry-test-secret";
const CASES: &[&str] = &[
    "returned",
    "rate_limited",
    "backend_exited",
    "auth_required",
    "option_rejected",
    "permission_denied",
    "turn_timeout",
    "returned@need",
    "rate_limited@need",
    // Stopped, and cut off.
    "cancelled",
    "interrupted",
    // Work recorded with tier inputs, selected by tier.
    "returned@tiers",
    // What a run is told of a capability nothing establishes, and of its last reply's rendering.
    "returned@unconfirmed",
    "returned@owed",
    // A continuation, end to end: the run a post resumed, continuing its runtime session.
    "returned@resumed",
    "cancelled@resumed",
    // CR2-1: the continuation a resumed session is sent, judged against a known context window:
    // one it does not fit (marked, never cut) and one it fits (sent untouched).
    "returned@resumed-tight",
    "returned@resumed-roomy",
    // Task text with CRLF line ends, an emoji and the section separator inside it.
    "returned@crlf",
    // Task text holding the generated capability line's words: never read alike (CR2-4).
    "returned@phrase",
    // Refused before anything starts.
    "returned@quota",
    "returned@capability",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> PathBuf {
    std::env::var_os("MENTIS_PARITY_PYTHON")
        .map(PathBuf::from)
        .expect("MENTIS_PARITY_PYTHON names the oracle")
}

fn oracle(script: &str, args: &[&str], stdin: &str) -> Value {
    let mut child = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env_remove("MENTIS_DISPATCH")
        .arg(
            repo_root()
                .join("crates/mentis-server/tests/support")
                .join(script),
        )
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "{script} {args:?}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    let out = String::from_utf8_lossy(&done.stdout);
    let last = out
        .lines()
        .rev()
        .find(|line| line.starts_with('{'))
        .unwrap_or("null");
    serde_json::from_str(last).unwrap()
}

/// A case is the stand-in's script, and after `@` what the request is seeded with.
fn script(case: &str) -> &str {
    case.split('@').next().unwrap()
}

fn seed_mode(case: &str) -> &'static str {
    match case.split_once('@') {
        Some((_, "need")) => "non-ascii-need",
        Some((_, "quota")) => "non-ascii-quota",
        Some((_, "capability")) => "non-ascii-capability",
        Some((_, "tiers")) => "non-ascii-tiers",
        Some((_, "unconfirmed")) => "non-ascii-unconfirmed",
        Some((_, "owed")) => "non-ascii-owed",
        Some((_, "resumed")) => "plain-resumed",
        Some((_, "resumed-tight")) => "plain-resumed-tight",
        Some((_, "resumed-roomy")) => "plain-resumed-roomy",
        Some((_, "crlf")) => "non-ascii-crlf",
        Some((_, "phrase")) => "non-ascii-phrase",
        Some((_, other)) => panic!("no seed for {other}"),
        None => "non-ascii",
    }
}

/// The context window the stand-in's catalogue says for the model a case's request names: one the
/// continuation sent does not fit, and one it does. None: no window known.
fn window_of(case: &str) -> Option<&'static str> {
    match case.split_once('@') {
        Some((_, "resumed-tight")) => Some("1000"),
        Some((_, "resumed-roomy")) => Some("10000000"),
        _ => None,
    }
}

/// CR2-1: the start's `context_fit` describes the payload the stand-in RECEIVED -- the
/// continuation, its tooling told -- measured on exactly those bytes before any marking; and the
/// bytes are marked exactly when it does not fit. Cases with no window record none.
fn fit_matches(case: &str, root: &Path, received: &Path) -> Option<String> {
    let reader = front::brain::open::<front::brain::Opener>(root).unwrap();
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut starts: Vec<Value> = Vec::new();
    scope
        .query(
            "SELECT detail FROM operational WHERE act = 'execution-started' ORDER BY seq",
            &[],
            &mut |row| {
                if let mentis_record::Value::Text(bytes) = row.value(0)? {
                    starts.push(serde_json::from_slice(bytes).unwrap_or(Value::Null));
                }
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    drop(scope);
    drop(reader);
    let fit = starts.last().map(|start| start["context_fit"].clone());
    let Some(window) = window_of(case) else {
        return match fit {
            Some(Value::Null) | None => None,
            Some(other) => Some(format!("case {case}: a context_fit with no window: {other}")),
        };
    };
    let sent = std::fs::read_to_string(received).unwrap_or_default();
    let head = "# Read this first: this prompt may not fit";
    let split = "\n\n---\n\n";
    let marked = sent.starts_with(head);
    // The judged bytes: what was sent, less the marking around it.
    let judged = if marked {
        let inner = sent.split_once(split).map_or("", |(_, rest)| rest);
        inner.rsplit_once(split).map_or("", |(body, _)| body).to_owned()
    } else {
        sent.clone()
    };
    let tight = case.ends_with("-tight");
    let expected = json!({
        "context_window": window.parse::<u64>().unwrap(),
        "window_source": "model",
        "model": "stand-in-windowed",
        "prompt_chars": judged.chars().count(),
        "estimated_tokens": judged.len().div_ceil(3),
        "fits": !tight,
        "payload": "continuation",
    });
    let ok = fit.as_ref() == Some(&expected)
        && marked == tight
        && judged.contains("# What governs this work now");
    (!ok).then(|| {
        format!(
            "case {case}: context_fit {fit:?} does not describe the sent continuation \
             (marked {marked}, expected {expected})"
        )
    })
}

fn seed(name: &str) -> (PathBuf, Value) {
    // The resolved directory: Python resolves the workspace it is given, and a build folder may be
    // a link (devbox's is).
    let tmp = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let root = tmp.join(format!("native-telemetry-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut seeded = oracle(
        "native_managed_side.py",
        &[root.to_str().unwrap(), seed_mode(name)],
        "",
    );
    if name.contains("@resumed") {
        // The first run and the post that resumes it, recorded once for both sides.
        seeded = oracle(
            "native_telemetry_e2e_side.py",
            &["prior", root.to_str().unwrap()],
            &seeded.to_string(),
        );
    }
    (root, seeded)
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Whether the run (of the resumption `after`, when there is one) has recorded its end.
fn ended(reader: &dyn RecordReader, request: &str, after: &str) -> bool {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut found = false;
    scope
        .query(
            "SELECT 1 FROM operational s JOIN operational r ON r.caused_by = s.id \
             WHERE s.act = 'execution-started' AND s.caused_by = ?1 \
               AND r.act IN ('result-returned', 'delivery-failed') \
               AND s.seq > COALESCE((SELECT seq FROM operational WHERE id = ?2), 0) \
             UNION ALL SELECT 1 FROM operational WHERE caused_by = ?1 \
               AND act = 'delivery-failed' LIMIT 1",
            &[Param::Text(request), Param::Text(after)],
            &mut |_| {
                found = true;
                Ok(Flow::Stop)
            },
        )
        .unwrap();
    found
}

/// One seeded Brain run twice AT THE SAME PATH (a managed request names its Brain's place): a byte
/// copy is set aside first, the native run's Brain is moved away when it has ended, and the copy is
/// put back for the oracle. Both sides start from the same record and the same directory.
async fn native_run(case: &str) -> (PathBuf, PathBuf, Value) {
    let (root, seeded) = seed(case);
    let aside = root.with_file_name(format!(
        "native-telemetry-{case}-{}-seed",
        std::process::id()
    ));
    let native_root = root.with_file_name(format!(
        "native-telemetry-{case}-{}-native",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&aside);
    let _ = std::fs::remove_dir_all(&native_root);
    copy_tree(&root, &aside);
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
                    .join("tests/fakes/mars_telemetry_stand_in.py")
                    .to_string_lossy()
                    .into_owned(),
                "--case".into(),
                script(case).into(),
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

    let resumed_from = seeded["resumed_from"].as_str().unwrap_or("").to_owned();
    let body = match resumed_from.as_str() {
        "" => json!({"expectation": request}),
        act => json!({"expectation": request, "resumed_from": act}),
    }
    .to_string();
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
    while !ended(reader.as_ref(), &request, &resumed_from) {
        assert!(
            Instant::now() < deadline,
            "case {case}: the native run recorded no end act"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // What follows the end in the same completion (claim, reconciliation) is given a moment.
    tokio::time::sleep(Duration::from_millis(500)).await;
    serving.abort();
    drop(reader);
    let _ = std::fs::remove_file(credential);
    std::fs::rename(&root, &native_root).unwrap();
    std::fs::rename(&aside, &root).unwrap();
    (native_root, root, seeded)
}

/// The native run's `prompt-sent` acts against the prompt the stand-in received: one receipt
/// whose `sha256` and `bytes` are those of the received bytes, `manifest_ok`, and the payload a
/// resumed session is sent; none where no prompt was received.
fn receipt_matches(case: &str, root: &Path, received: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    let reader = front::brain::open::<front::brain::Opener>(root).unwrap();
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut receipts: Vec<Value> = Vec::new();
    scope
        .query(
            "SELECT detail FROM operational WHERE act = 'prompt-sent' ORDER BY seq",
            &[],
            &mut |row| {
                if let mentis_record::Value::Text(bytes) = row.value(0)? {
                    receipts.push(serde_json::from_slice(bytes).unwrap_or(Value::Null));
                }
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    drop(scope);
    drop(reader);
    let Ok(bytes) = std::fs::read(received) else {
        return (!receipts.is_empty())
            .then(|| format!("case {case}: a prompt-sent with no prompt received: {receipts:?}"));
    };
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let payload = if case.contains("@resumed") {
        "continuation"
    } else {
        "full"
    };
    match receipts.as_slice() {
        [one]
            if one["sha256"] == json!(digest)
                && one["bytes"] == json!(bytes.len())
                && one["manifest_ok"] == json!(true)
                && one["payload"] == json!(payload) =>
        {
            None
        }
        other => Some(format!(
            "case {case}: prompt-sent {other:?} is not the received prompt ({} bytes, {digest}, {payload})",
            bytes.len()
        )),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_run_end_acts_match_the_python_dispatcher_over_the_same_mars_transcript() {
    // This integration-test binary contains one test, so its launch setting cannot race another.
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    let mut failures = Vec::new();
    let mut hit = std::collections::BTreeSet::new();
    let prompts = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
        .join(format!("native-telemetry-prompts-{}", std::process::id()));
    std::fs::create_dir_all(&prompts).unwrap();
    for case in CASES {
        // WHAT EACH RUN IS TOLD: the stand-in writes the prompt it receives to the file named.
        let (native_prompt, python_prompt) = (
            prompts.join(format!("{case}-native.txt")),
            prompts.join(format!("{case}-python.txt")),
        );
        unsafe { std::env::set_var("MENTIS_STAND_IN_PROMPT", &native_prompt) };
        match window_of(case) {
            Some(window) => unsafe { std::env::set_var("MENTIS_STAND_IN_CONTEXT_WINDOW", window) },
            None => unsafe { std::env::remove_var("MENTIS_STAND_IN_CONTEXT_WINDOW") },
        }
        let (native_root, python_root, native_seed) = native_run(case).await;
        if let Some(failure) = fit_matches(case, &native_root, &native_prompt) {
            failures.push(failure);
        }
        // THE SENT RECEIPT IS THE DIGEST OF WHAT THE RUNTIME RECEIVED (byte-invariance proof (c)):
        // the stand-in's received prompt, hashed here, against the run's `prompt-sent`.
        if let Some(failure) = receipt_matches(case, &native_root, &native_prompt) {
            failures.push(failure);
        }
        unsafe { std::env::set_var("MENTIS_STAND_IN_PROMPT", &python_prompt) };
        unsafe {
            std::env::set_var(
                "MENTIS_TELEMETRY_PROMPTS",
                std::env::join_paths([&native_prompt, &python_prompt]).unwrap(),
            )
        };
        let python_seed = native_seed.clone();
        // THE SAME UI BUILD FOR BOTH: the front served the Brain's own `dist`, which has no render
        // check, and each side says where it looked.
        unsafe { std::env::set_var("MENTIS_FLUID_DIST", python_root.join("dist")) };
        oracle(
            "native_telemetry_e2e_side.py",
            &["dispatch", python_root.to_str().unwrap(), script(case)],
            &python_seed.to_string(),
        );
        let compared = oracle(
            "native_telemetry_e2e_side.py",
            &[
                "compare",
                native_root.to_str().unwrap(),
                python_root.to_str().unwrap(),
            ],
            &json!({"native": native_seed, "python": python_seed}).to_string(),
        );
        eprintln!(
            "case {case}: accepted {} | still open {}",
            compared["accepted"], compared["open"]
        );
        let differences = compared["differences"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if !differences.is_empty() {
            failures.push(format!(
                "case {case}: {} difference(s)\n{}",
                differences.len(),
                differences
                    .iter()
                    .map(|d| format!("  {d}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
        }
        for listed in ["accepted", "open"] {
            for path in compared[listed].as_array().cloned().unwrap_or_default() {
                hit.insert(path.as_str().unwrap_or_default().to_owned());
            }
        }
        let _ = std::fs::remove_dir_all(native_root);
        let _ = std::fs::remove_dir_all(python_root);
    }
    let _ = std::fs::remove_dir_all(&prompts);
    // A listed difference no case shows any more is stale: the lists say exactly what differs.
    let tables = oracle("native_telemetry_e2e_side.py", &["tables"], "");
    for listed in ["accepted", "open"] {
        for path in tables[listed].as_array().cloned().unwrap_or_default() {
            let path = path.as_str().unwrap_or_default();
            if !hit.contains(path) {
                failures.push(format!(
                    "{listed} entry {path:?} no longer differs in any case: remove it"
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "native telemetry differs from the Python dispatcher:\n{}",
        failures.join("\n")
    );
}
