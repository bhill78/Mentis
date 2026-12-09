//! `POST /fluid/api/work/<id>/workflow` (`mentis_server::change_workflow::run_owner_change_workflow`
//! and the front door) against Python's `mentis.fluid.commands.change_workflow`:
//!
//! 1. Byte-for-byte parity on one seeded script across two copies of a Brain — statuses, JSON
//!    bodies, and every row of every table (chain hashes included), covering malformed inputs,
//!    non-trunk / met refusals, Unicode 2000-char limit, evidence validation, standing / deleted /
//!    superseded / ambiguous Workflows, owner bypassing carrier-only scope and beyond-request checks,
//!    preserving non-Workflow `governed` entries, clearing `pending_carrier_change`, opkey replay &
//!    collision, Trash 409, and permanent erasure 409.
//! 2. Brain with no owner participant -> exact 422 parity.
//! 3. Python-free end-to-end flow on a fresh `Brain::create` with `route-table.no-python.json`:
//!    security/door checks (401, 403 client header, 403 cross-origin CSRF, 403 worker grant with
//!    FluidPost wording, 415, 409 BrainChanged, 400 non-object body, Cookie + Bearer auth) plus
//!    Quiet's real `WorkflowSection.tsx` flow (`GET /api/work/<id>` -> `POST /fluid/api/work/<id>/workflow`
//!    -> `GET /api/work/<id>` confirming updated `current`, `origin: "changed"`, and `history`).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{ActRecord, EntryRecord, WriteError, Writer, WriterConfig};
use mentis_server::change_workflow::{self, OwnerDecision};
use mentis_server::front::{self, Config};
use mentis_server::mars::workflow as mars_workflow;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const T0: f64 = 1_900_000_800.5;
const BEARER_TOKEN: &str = "npanno-wf-bearer-token";
const COOKIE_TOKEN: &str = "npanno-wf-cookie-token";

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

fn ran(mut command: Command) -> String {
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn side(args: &[&str]) -> String {
    let mut c = python();
    c.arg(repo_root().join("crates/mentis-server/tests/support/work_workflow_side.py"))
        .args(args);
    ran(c)
}

fn seeded(name: &str, mode: &str) -> (PathBuf, Value) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("work-workflow-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("base");
    let mut made = python();
    made.arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root);
    ran(made);
    let ids = serde_json::from_str(&side(&[mode, root.to_str().unwrap()])).unwrap();
    (root, ids)
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let t = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), t).unwrap();
        }
    }
}

fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let mut c = python();
    c.arg("-c")
        .arg(
            "import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\nout = {}\n\
             def enc(x): return {'$bytes': x.hex()} if isinstance(x, bytes) else str(x)\n\
             for (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n\
             \x20   out[t] = sorted(json.dumps(list(r), default=enc) for r in c.execute(f'SELECT * FROM \"{t}\"'))\n\
             print(json.dumps(out))",
        )
        .arg(root.join(mentis_record::CORPUS_DB));
    serde_json::from_str(&ran(c)).unwrap()
}

fn same_rows(a: &Path, b: &Path) {
    let (pr, rr) = (rows(a), rows(b));
    assert_eq!(pr.keys().collect::<Vec<_>>(), rr.keys().collect::<Vec<_>>());
    for (t, p) in &pr {
        let r = &rr[t];
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {t} row, column for column");
        }
        assert_eq!(p.len(), r.len(), "the same number of {t} rows");
    }
}

fn steps(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let builder = s("builder");
    let (wf_research, wf_build) = (s("wf_research"), s("wf_build"));
    let (wf_sup_v1, wf_unestablished, wf_deleted) =
        (s("wf_sup_v1"), s("wf_unestablished"), s("wf_deleted"));
    let (disc_rule, p_ask, p_ev) = (s("disc_rule"), s("p_ask"), s("p_ev"));
    let (exp_active, exp_carrier) = (s("exp_active"), s("exp_carrier"));
    let (exp_decision, exp_del_leaf, exp_del_trunk) =
        (s("exp_decision"), s("exp_del_leaf"), s("exp_del_trunk"));
    let (exp_met, exp_trash, exp_erased) = (s("exp_met"), s("exp_trash"), s("exp_erased"));

    // 2000 Unicode chars (multibyte) = allowed; 2001 Unicode chars = refused.
    let exact_2000: String = "é".repeat(2000);
    let too_long_2001: String = "é".repeat(2001);
    let too_many_ev: Vec<String> = (0..21).map(|i| format!("ent-fake{i:04}")).collect();

    let raw: Vec<(&str, String, Value)> = vec![
        // 400 BadRequest input shape checks
        (
            "missing-evidence",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": "reason"}),
        ),
        (
            "non-string-evidence-item",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": "reason", "evidence": [p_ev, 42]}),
        ),
        (
            "non-string-workflow",
            exp_active.clone(),
            json!({"workflow": 123, "because": "reason", "evidence": [p_ev]}),
        ),
        (
            "non-string-because",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": null, "evidence": [p_ev]}),
        ),
        // 422 target & trunk checks
        (
            "unknown-expectation",
            "opr-does-not-exist".into(),
            json!({"workflow": wf_build, "because": "reason", "evidence": [p_ev]}),
        ),
        (
            "decision-not-trunk",
            exp_decision,
            json!({"workflow": wf_build, "because": "reason", "evidence": [p_ev]}),
        ),
        (
            "delegated-leaf-not-trunk",
            exp_del_leaf,
            json!({"workflow": wf_build, "because": "reason", "evidence": [p_ev]}),
        ),
        (
            "already-met",
            exp_met,
            json!({"workflow": wf_build, "because": "reason", "evidence": [p_ev]}),
        ),
        // 422 reason & evidence checks
        (
            "blank-because",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": "   ", "evidence": [p_ev]}),
        ),
        (
            "too-long-because-unicode",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": too_long_2001, "evidence": [p_ev]}),
        ),
        (
            "empty-evidence",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": "reason", "evidence": []}),
        ),
        (
            "whitespace-only-evidence",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": "reason", "evidence": ["   "]}),
        ),
        (
            "too-many-evidence",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": "reason", "evidence": too_many_ev}),
        ),
        (
            "unknown-ent-evidence",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": "reason", "evidence": ["ent-missing"]}),
        ),
        (
            "unknown-opr-evidence",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": "reason", "evidence": ["opr-missing"]}),
        ),
        (
            "bad-prefix-evidence",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": "reason", "evidence": ["note-123"]}),
        ),
        // 422 standing Workflow checks
        (
            "blank-workflow",
            exp_active.clone(),
            json!({"workflow": "  ", "because": "reason", "evidence": [p_ev]}),
        ),
        (
            "unknown-workflow-id",
            exp_active.clone(),
            json!({"workflow": "ent-no-wf", "because": "reason", "evidence": [p_ev]}),
        ),
        (
            "non-workflow-id",
            exp_active.clone(),
            json!({"workflow": disc_rule, "because": "reason", "evidence": [p_ev]}),
        ),
        (
            "unestablished-workflow",
            exp_active.clone(),
            json!({"workflow": wf_unestablished, "because": "reason", "evidence": [p_ev]}),
        ),
        (
            "deleted-workflow",
            exp_active.clone(),
            json!({"workflow": wf_deleted, "because": "reason", "evidence": [p_ev]}),
        ),
        (
            "unknown-workflow-name",
            exp_active.clone(),
            json!({"workflow": "No Such Flow", "because": "reason", "evidence": [p_ev]}),
        ),
        (
            "ambiguous-workflow-name",
            exp_active.clone(),
            json!({"workflow": "Ambiguous", "because": "reason", "evidence": [p_ev]}),
        ),
        (
            "already-governed-by-same",
            exp_active.clone(),
            json!({"workflow": wf_research, "because": "reason", "evidence": [p_ev]}),
        ),
        // Invalid opkey
        (
            "bad-op-blank",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": "reason", "evidence": [p_ev], "op": "  "}),
        ),
        (
            "bad-op-int",
            exp_active.clone(),
            json!({"workflow": wf_build, "because": "reason", "evidence": [p_ev], "op": 99}),
        ),
        // Valid owner change:
        // - ignores body.author (even when naming builder)
        // - bypasses carrier-only projects scope check (wf_build is for ["beta"], request declared /repos/alpha)
        // - bypasses carrier-only beyond-request evidence check (cites only exp_active + p_ask)
        // - preserves non-Workflow disc_rule in governed
        // - uses opkey
        (
            "owner-change-bypasses-carrier-limits-with-op",
            exp_active.clone(),
            json!({
                "author": builder,
                "workflow": wf_build,
                "because": "  scope expanded to implementation  ",
                "evidence": [exp_active, p_ask, exp_active],
                "op": "wf-owner-op-1"
            }),
        ),
        // Exact opkey replay
        (
            "replay-owner-change",
            exp_active.clone(),
            json!({
                "author": builder,
                "workflow": wf_build,
                "because": "  scope expanded to implementation  ",
                "evidence": [exp_active, p_ask, exp_active],
                "op": "wf-owner-op-1"
            }),
        ),
        // Opkey collision (different because -> 422)
        (
            "collision-owner-change",
            exp_active.clone(),
            json!({
                "workflow": wf_build,
                "because": "different reason",
                "evidence": [exp_active, p_ask, exp_active],
                "op": "wf-owner-op-1"
            }),
        ),
        // Superseded Workflow id follows supersession chain forward to wf_sup_v2, with exact 2000 Unicode chars
        (
            "owner-change-superseded-id-2000-unicode",
            exp_active.clone(),
            json!({
                "workflow": wf_sup_v1,
                "because": exact_2000,
                "evidence": [p_ev]
            }),
        ),
        // Exact standing Workflow name resolution
        (
            "owner-change-by-standing-name",
            exp_active,
            json!({
                "workflow": "Research",
                "because": "back to research",
                "evidence": [p_ev]
            }),
        ),
        // Owner change on a work item with a pending carrier change -> clears pending_carrier_change!
        (
            "owner-change-clears-pending-carrier-change",
            exp_carrier,
            json!({
                "workflow": wf_build,
                "because": "owner confirms Software change",
                "evidence": [p_ev]
            }),
        ),
        // Delegated trunk (has delegated work of its own) -> allowed!
        (
            "owner-change-delegated-trunk",
            exp_del_trunk,
            json!({
                "workflow": wf_build,
                "because": "sub-trunk switches to build",
                "evidence": [p_ev]
            }),
        ),
        // Trashed Conversation -> 409 conversation-in-trash
        (
            "owner-change-in-trash",
            exp_trash,
            json!({
                "workflow": wf_build,
                "because": "try in trash",
                "evidence": [p_ev]
            }),
        ),
        // Permanently deleted (erased) Conversation -> 409 conversation-deleted
        (
            "owner-change-in-erased",
            exp_erased,
            json!({
                "workflow": wf_build,
                "because": "try in erased",
                "evidence": [p_ev]
            }),
        ),
    ];

    raw.into_iter()
        .enumerate()
        .map(|(i, (name, expectation, body))| {
            json!({
                "name": name,
                "expectation": expectation,
                "body": body,
                "at": T0 + i as f64,
                "ids": (0..6).map(|j| format!("wfc{i:05}{j:04}")).collect::<Vec<_>>(),
            })
        })
        .collect()
}

fn run_rust_step(writer: &Writer, root: &Path, step: &Value) -> Value {
    let eid = step["expectation"].as_str().unwrap();
    let body = pyjson::loads(&step["body"].to_string()).unwrap();
    let at = step["at"].as_f64().unwrap();
    let mut stems = step["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect::<Vec<_>>()
        .into_iter();
    match change_workflow::run_owner_change_workflow(
        writer,
        eid,
        body,
        root.to_path_buf(),
        at,
        Box::new(move |prefix| format!("{prefix}-{}", stems.next().unwrap())),
    ) {
        Ok(OwnerDecision::Done(body)) => json!({
            "status": 200,
            "body": serde_json::from_str::<Value>(&body.dumps()).unwrap(),
        }),
        Ok(OwnerDecision::Refused { status, body }) => json!({
            "status": status,
            "body": serde_json::from_str::<Value>(&body.dumps()).unwrap(),
        }),
        Ok(OwnerDecision::Forward(why)) => panic!("step forwarded: {why}: {step}"),
        Err(WriteError::NotWritable {
            code,
            conversation,
            error,
            ..
        }) => json!({
            "status": 409,
            "body": {
                "error": error,
                "code": code,
                "conversation": conversation,
                "refused": true,
            },
        }),
        Err(error) => panic!("step write error: {error}: {step}"),
    }
}

#[test]
fn owner_work_workflow_parity_with_python() {
    let (base, ids) = seeded("parity", "seed");
    let dir = base.parent().unwrap();
    let py_root = dir.join("py");
    let rs_root = dir.join("rs");
    copy(&base, &py_root);
    copy(&base, &rs_root);

    let script = steps(&ids);
    let steps_path = dir.join("steps.json");
    std::fs::write(&steps_path, serde_json::to_string_pretty(&script).unwrap()).unwrap();

    let py_out: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        py_root.to_str().unwrap(),
        steps_path.to_str().unwrap(),
    ]))
    .unwrap();

    let (writer, task) = Writer::open(&rs_root, WriterConfig::default()).unwrap();

    // Before the owner's change, `exp_carrier` has a pending carrier Workflow change.
    let exp_carrier = ids["exp_carrier"].as_str().unwrap();
    let before_standing: Value = serde_json::from_str(
        &mars_workflow::standing(&writer, exp_carrier)
            .unwrap()
            .dumps(),
    )
    .unwrap();
    assert!(
        before_standing["pending"].is_string(),
        "expected pending carrier change before owner acts: {before_standing}"
    );

    for (i, (step, expected)) in script.iter().zip(py_out.iter()).enumerate() {
        let name = step["name"].as_str().unwrap();
        let got = run_rust_step(&writer, &rs_root, step);
        assert_eq!(got, *expected, "step {i} ({name}) diverged from Python");
    }

    // After the owner's change, `pending_carrier_change` is cleared!
    let after_standing: Value = serde_json::from_str(
        &mars_workflow::standing(&writer, exp_carrier)
            .unwrap()
            .dumps(),
    )
    .unwrap();
    assert!(
        after_standing["pending"].is_null(),
        "expected owner change to clear pending carrier change: {after_standing}"
    );

    drop(writer);
    task.join();

    same_rows(&py_root, &rs_root);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn owner_work_workflow_refuses_brain_with_no_owner() {
    let (base, ids) = seeded("no-owner", "seed_no_owner");
    let dir = base.parent().unwrap();
    let py_root = dir.join("py");
    let rs_root = dir.join("rs");
    copy(&base, &py_root);
    copy(&base, &rs_root);

    let script = vec![json!({
        "name": "no-owner-brain",
        "expectation": ids["exp"],
        "body": {
            "workflow": "Research",
            "because": "try without owner",
            "evidence": [ids["p"]]
        },
        "at": T0,
        "ids": ["noown00001"],
    })];
    let steps_path = dir.join("steps.json");
    std::fs::write(&steps_path, serde_json::to_string_pretty(&script).unwrap()).unwrap();

    let py_out: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        py_root.to_str().unwrap(),
        steps_path.to_str().unwrap(),
    ]))
    .unwrap();

    let (writer, task) = Writer::open(&rs_root, WriterConfig::default()).unwrap();
    let got = run_rust_step(&writer, &rs_root, &script[0]);
    assert_eq!(got, py_out[0]);
    assert_eq!(got["status"], json!(422));
    drop(writer);
    task.join();

    same_rows(&py_root, &rs_root);
    let _ = std::fs::remove_dir_all(dir);
}

async fn http_call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> (u16, Value) {
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("Connection: close\r\n\r\n");
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    if let Some(b) = body {
        stream.write_all(b).await.unwrap();
    }
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.unwrap();
    let split = resp.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let status = std::str::from_utf8(&resp[..split])
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let json = serde_json::from_slice(&resp[split + 4..]).unwrap_or(Value::Null);
    (status, json)
}

fn sha256_hex(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn create_standing_workflow(writer: &Writer, owner: &str, id: &str, est_id: &str, name: &str) {
    let owner = owner.to_owned();
    let id = id.to_owned();
    let est_id = est_id.to_owned();
    let name = name.to_owned();
    writer
        .run(move |tx| {
            tx.append_entry(&EntryRecord {
                id: id.clone(),
                family: "entry".into(),
                def_name: Some("workflow".into()),
                def_version: Some(1),
                body: dict([
                    ("name", Py::str(&name)),
                    ("about", Py::str(format!("when doing {name}"))),
                    (
                        "activities",
                        Py::List(vec![dict([
                            ("key", Py::str("step")),
                            ("what", Py::str(format!("perform {name}"))),
                            ("done_when", Py::str("verified")),
                        ])]),
                    ),
                ]),
                attributed_to: owner.clone(),
                written_by: Some("owner".into()),
                recorded_at: T0,
                origin: Some("human".into()),
                link_from: None,
                link_to: None,
                link_relation: None,
                link_relation_version: None,
            })?;
            tx.append_entry(&EntryRecord {
                id: est_id,
                family: "entry".into(),
                def_name: None,
                def_version: None,
                body: dict([("reason", Py::str("established"))]),
                attributed_to: owner,
                written_by: Some("owner".into()),
                recorded_at: T0 + 0.1,
                origin: None,
                link_from: Some(id.clone()),
                link_to: Some(id),
                link_relation: Some("establishes".into()),
                link_relation_version: Some(1),
            })?;
            Ok(())
        })
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owner_work_workflow_no_python_end_to_end_and_security() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("work-workflow-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");

    // 1. Fresh Brain created purely in Rust (`mentis brain create`) — ZERO Python!
    mentis_record::Brain::create(&root).unwrap();
    let (owner, welcome) = mentis_install::initialize_new_brain(&root).unwrap();

    // Seed two standing Workflows and an active Work item using the native M2 writer.
    let wf1 = "ent-e2ewf0000001";
    let wf2 = "ent-e2ewf0000002";
    let exp_id = "opr-e2eexp000001";
    let ask_post_id;
    {
        let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
        create_standing_workflow(&writer, &owner, wf1, "ent-e2eest000001", "Research");
        create_standing_workflow(&writer, &owner, wf2, "ent-e2eest000002", "Software change");
        let owner_c = owner.clone();
        let welcome_c = welcome.clone();
        let wf1_c = wf1.to_owned();
        let exp_c = exp_id.to_owned();
        ask_post_id = "ent-e2epost00001".to_owned();
        let post_c = ask_post_id.clone();
        writer
            .run(move |tx| {
                tx.append_entry(&EntryRecord {
                    id: post_c.clone(),
                    family: "entry".into(),
                    def_name: Some("contribution".into()),
                    def_version: Some(1),
                    body: dict([
                        (
                            "parts",
                            Py::List(vec![dict([
                                ("type", Py::str("text")),
                                ("text", Py::str("Please investigate this area.")),
                            ])]),
                        ),
                        ("addressed_to", Py::List(Vec::new())),
                    ]),
                    attributed_to: owner_c.clone(),
                    written_by: Some("owner".into()),
                    recorded_at: T0 + 1.0,
                    origin: None,
                    link_from: None,
                    link_to: None,
                    link_relation: None,
                    link_relation_version: None,
                })?;
                tx.append_entry(&EntryRecord {
                    id: "ent-e2elink00001".into(),
                    family: "entry".into(),
                    def_name: None,
                    def_version: None,
                    body: dict([("reason", Py::str("said here"))]),
                    attributed_to: owner_c.clone(),
                    written_by: Some("owner".into()),
                    recorded_at: T0 + 1.0,
                    origin: None,
                    link_from: Some(post_c.clone()),
                    link_to: Some(welcome_c.clone()),
                    link_relation: Some("in-conversation".into()),
                    link_relation_version: Some(1),
                })?;
                tx.append_act(&ActRecord {
                    id: exp_c,
                    act: "expectation-recorded".into(),
                    at: T0 + 1.1,
                    actor: owner_c,
                    conversation: Some(welcome_c),
                    turn: Some(post_c),
                    execution: None,
                    runtime: None,
                    because: None,
                    caused_by: None,
                    about: Some(Py::List(Vec::new())),
                    detail: Some(dict([
                        ("expects", Py::str("work")),
                        ("governed", Py::List(vec![Py::str(&wf1_c)])),
                    ])),
                })?;
                Ok(())
            })
            .unwrap();
        drop(writer);
        task.join();
    }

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

    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({
            "format": 1,
            "install": "npanno",
            "passphrase": {},
            "sessions": [
                {"sha256": sha256_hex(BEARER_TOKEN), "expires": 4_000_000_000_u64, "kind": "bearer"},
                {"sha256": sha256_hex(COOKIE_TOKEN), "expires": 4_000_000_000_u64, "kind": "cookie"}
            ]
        })
        .to_string(),
    )
    .unwrap();

    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "npanno-wf-e2e".into(),
            drain_limit: Duration::from_secs(2),
            mars: Vec::new(),
            lanes: None,
            public_origin: None,
        },
        reader,
    )
    .await
    .unwrap();
    let addr = running.address;
    let serving = tokio::spawn(running.serve());

    let bearer = format!("Bearer {BEARER_TOKEN}");
    let cookie = format!("mentis_owner_npanno={COOKIE_TOKEN}");
    let wf_path = format!("/fluid/api/work/{exp_id}/workflow");
    let change_body = json!({
        "workflow": wf2,
        "because": "research turned into an approved build",
        "evidence": [ask_post_id],
        "op": "wf-e2e-op-1",
    })
    .to_string();

    // 2. Security & door checks (exact Python rules)
    let (status, body) = http_call(
        addr,
        "POST",
        &wf_path,
        &[("X-Mentis-Client", "1"), ("Content-Type", "application/json")],
        Some(change_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 401, "expected 401 without owner auth: {body}");

    let (status, body) = http_call(
        addr,
        "POST",
        &wf_path,
        &[("Authorization", &bearer), ("Content-Type", "application/json")],
        Some(change_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 403, "expected 403 without client header: {body}");

    let (status, body) = http_call(
        addr,
        "POST",
        &wf_path,
        &[
            ("X-Mentis-Client", "1"),
            ("Cookie", &cookie),
            ("Origin", "http://evil.example"),
            ("Content-Type", "application/json"),
        ],
        Some(change_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 403, "expected 403 for cross-origin: {body}");

    let (status, body) = http_call(
        addr,
        "POST",
        &wf_path,
        &[
            ("X-Mentis-Client", "1"),
            ("X-Mentis-Worker", "some-grant"),
            ("Authorization", &bearer),
            ("Content-Type", "application/json"),
        ],
        Some(change_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 403, "expected 403 for worker grant: {body}");
    assert_eq!(
        body["error"].as_str(),
        Some("a worker grant authorises /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only")
    );

    let (status, body) = http_call(
        addr,
        "POST",
        &wf_path,
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", &bearer),
            ("Content-Type", "text/plain"),
        ],
        Some(change_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 415, "expected 415 for text/plain: {body}");

    let (status, body) = http_call(
        addr,
        "POST",
        &wf_path,
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", &bearer),
            ("X-Mentis-Brain", "wrong-brain-key"),
            ("Content-Type", "application/json"),
        ],
        Some(change_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 409, "expected 409 for wrong brain: {body}");
    assert_eq!(body["kind"].as_str(), Some("BrainChanged"));

    let (status, body) = http_call(
        addr,
        "POST",
        &wf_path,
        &[
            ("X-Mentis-Client", "1"),
            ("Cookie", &cookie),
            ("Content-Type", "application/json"),
        ],
        Some(b"[]"),
    )
    .await;
    assert_eq!(status, 400, "expected 400 for non-object JSON: {body}");
    assert_eq!(body["error"].as_str(), Some("the body is a JSON object"));

    // 3. Quiet WorkflowSection.tsx flow: read GET /api/work/<id> before change
    let (status, before) = http_call(
        addr,
        "GET",
        &format!("/api/work/{exp_id}"),
        &[("X-Mentis-Client", "1"), ("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(status, 200, "GET /api/work/<id> before failed: {before}");
    assert_eq!(before["workflow"]["current"][0]["entry"], json!(wf1));
    assert_eq!(before["workflow"]["origin"], json!("named"));

    // 4. Owner submits ChangeForm via browser Cookie session
    let (status, changed) = http_call(
        addr,
        "POST",
        &wf_path,
        &[
            ("X-Mentis-Client", "1"),
            ("Cookie", &cookie),
            ("Content-Type", "application/json"),
        ],
        Some(change_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 200, "POST workflow change failed: {changed}");
    assert_eq!(changed["ok"], json!(true));
    assert_eq!(changed["expectation"], json!(exp_id));
    assert_eq!(changed["from"], json!([wf1]));
    assert_eq!(changed["to"], json!([wf2]));
    assert!(changed["act"].as_str().is_some_and(|a| a.starts_with("opr-")));
    assert!(changed["cursor"].is_string());
    let act_id = changed["act"].as_str().unwrap().to_owned();

    // 5. Quiet WorkflowSection.tsx re-reads GET /api/work/<id> via onChanged()
    let (status, after) = http_call(
        addr,
        "GET",
        &format!("/api/work/{exp_id}"),
        &[("X-Mentis-Client", "1"), ("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(status, 200, "GET /api/work/<id> after failed: {after}");
    assert_eq!(after["workflow"]["current"][0]["entry"], json!(wf2));
    assert_eq!(after["workflow"]["current"][0]["name"], json!("Software change"));
    assert_eq!(after["workflow"]["origin"], json!("changed"));
    let hist = after["workflow"]["history"].as_array().unwrap();
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[1]["kind"], json!("changed"));
    assert_eq!(hist[1]["act"], json!(act_id));
    assert_eq!(hist[1]["role"], json!("owner"));
    assert_eq!(
        hist[1]["because"],
        json!("research turned into an approved build")
    );

    // 6. Replay same opkey via Bearer token -> 200 replayed: true, same act
    let (status, replayed) = http_call(
        addr,
        "POST",
        &wf_path,
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", &bearer),
            ("Content-Type", "application/json"),
        ],
        Some(change_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 200, "Bearer replay failed: {replayed}");
    assert_eq!(replayed["replayed"], json!(true));
    assert_eq!(replayed["act"], json!(act_id));
    assert!(replayed["cursor"].is_string());

    serving.abort();

    // 7. Verify Brain chain integrity after all Python-free writes!
    let report: Value = serde_json::from_str(
        &front::brain::verify_record_report::<front::brain::Opener, _>(
            &root,
            &front::brain::verifier(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(report["intact"], json!(true), "chain verify: {report}");
    let _ = std::fs::remove_dir_all(dir);
}
