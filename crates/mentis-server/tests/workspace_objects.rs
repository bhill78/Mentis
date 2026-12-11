//! `workspace_objects` through the Rust door's job (`mentis_server::workspace_objects::answer` on
//! the M2 writer, after `load`) against Python's door over `/api/worker`: one Brain of routed work,
//! delegations, selections and saved workspaces in every state, each call answered with the same
//! status and the same bytes, and nothing written. Then manifest files, well formed and not: each
//! read the same, or forwarded.
//!
//! The one difference, applied on Python's side and said there: the order of the keys inside a
//! curated reference, which Python takes from a `frozenset`.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::artifacts::Grant;
use mentis_server::leases::{self, Answer};
use mentis_server::workspace_objects::{self, Kept};
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut c = Command::new(exe);
    c.current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    c
}

fn side(args: &[&str]) -> String {
    let script = repo_root().join("crates/mentis-server/tests/support/workspace_objects_side.py");
    let done = python().arg(script).args(args).output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("workspace-objects-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn grant_of(v: &Value) -> Grant {
    let t = |k: &str| v[k].as_str().map(str::to_owned);
    Grant {
        scope: t("scope").unwrap(),
        participant: t("participant"),
        execution: t("instance"),
        runtime: t("runtime"),
        expectation: t("expectation"),
        conversation: t("conversation"),
        delivered: Some(Vec::new()),
        ..Grant::default()
    }
}

fn rust_answer(w: &Writer, root: &Path, call: &Value) -> Result<(u16, String), String> {
    let manifest = call["args"]["workspace"]
        .as_str()
        .and_then(|wid| workspace_objects::load(root, wid));
    let args = pyjson::loads(&call["args"].to_string()).unwrap();
    let grant = grant_of(&call["grant"]);
    let root = root.to_path_buf();
    let ran =
        w.run(move |tx| workspace_objects::answer(tx, &root, &grant, &args, manifest.as_ref()));
    match ran {
        Ok(Answer { status, body }) => Ok((status, body.dumps())),
        Err(e) => Err(leases::forwarded(&e)
            .expect("a forward, not a failure")
            .to_owned()),
    }
}

fn records(root: &Path) -> String {
    let out = python()
        .arg("-c")
        .arg(
            "import sqlite3, sys\nc = sqlite3.connect(sys.argv[1])\n\
             print([c.execute(f'SELECT count(*), max(seq) FROM {t}').fetchone() \
             for t in ('entry', 'operational')])",
        )
        .arg(root.join("corpus.db"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn the_rust_door_answers_workspace_objects_as_python_s_door_does() {
    let root = scratch("world").join("brain");
    let calls: Vec<Value> =
        serde_json::from_str(&side(&["world", root.to_str().unwrap()])).unwrap();
    let before = records(&root);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let mut said = std::collections::BTreeMap::new();
    let mut differ = Vec::new();
    for call in &calls {
        let label = call["label"].as_str().unwrap();
        let expected = (
            call["status"].as_u64().unwrap() as u16,
            call["body"].as_str().unwrap().to_owned(),
        );
        match rust_answer(&writer, &root, call) {
            Ok(got) if got == expected => {}
            got => differ.push(format!("{label}:\n  rust   {got:?}\n  python {expected:?}")),
        }
        let body: Value = serde_json::from_str(&expected.1).unwrap();
        let state = body["state"].as_str().unwrap_or("refused").to_owned();
        *said.entry(state).or_insert(0) += 1;
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
    // A read that only ever refused, or only ever answered, would pass above.
    eprintln!("{said:?}");
    for state in ["held", "deleted", "missing", "unreadable", "refused"] {
        assert!(said.contains_key(state), "no call answered {state}");
    }
    let wide: Value = serde_json::from_str(calls[0]["body"].as_str().unwrap()).unwrap();
    assert!(wide["withheld"].as_u64().unwrap() >= 8, "{wide}");
    assert!(wide["provenance_withheld"].as_u64().unwrap() >= 3, "{wide}");

    // What the door forwards, before anything is answered.
    let mut keyed = calls[0].clone();
    keyed["args"]["op_key"] = json!("k");
    assert!(rust_answer(&writer, &root, &keyed).is_err());
    // A hand-started session is answered here (D3a): naming no request in `under`, the request
    // its grant names is not the work it carries, so it is refused as Python refuses it.
    let mut session = calls[0].clone();
    session["grant"]["scope"] = json!("manual-session");
    let (status, body) = rust_answer(&writer, &root, &session).expect("answered here");
    assert_eq!(status, 403, "{body}");
    assert!(body.contains("carries no request"), "{body}");
    drop(writer);
    task.join();
    assert_eq!(records(&root), before, "a read writes nothing");
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), target).unwrap();
        }
    }
}

/// `object_reads_side.py grow-unrelated`: Turns in Conversations this work never touches.
fn grow_unrelated(root: &Path, count: usize) {
    let script = repo_root().join("crates/mentis-server/tests/support/object_reads_side.py");
    let done = python()
        .arg(script)
        .arg("grow-unrelated")
        .arg(root)
        .arg(count.to_string())
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
}

#[test]
fn workspace_objects_cost_is_independent_of_tenfold_unrelated_history() {
    let base = scratch("tenfold").join("brain");
    let calls: Vec<Value> =
        serde_json::from_str(&side(&["world", base.to_str().unwrap()])).unwrap();
    // The routed run over every kind of reference: the call that asks the record the most.
    let probe = &calls[0];
    let small_root = base.with_file_name("small");
    let large_root = base.with_file_name("large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    grow_unrelated(&large_root, 2_000);
    let run = |root: &Path| {
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        // The fastest of several: what the statements cost, not what the machine was doing.
        let mut best = None::<(std::time::Duration, (u16, String))>;
        for _ in 0..7 {
            let started = std::time::Instant::now();
            let got = rust_answer(&writer, root, probe).expect("answered natively");
            let took = started.elapsed();
            if best.as_ref().is_none_or(|(b, _)| took < *b) {
                best = Some((took, got));
            }
        }
        drop(writer);
        task.join();
        best.unwrap()
    };
    let (small, before) = run(&small_root);
    let (large, after) = run(&large_root);
    assert_eq!(before.0, 200, "{before:?}");
    assert_eq!(after, before, "unrelated history changes nothing it answers");
    eprintln!("workspace_objects over +2000 unrelated Turns: {small:?} -> {large:?}");
    assert!(
        large <= small.saturating_mul(3).max(std::time::Duration::from_millis(25)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn a_saved_workspace_is_read_as_python_reads_it() {
    let root = scratch("variants").join("brain");
    let variants: Vec<Value> =
        serde_json::from_str(&side(&["variants", root.to_str().unwrap()])).unwrap();
    let (mut held, mut unreadable, mut forwarded) = (0, 0, Vec::new());
    let mut differ = Vec::new();
    for v in &variants {
        let wid = v["id"].as_str().unwrap();
        let expected = v["says"].as_str().unwrap();
        let Some(got) = workspace_objects::load(&root, wid) else {
            forwarded.push(wid.to_owned());
            continue;
        };
        match got {
            Kept::Held { .. } => held += 1,
            Kept::Unreadable => unreadable += 1,
            _ => {}
        }
        let got = got.shown().dumps();
        if got != expected {
            differ.push(format!("{wid}:\n  rust   {got}\n  python {expected}"));
        }
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
    eprintln!(
        "{} files: {held} held, {unreadable} unreadable, forwarded {forwarded:?}",
        variants.len()
    );
    assert!(
        held >= 60 && unreadable >= 100,
        "{held} held, {unreadable} unreadable"
    );
    // Only what `pyjson` cannot parse forwards: not JSON, empty, a byte order mark, a lone
    // surrogate.
    assert_eq!(forwarded, ["wsp-raw0", "wsp-raw4", "wsp-raw5", "wsp-raw6"]);
}
