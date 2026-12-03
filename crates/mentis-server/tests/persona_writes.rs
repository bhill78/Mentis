//! Oracle parity tests for `mentis_server::persona_writes` against Python's `web._routes`:
//! - `POST /api/personas`
//! - `POST /api/conversations/<id>/instructions`
//! - `POST /api/participants/<id>/rename`
//! - `POST /api/participants/<id>/runtime-default`
//! - `POST /api/participants/<id>/designated-persona`
//!
//! Runs the same scripted steps on two identical copies of a seeded Brain (one via Python, one via
//! Rust's M2 writer) and asserts identical HTTP status codes, identical JSON responses, and
//! identical SQLite rows across every table (chain hashes and erasure tables included).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::pyjson;
use mentis_record::write::{WriteError, Writer, WriterConfig};
use mentis_server::persona_writes::{self, Decision};
use serde_json::{Value, json};

const T0: f64 = 1_900_000_100.5;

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
    c.arg(repo_root().join("crates/mentis-server/tests/support/persona_writes_side.py"))
        .args(args);
    ran(c)
}

fn seeded(name: &str, mode: &str) -> (PathBuf, Value) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("persona-writes-{name}-{}", std::process::id()));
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
        .arg(root.join("corpus.db"));
    serde_json::from_str(&ran(c)).unwrap()
}

fn rust_answer(writer: &Writer, root: &Path, step: &Value) -> Value {
    let body = pyjson::loads(&step["body"].to_string()).unwrap();
    let asked = persona_writes::asked(step["path"].as_str().unwrap(), &body)
        .unwrap_or_else(|| panic!("asked returned None for owned step: {step}"));
    let known: Vec<String> = step["known_runtimes"]
        .as_array()
        .map(|arr| {
            let mut xs: Vec<String> = arr
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect();
            xs.sort();
            xs
        })
        .unwrap_or_default();
    let mut ids = step["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap().to_owned())
        .collect::<Vec<_>>()
        .into_iter();
    match persona_writes::run(
        writer,
        asked,
        known,
        root.to_path_buf(),
        step["at"].as_f64().unwrap(),
        Box::new(move |_| ids.next().expect("step id")),
    ) {
        Ok(Decision::Answered(body)) => json!({
            "status": 200,
            "body": serde_json::from_str::<Value>(&body.dumps()).unwrap(),
        }),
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
                "kind": "ConversationNotWritable",
            }
        }),
        other => panic!("unexpected result {other:?} for step: {step}"),
    }
}

fn numbered(requests: Vec<(String, Value, Option<Vec<&str>>)>) -> Vec<Value> {
    requests
        .into_iter()
        .enumerate()
        .map(|(n, (path, body, known))| {
            let mut step = json!({
                "path": path,
                "body": body,
                "at": T0 + n as f64,
                "ids": (0..12).map(|i| format!("ent-p5t{n:03}{i:02}")).collect::<Vec<_>>(),
            });
            if let Some(known) = known {
                step["known_runtimes"] = json!(known);
            }
            step
        })
        .collect()
}

fn main_steps(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let owner = s("owner");
    let ada = s("ada");
    let bob = s("bob");
    let unest = s("unest");
    let quill_v2 = s("quill_v2");
    let grace = s("grace");
    let caretaker = s("caretaker");
    let standing_a = s("standing_a");
    let standing_b = s("standing_b");
    let proposed_p = s("proposed_p");
    let superseded_p = s("superseded_p");
    let c1 = s("c1");
    let conv_v2 = s("conv_v2");
    let binned = s("binned");
    let erased = s("erased");

    let personas = "/api/personas".to_owned();
    let instr = |cid: &str| format!("/api/conversations/{cid}/instructions");
    let rename = |pid: &str| format!("/api/participants/{pid}/rename");
    let rtdef = |pid: &str| format!("/api/participants/{pid}/runtime-default");
    let desig = |pid: &str| format!("/api/participants/{pid}/designated-persona");

    numbered(vec![
        // --- POST /api/personas ---
        (personas.clone(), json!({}), None),
        (personas.clone(), json!({"name": "   ", "behaviour": "Act."}), None),
        (personas.clone(), json!({"name": "Empty", "behaviour": "  "}), None),
        (personas.clone(), json!({"name": "NoAttr", "behaviour": "Act."}), None),
        (personas.clone(), json!({"name": "BadAttr", "behaviour": "Act.", "attributed_to": "ent-missing"}), None),
        (personas.clone(), json!({"name": "BadAttrType", "behaviour": "Act.", "attributed_to": 7}), None),
        (personas.clone(), json!({"name": "BadEst", "behaviour": "Act.", "attributed_to": owner, "establish": "true"}), None),
        (personas.clone(), json!({"name": "BadEstNull", "behaviour": "Act.", "attributed_to": owner, "establish": null}), None),
        (personas.clone(), json!({"name": "BadProp", "behaviour": "Act.", "attributed_to": owner, "propose": 1}), None),
        (personas.clone(), json!({"name": "BothTrue", "behaviour": "Act.", "attributed_to": owner, "establish": true, "propose": true}), None),
        (personas.clone(), json!({"name": "BothFalse", "behaviour": "Act.", "attributed_to": owner, "establish": false, "propose": false}), None),
        // propose (default when establish omitted)
        (personas.clone(), json!({"name": "  Analyst  ", "behaviour": "  Analyze deeply.  ", "attributed_to": ada}), None),
        // propose explicitly
        (personas.clone(), json!({"name": "Planner", "behaviour": "Plan cleanly.", "about": "planning", "attributed_to": owner, "establish": false, "propose": true}), None),
        // establish explicitly (with about, without about, with null about, and by non-owner)
        (personas.clone(), json!({"name": "Builder", "behaviour": "Build reliably.", "about": "shipping", "attributed_to": owner, "establish": true}), None),
        (personas.clone(), json!({"name": "Verifier", "behaviour": "Verify thoroughly.", "attributed_to": owner, "establish": true, "propose": false}), None),
        (personas.clone(), json!({"name": "NullAbout", "behaviour": "Still valid.", "about": null, "attributed_to": ada, "establish": true}), None),

        // --- POST /api/conversations/<id>/instructions ---
        (instr(&conv_v2), json!({"text": "Not on a version", "attributed_to": owner}), None),
        (instr(&c1), json!({}), None),
        (instr(&c1), json!({"text": "   ", "attributed_to": owner}), None),
        (instr("ent-missing"), json!({"text": "Nowhere", "attributed_to": owner}), None),
        (instr(&c1), json!({"text": "Bad flag", "attributed_to": owner, "establish": "yes"}), None),
        (instr(&c1), json!({"text": "No attr"}), None),
        (instr(&c1), json!({"text": "Unknown attr", "attributed_to": "ent-nope"}), None),
        // non-owner cannot establish
        (instr(&c1), json!({"text": "Agent tries establish", "attributed_to": ada, "establish": true}), None),
        // non-owner proposes
        (instr(&c1), json!({"text": "  Keep answers short.  ", "about": "brevity", "attributed_to": ada}), None),
        // owner proposes (establish: false)
        (instr(&c1), json!({"text": "Candidate note.", "attributed_to": owner, "establish": false}), None),
        // owner establishes (with and without about)
        (instr(&c1), json!({"text": "Always cite sources.", "about": "rigor", "attributed_to": owner, "establish": true}), None),
        (instr(&c1), json!({"text": "No guessing.", "about": null, "attributed_to": owner, "establish": true}), None),
        // Trash and erased conversations -> 409 ConversationNotWritable, rolled back
        (instr(&binned), json!({"text": "Into trash", "attributed_to": owner}), None),
        (instr(&binned), json!({"text": "Into trash established", "attributed_to": owner, "establish": true}), None),
        (instr(&erased), json!({"text": "Into erased", "attributed_to": owner, "establish": true}), None),

        // --- POST /api/participants/<id>/rename ---
        (rename(&bob), json!({"alias": "@Bobby"}), None),
        (rename(&bob), json!({"alias": "@Bobby", "attributed_to": "ent-missing"}), None),
        (rename(&bob), json!({"alias": "@Bobby", "attributed_to": ada}), None),
        (rename(&bob), json!({"alias": "", "attributed_to": owner}), None),
        (rename(&bob), json!({"alias": " @ ", "attributed_to": owner}), None),
        (rename(&bob), json!({"alias": 42, "attributed_to": owner}), None),
        (rename(&c1), json!({"alias": "@NotAParticipant", "attributed_to": owner}), None),
        (rename("ent-missing"), json!({"alias": "@Nobody", "attributed_to": owner}), None),
        (rename(&quill_v2), json!({"alias": "@NotVersion", "attributed_to": owner}), None),
        // same name (with and without @)
        (rename(&bob), json!({"alias": "@Bob", "attributed_to": owner}), None),
        (rename(&bob), json!({"alias": "Bob", "attributed_to": owner}), None),
        // taken by another participant (exact and case-insensitive)
        (rename(&bob), json!({"alias": "@Ada", "attributed_to": owner}), None),
        (rename(&bob), json!({"alias": "ada", "attributed_to": owner}), None),
        // former alias of another participant (plain and reserved)
        (rename(&bob), json!({"alias": "@Hopper", "attributed_to": owner}), None),
        (rename(&bob), json!({"alias": "@codex", "attributed_to": owner}), None),
        // ill-formed and reserved names
        (rename(&bob), json!({"alias": "@bad name!", "attributed_to": owner}), None),
        (rename(&bob), json!({"alias": "@9lives", "attributed_to": owner}), None),
        (rename(&bob), json!({"alias": "@@double", "attributed_to": owner}), None),
        (rename(&bob), json!({"alias": "@claude", "attributed_to": owner}), None),
        (rename(&bob), json!({"alias": "@gpt", "attributed_to": owner}), None),
        // valid renames: auto-@ prefix, with because, second hop without because
        (rename(&bob), json!({"alias": "Bobby", "attributed_to": owner, "because": "clearer name"}), None),
        (rename(&bob), json!({"alias": "@Robert", "attributed_to": owner}), None),
        // reclaiming own former alias
        (rename(&grace), json!({"alias": "@Grace", "attributed_to": owner, "because": "back to original"}), None),
        // unestablished participant rename (established: null)
        (rename(&unest), json!({"alias": "@DraftTwo", "attributed_to": owner}), None),

        // --- POST /api/participants/<id>/runtime-default ---
        (rtdef(&ada), json!({"runtime": "claude"}), Some(vec!["claude", "codex"])),
        (rtdef(&ada), json!({"runtime": "claude", "attributed_to": "ent-missing"}), Some(vec!["claude", "codex"])),
        (rtdef(&c1), json!({"runtime": "claude", "attributed_to": owner}), Some(vec!["claude", "codex"])),
        (rtdef(&quill_v2), json!({"runtime": "claude", "attributed_to": owner}), Some(vec!["claude", "codex"])),
        (rtdef(&ada), json!({"runtime": "bogus", "attributed_to": owner}), Some(vec!["codex", "claude"])),
        (rtdef(&ada), json!({"runtime": "claude", "attributed_to": owner}), None),
        // declare default, supersede with another, then runtime-auto via null / empty / omitted
        (rtdef(&ada), json!({"runtime": "  claude  ", "attributed_to": owner}), Some(vec!["claude", "codex"])),
        (rtdef(&ada), json!({"runtime": "codex", "attributed_to": ada}), Some(vec!["claude", "codex"])),
        (rtdef(&ada), json!({"runtime": null, "attributed_to": owner}), Some(vec!["claude", "codex"])),
        (rtdef(&bob), json!({"runtime": "   ", "attributed_to": owner}), Some(vec!["claude", "codex"])),
        (rtdef(&bob), json!({"attributed_to": owner}), None),

        // --- POST /api/participants/<id>/designated-persona ---
        (desig(&bob), json!({"persona": standing_a}), None),
        (desig(&bob), json!({"persona": standing_a, "attributed_to": "ent-missing"}), None),
        (desig(&bob), json!({"persona": standing_a, "attributed_to": ada}), None),
        (desig(&c1), json!({"persona": standing_a, "attributed_to": owner}), None),
        (desig(&quill_v2), json!({"persona": standing_a, "attributed_to": owner}), None),
        (desig(&bob), json!({"persona": 123, "attributed_to": owner}), None),
        (desig(&bob), json!({"persona": true, "attributed_to": owner}), None),
        (desig(&bob), json!({"persona": c1, "attributed_to": owner}), None),
        (desig(&bob), json!({"persona": "ent-missing", "attributed_to": owner}), None),
        (desig(&bob), json!({"persona": proposed_p, "attributed_to": owner}), None),
        (desig(&bob), json!({"persona": superseded_p, "attributed_to": owner}), None),
        // end when none exists
        (desig(&bob), json!({"persona": null, "attributed_to": owner}), None),
        // designate standing A, replace with standing B, then end
        (desig(&bob), json!({"persona": standing_a, "attributed_to": owner}), None),
        (desig(&bob), json!({"persona": standing_b, "attributed_to": owner, "because": "role shift"}), None),
        (desig(&bob), json!({"persona": null, "attributed_to": owner, "because": "clear role"}), None),
        // end unestablished designation on `ada`
        (desig(&ada), json!({"persona": "", "attributed_to": owner}), None),
        // designate then end on intake carrier -> falls back to source: "intake"
        (desig(&caretaker), json!({"persona": standing_a, "attributed_to": owner}), None),
        (desig(&caretaker), json!({"persona": null, "attributed_to": owner}), None),
    ])
}

#[test]
fn persona_instruction_and_participant_writes_match_python_byte_for_byte() {
    let (base, ids) = seeded("main", "seed");
    let py_dir = base.parent().unwrap().join("python");
    let rs_dir = base.parent().unwrap().join("rust");
    copy(&base, &py_dir);
    copy(&base, &rs_dir);

    let steps = main_steps(&ids);
    let steps_file = base.parent().unwrap().join("steps.json");
    std::fs::write(&steps_file, serde_json::to_string_pretty(&steps).unwrap()).unwrap();

    let py_out: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        py_dir.to_str().unwrap(),
        steps_file.to_str().unwrap(),
    ]))
    .unwrap();

    let (writer, task) = Writer::open(&rs_dir, WriterConfig::default()).unwrap();
    let rs_out: Vec<Value> = steps
        .iter()
        .map(|step| rust_answer(&writer, &rs_dir, step))
        .collect();
    drop(writer);
    task.join();

    assert_eq!(rs_out.len(), py_out.len());
    for (i, (rs, py)) in rs_out.iter().zip(py_out.iter()).enumerate() {
        assert_eq!(rs, py, "step {i} diverged:\nstep={}", steps[i]);
    }

    let py_rows = rows(&py_dir);
    let rs_rows = rows(&rs_dir);
    assert_eq!(rs_rows.keys().collect::<Vec<_>>(), py_rows.keys().collect::<Vec<_>>());
    for (table, py_t) in &py_rows {
        assert_eq!(
            rs_rows.get(table).unwrap(),
            py_t,
            "SQLite table `{table}` diverged between Rust and Python"
        );
    }

    // Brain integrity and erasure guarantees preserved: chain intact and erased content absent.
    let verifier = mentis_server::front::brain::verifier();
    let verified: Value = serde_json::from_str(
        &mentis_server::front::brain::verify_record_report::<
            mentis_server::front::brain::Opener,
            _,
        >(&rs_dir, &verifier)
        .unwrap(),
    )
    .unwrap();
    assert_eq!(verified["intact"], true, "chain verify failed: {verified}");
    assert!(
        !rs_rows
            .values()
            .flatten()
            .any(|row| row.contains("secret line to erase")),
        "erased content re-materialized in corpus.db"
    );
}

#[test]
fn persona_writes_statements_use_indexes_without_table_scans() {
    use mentis_record::{Flow, Param, ReadClass};

    let (base, _) = seeded("plans", "seed");
    let reader = mentis_server::front::brain::open::<mentis_server::front::brain::Opener>(&base)
        .unwrap();
    for sql in persona_writes::STATEMENTS {
        let explain: &'static str =
            Box::leak(format!("EXPLAIN QUERY PLAN {sql}").into_boxed_str());
        let param_count = if sql.contains("?1") { 1 } else { 0 };
        let params = vec![Param::Null; param_count];
        let mut scope = reader.read_scope(ReadClass::Agent).unwrap();
        let mut lines = Vec::new();
        scope
            .query(explain, &params, &mut |row| {
                if let Some(detail) = row.value(3)?.text() {
                    lines.push(detail.to_owned());
                }
                Ok(Flow::Continue)
            })
            .unwrap();
        for line in &lines {
            for table in ["entry", "operational", "delivery"] {
                assert!(
                    !line.starts_with(&format!("SCAN {table}")),
                    "unindexed scan in `{sql}`: {lines:?}"
                );
            }
        }
    }
}

#[test]
fn ownerless_brain_matches_python_byte_for_byte() {
    let (base, ids) = seeded("ownerless", "seed-ownerless");
    let py_dir = base.parent().unwrap().join("python");
    let rs_dir = base.parent().unwrap().join("rust");
    copy(&base, &py_dir);
    copy(&base, &rs_dir);

    let ada = ids["ada"].as_str().unwrap().to_owned();
    let c1 = ids["c1"].as_str().unwrap().to_owned();
    let p1 = ids["p1"].as_str().unwrap().to_owned();

    let steps = numbered(vec![
        // rename & designated-persona refused outright when Brain has no owner
        (format!("/api/participants/{ada}/rename"), json!({"alias": "@Ada2", "attributed_to": ada}), None),
        (format!("/api/participants/{ada}/designated-persona"), json!({"persona": p1, "attributed_to": ada}), None),
        // instruction with establish: true succeeds on an ownerless Brain, as Python does
        (format!("/api/conversations/{c1}/instructions"), json!({"text": "Ownerless rule.", "attributed_to": ada, "establish": true}), None),
    ]);
    let steps_file = base.parent().unwrap().join("steps.json");
    std::fs::write(&steps_file, serde_json::to_string_pretty(&steps).unwrap()).unwrap();

    let py_out: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        py_dir.to_str().unwrap(),
        steps_file.to_str().unwrap(),
    ]))
    .unwrap();

    let (writer, task) = Writer::open(&rs_dir, WriterConfig::default()).unwrap();
    let rs_out: Vec<Value> = steps
        .iter()
        .map(|step| rust_answer(&writer, &rs_dir, step))
        .collect();
    drop(writer);
    task.join();

    assert_eq!(rs_out, py_out);
    assert_eq!(rows(&rs_dir), rows(&py_dir));
}

#[test]
fn unowned_shapes_forward_without_writing() {
    let (base, ids) = seeded("fwd", "seed");
    let rs_dir = base.parent().unwrap().join("rust");
    copy(&base, &rs_dir);
    let before = rows(&rs_dir);

    // Non-dict bodies return None from `asked`
    assert!(persona_writes::asked("/api/personas", &pyjson::loads("[1, 2]").unwrap()).is_none());

    let owner = ids["owner"].as_str().unwrap();
    let bob = ids["bob"].as_str().unwrap();
    let c1 = ids["c1"].as_str().unwrap();

    let cases = vec![
        ("/api/personas".to_owned(), json!({"name": 123, "behaviour": "x", "attributed_to": owner})),
        (format!("/api/conversations/{c1}/instructions"), json!({"text": ["not text"], "attributed_to": owner})),
        (format!("/api/participants/{bob}/rename"), json!({"alias": "@\u{00e9}lise", "attributed_to": owner})),
        (format!("/api/participants/{bob}/runtime-default"), json!({"runtime": 99, "attributed_to": owner})),
        (format!("/api/participants/{bob}/designated-persona"), json!({"persona": null, "because": 99, "attributed_to": owner})),
    ];

    let (writer, task) = Writer::open(&rs_dir, WriterConfig::default()).unwrap();
    for (path, body_json) in cases {
        let body = pyjson::loads(&body_json.to_string()).unwrap();
        let asked = persona_writes::asked(&path, &body).unwrap();
        let mut seq = 0_u32;
        let decision = persona_writes::run(
            &writer,
            asked,
            vec!["claude".into()],
            rs_dir.clone(),
            T0,
            Box::new(move |_| {
                seq += 1;
                format!("ent-fwd{seq:09}")
            }),
        )
        .unwrap();
        assert!(
            matches!(decision, Decision::Forward(_)),
            "expected Forward for {path} {body_json}, got {decision:?}"
        );
    }
    drop(writer);
    task.join();

    assert_eq!(rows(&rs_dir), before, "forwarding shapes must write nothing");
}
