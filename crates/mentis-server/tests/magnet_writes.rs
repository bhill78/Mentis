//! A Magnet exchange's writes (`scope.EXCHANGE_WRITES` the Turn job answers: `respond`,
//! `request_decision`, `request_input`, `answer`, `anchor`, `react`, `record_discovered_work`;
//! and the artifact job's `return_artifact` and `read_artifact`, acquired images included, with
//! the notes of reads the owner authorized) through the Rust door's job against Python's door, on two copies of one Magnet world built as the Python suite builds it
//! (`support/magnet_scope_side.py`), under conversation, synthesis, unconfirmed and request-less
//! Magnet grants, naming in-scope and out-of-scope records. Every step the job answers is answered
//! as Python answers it; a step it forwards is answered by Python on the Rust copy as well, as the
//! front hands it over; and at the end every row of every table of the two copies is the same,
//! chain hashes included. Then: a resend of a recorded write replays, and a refusal records nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use mentis_ops::window::Window;
use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::artifacts::{self, Grant};
use mentis_server::leases::{self, Answer};
use mentis_server::turns::{self, World};
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// The UI build both sides check rendering with.
fn dist() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"))
        .join("py-b8e324c")
        .join("apps")
        .join("fluid-web")
        .join("dist")
}

fn python(scratch: &Path) -> Command {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut c = Command::new(exe);
    c.current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("MENTIS_FLUID_DIST", dist())
        .env("TMP", scratch)
        .env("TEMP", scratch);
    c
}

fn run_python(scratch: &Path, script: &str, args: &[&Path]) -> Vec<u8> {
    let done = python(scratch)
        .arg(repo_root().join("crates/mentis-server/tests/support").join(script))
        .args(args)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    done.stdout
}

/// Python's door over `steps` on the Brain at `root` (`turns_side.py run`).
fn python_door(scratch: &Path, root: &Path, steps: &[Value]) -> Vec<Value> {
    let file = scratch.join("steps.json");
    std::fs::write(&file, Value::from(steps.to_vec()).to_string()).unwrap();
    let out = python(scratch)
        .arg(repo_root().join("crates/mentis-server/tests/support/turns_side.py"))
        .arg("run")
        .arg(root)
        .arg(&file)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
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
        operations: v["operations"]
            .as_array()
            .map(|o| o.iter().map(|x| x.as_str().unwrap().to_owned()).collect()),
        run: t("run"),
        persona: None,
        host: None,
    }
}

fn rust_answer(w: &Writer, window: &Arc<Window>, s: &Value) -> Value {
    let s = s.clone();
    let window = window.clone();
    let bundle = window.bundle().expect("the render bundle reads");
    let ran = w.run(move |tx| {
        let mut ids: Vec<String> = s["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i.as_str().unwrap().to_owned())
            .collect();
        let mut next = |_: &str| ids.remove(0);
        let token = || None;
        let args = pyjson::loads(&s["args"].to_string()).unwrap();
        let g = grant_of(&s["grant"]);
        let op = s["op"].as_str().unwrap();
        if artifacts::MOVED.contains(&op) {
            let root = window.root().to_path_buf();
            let mut world = artifacts::World {
                now: s["at"].as_f64().unwrap(),
                root: &root,
                new_id: &mut next,
            };
            return artifacts::answer(tx, op, &g, &args, &mut world);
        }
        let mut world = World {
            now: s["at"].as_f64().unwrap(),
            new_id: &mut next,
            window: &window,
            bundle: &bundle,
            report_at: None,
            token: &token,
            offers: None,
            exact: None,
            job_nodes: None,
        };
        turns::job(tx, op, &g, &args, &mut world)
    });
    match ran {
        Ok(Answer { status, body }) => json!({"status": status,
            "body": serde_json::from_str::<Value>(&body.dumps()).unwrap()}),
        Err(e) => json!({"forwarded": leases::forwarded(&e).expect("a forward, not a failure")}),
    }
}

/// Every row of every table.
fn rows(scratch: &Path, root: &Path) -> BTreeMap<String, Vec<String>> {
    let out = python(scratch)
        .arg("-c")
        .arg(
            "import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\nout = {}\n\
             def enc(x): return {'$bytes': x.hex()} if isinstance(x, bytes) else str(x)\n\
             for (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n\
             \x20   out[t] = sorted(json.dumps(list(r), default=enc) for r in c.execute(f'SELECT * FROM \"{t}\"'))\n\
             print(json.dumps(out))",
        )
        .arg(root.join("corpus.db"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

const T0: f64 = 1_796_000_100.5;

#[test]
fn a_magnet_exchange_s_writes_are_python_s_step_for_step() {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("magnet-writes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let base = scratch.join("brain");
    let said: Value = serde_json::from_slice(&run_python(
        &scratch,
        "magnet_scope_side.py",
        &[&base],
    ))
    .unwrap();
    let (a, b) = (scratch.join("python"), scratch.join("rust"));
    copy(&base, &a);
    copy(&base, &b);
    let refs = &said["refs"];
    let agent = said["agent"].as_str().unwrap();
    let grant = |name: &str, operations: Value| {
        let g = &said["grants"][name];
        json!({"participant": agent, "instance": format!("exe-{name}"), "runtime": "claude",
               "scope": g["scope"], "expectation": g["expectation"], "run": g["run"],
               "conversation": refs["own conversation"], "delivered": [],
               "operations": operations})
    };
    let named = ["own post", "picked post", "asking turn", "other post", "made-up entry",
                 "other conversation", "batch", "own form", "other form", "configured image",
                 "opened image", "opened text", "unrelated image"];
    let mut calls: Vec<(String, Value)> = Vec::new();
    for (i, r) in named.iter().enumerate() {
        let r = &refs[*r];
        calls.push(("record_discovered_work".into(),
                    json!({"work": format!("more {i}"), "regarding": r})));
        calls.push((
            "request_decision".into(),
            json!({"question": format!("Ship batch {i} tonight?"),
                   "because": "the owner decides when it ships",
                   "options": [{"label": "Ship", "consequence": "it goes now"},
                               {"label": "Wait", "consequence": "it waits"}],
                   "presentation": {"version": 1, "type": "choice", "scope": "the batch",
                                    "stages": ["deployment"], "primary": null,
                                    "primary_reason": "nothing to point at"},
                   "on": r}),
        ));
        calls.push((
            "request_input".into(),
            json!({"post": r, "block": "answer", "because": format!("need {i}")}),
        ));
        calls.push(("anchor".into(), json!({"version": r, "type": "version"})));
        calls.push(("respond".into(), json!({"text": format!("see {i}"), "results": [r]})));
        calls.push((
            "answer".into(),
            json!({"post": r, "block": "cutover", "field": "when", "value": format!("at {i}")}),
        ));
        calls.push(("read_artifact".into(), json!({"ref": r})));
    }
    // Reactions on an anchor of the Magnet's own Conversation (also spaced), of another, and on
    // an anchor in no Turn: confined by the anchor's Turn, then answered as any grant's.
    for a in said["anchors"].as_array().unwrap() {
        calls.push(("react".into(), json!({"anchor": a, "token": "+1"})));
    }
    // Bytes handed back by the exchange: held as any grant's return is, after the confinement.
    calls.push(("return_artifact".into(),
                json!({"bytes_b64": "aGVsbG8gbWFnbmV0", "claimed_name": "notes.txt",
                       "media_type": "text/plain"})));
    calls.push(("return_artifact".into(), json!({"bytes_b64": "c2Vjb25k"})));
    calls.push(("respond".into(), json!({"text": "plain words, nothing named"})));
    calls.push(("record_discovered_work".into(), json!({"work": "nothing named"})));
    let mut steps = Vec::new();
    for (g, operations) in [
        ("conversation", json!(["respond"])),
        ("synthesis", json!(["respond"])),
        ("unknown-magnet", json!(["respond"])),
        ("no-request", json!(["respond"])),
        ("conversation", Value::Null),
        ("authorized", json!(["respond"])),
        ("authorized-synthesis", json!(["respond"])),
        ("forged", json!(["respond"])),
    ] {
        let suffix = if operations.is_null() { "-none" } else { "" };
        for (op, args) in &calls {
            let at = T0 + steps.len() as f64;
            let n = steps.len();
            let mut args = args.clone();
            args["op_key"] = json!(format!("k-{g}{suffix}-{n}"));
            let ids: Vec<String> = (0..16).map(|j| format!("opr-{n:04}{j:02}abcdef")).collect();
            steps.push(json!({"grant": grant(g, operations.clone()), "op": op, "args": args,
                              "at": at, "ids": ids}));
        }
    }
    // A resend of each of the first few under its key: replayed by both, nothing written twice.
    for i in 0..5 {
        let mut again = steps[i].clone();
        again["at"] = json!(T0 + 10_000.0 + i as f64);
        steps.push(again);
    }

    let python_says = python_door(&scratch, &a, &steps);
    assert_eq!(python_says.len(), steps.len());

    let w = Arc::new(Window::new(&b, &dist()));
    let mut forwarded = Vec::new();
    let mut tally: BTreeMap<String, usize> = BTreeMap::new();
    for (i, step) in steps.iter().enumerate() {
        let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
        let rust = rust_answer(&writer, &w, step);
        drop(writer);
        task.join();
        let python = &python_says[i];
        if python["status"] == json!("not admitted") {
            // The route refuses it before `keyed`: the door's own refusal, never this job's.
            *tally.entry("not admitted".into()).or_default() += 1;
            continue;
        }
        if let Some(why) = rust["forwarded"].as_str() {
            // Handed to Python, which answers it on this copy as it did on its own.
            let again = python_door(&scratch, &b, std::slice::from_ref(step));
            assert_eq!(&again[0], python, "step {i} forwarded ({why}): {step}");
            forwarded.push((i, why.to_owned()));
            *tally.entry(format!("forwarded: {why}")).or_default() += 1;
            continue;
        }
        assert_eq!(&rust, python, "step {i}: {step}");
        let what = if rust["body"]["replayed"] == json!(true) {
            "replayed".to_owned()
        } else if rust["status"] == json!(200) {
            format!("{} written", step["op"].as_str().unwrap())
        } else if rust.to_string().contains("\"boundary\": \"place\"")
            || rust.to_string().contains("\"boundary\":\"place\"")
        {
            "refused: Magnet scope".to_owned()
        } else {
            let said = rust["body"]["error"].as_str().unwrap_or("").chars().take(70).collect::<String>();
            format!("refused {} {}: {said}", rust["status"], step["op"].as_str().unwrap())
        };
        *tally.entry(what).or_default() += 1;
    }
    println!("{tally:#?}");
    println!("forwarded: {forwarded:?}");
    let (pr, rr) = (rows(&scratch, &a), rows(&scratch, &b));
    assert_eq!(pr.keys().collect::<Vec<_>>(), rr.keys().collect::<Vec<_>>());
    for (t, p) in &pr {
        let r = &rr[t];
        assert_eq!(p.len(), r.len(), "the same number of {t} rows");
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {t} row, column for column");
        }
    }
    // The job answered most of it itself: the confinement's refusals and the exchange's writes.
    let written: usize = tally
        .iter()
        .filter(|(k, _)| k.ends_with(" written"))
        .map(|(_, n)| *n)
        .sum();
    let refused = tally.get("refused: Magnet scope").copied().unwrap_or(0);
    assert!(written >= 30 && refused >= 40, "{tally:?}");
    for op in ["respond", "record_discovered_work", "anchor", "request_decision", "react",
               "return_artifact", "answer", "read_artifact"] {
        assert!(tally.contains_key(&format!("{op} written")), "{op}: {tally:?}");
    }
    assert!(tally.get("replayed").copied().unwrap_or(0) >= 1, "{tally:?}");
    let noted = rr["operational"]
        .iter()
        .filter(|row| row.contains("magnet-outside-source-read"))
        .count();
    assert!(noted >= 1, "an authorized outside read was noted, by both");
    let _ = std::fs::remove_dir_all(&scratch);
}
