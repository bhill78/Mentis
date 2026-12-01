//! `read_artifact` and `return_artifact` through the Rust door's job (`mentis_server::artifacts::
//! answer` on the M2 writer) against Python's door (`opkeys.keyed` around `worker._operate`,
//! `refusal.body`): one script on two copies of one seeded Brain, the same status and body for
//! every step, every row of every table the same (chain hashes included), and the files under
//! `artifacts/` the same, byte for byte. Then what Rust forwards: nothing written, no byte put.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::artifacts::{self, Grant, World};
use mentis_server::leases::{self, Answer};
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
    let script = repo_root().join("crates/mentis-server/tests/support/artifacts_side.py");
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
        .join(format!("artifacts-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A seeded Brain, and the ids `seed` printed.
fn seeded(name: &str) -> (PathBuf, Value) {
    let root = scratch(name).join("base");
    let made = python()
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let ids = serde_json::from_str(&side(&["seed", root.to_str().unwrap()])).unwrap();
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

const T0: f64 = 1_795_000_100.5;

fn grant(who: &str, exe: &str, exp: Option<&str>, conv: &str) -> Value {
    json!({"participant": who, "instance": exe, "runtime": "claude", "scope": "worker",
           "expectation": exp, "conversation": conv, "delivered": []})
}

fn b64(data: &[u8]) -> String {
    mentis_mcp::files::b64encode(data)
}

fn sha(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Each step: the grant, the op and its arguments, and the ids its writes take in order.
fn steps(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let c1 = s("c1");
    let coach = grant(&s("coach"), "E-coach", Some(&s("root")), &c1);
    let planner = grant(&s("planner"), "E-plan", Some(&s("child")), &c1);
    let builder = grant(&s("builder"), "E-build", Some(&s("grand")), &c1);
    let picked = grant(&s("builder"), "E-find", Some(&s("finding")), &c1);
    let unpicked = grant(&s("coach"), "E-unp", Some(&s("unpicked")), &c1);
    let private = grant(&s("coach"), "E-priv", Some(&s("private")), &c1);
    let other = grant(&s("stranger"), "E-oth", Some(&s("other")), &c1);
    let bounded = grant(&s("stranger"), "E-bnd", Some(&s("bounded")), &c1);
    let side_ = grant(&s("builder"), "E-side", Some(&s("side")), &c1);
    let none = grant(&s("coach"), "E-none", None, &c1);
    let quick = json!({"instance": "qa-1", "scope": "transient-read", "delivered": []});
    let told = |g: &Value, d: Vec<String>| {
        let mut g = g.clone();
        g["delivered"] = json!(d);
        g
    };
    let governed = told(
        &coach,
        vec![
            s("rule"),
            s("candidate"),
            "opr-not-an-entry".into(),
            s("rule"),
        ],
    );
    let side_told = told(&side_, vec![s("candidate"), s("rule")]);
    let mut out = Vec::new();
    let mut n = 0;
    let mut step = |g: &Value, op: &str, args: Value| {
        n += 1;
        out.push(
            json!({"grant": g, "op": op, "args": args, "at": T0 + n as f64,
                        "ids": (0..6).map(|i| format!("id-{n:04}-{i}")).collect::<Vec<_>>()}),
        );
        format!("id-{n:04}-0")
    };
    let read = |r: &str| json!({"ref": r, "op_key": format!("read-{r}")});
    // what the request was asked with, named by id, and in a Turn it references
    step(&coach, "read_artifact", read(&s("asked")));
    step(&coach, "read_artifact", read(&s("named")));
    step(&coach, "read_artifact", read(&s("in_ref")));
    // handed down two deep, and picked up: what the owner's request was asked with
    step(&planner, "read_artifact", read(&s("asked")));
    step(&planner, "read_artifact", read(&s("named")));
    step(&builder, "read_artifact", read(&s("in_ref")));
    step(&picked, "read_artifact", read(&s("asked")));
    // returns, a resend, and a key used for another call
    let plan = b"the plan, v1\n";
    let ret1 = step(
        &planner,
        "return_artifact",
        json!({"bytes_b64": b64(plan), "op_key": "r1", "claimed_name": "plan.md",
               "media_type": "text/markdown", "claimed_path": "/w/plan.md", "sha256": sha(plan)}),
    );
    step(
        &planner,
        "return_artifact",
        json!({"bytes_b64": b64(plan), "op_key": "r1", "claimed_name": "plan.md",
               "media_type": "text/markdown", "claimed_path": "/w/plan.md", "sha256": sha(plan)}),
    );
    step(
        &planner,
        "return_artifact",
        json!({"bytes_b64": b64(b"other"), "op_key": "r1"}),
    );
    step(&coach, "read_artifact", read(&ret1));
    step(&planner, "read_artifact", read(&ret1));
    step(&other, "read_artifact", read(&ret1));
    step(&side_, "read_artifact", read(&ret1));
    step(&bounded, "read_artifact", read(&s("asked")));
    // restricted work's returns stay on its line
    let ret2 = step(
        &private,
        "return_artifact",
        json!({"bytes_b64": b64(b"secret"), "op_key": "r2", "because": "kept"}),
    );
    step(&other, "read_artifact", read(&ret2));
    step(&coach, "read_artifact", read(&ret2));
    step(&private, "read_artifact", read(&ret2));
    // a finding nobody picked up reaches its Conversation
    step(&unpicked, "read_artifact", read(&s("asked")));
    // what isn't here, or has no bytes to send
    step(&coach, "read_artifact", read(&s("elsewhere")));
    step(&coach, "read_artifact", read(&s("purged")));
    step(&coach, "read_artifact", read(&s("missing")));
    step(&coach, "read_artifact", read(&s("big")));
    step(&coach, "read_artifact", read(&s("html")));
    step(&coach, "read_artifact", read(&s("blob")));
    step(&coach, "read_artifact", read("adm-nothere0000"));
    step(&coach, "read_artifact", json!({}));
    step(&none, "read_artifact", read(&s("asked")));
    // what the door refuses before reach
    step(
        &planner,
        "return_artifact",
        json!({"op_key": "r5", "claimed_path": "/etc/passwd"}),
    );
    step(
        &none,
        "return_artifact",
        json!({"bytes_b64": b64(b"x"), "op_key": "r6"}),
    );
    step(
        &coach,
        "read_artifact",
        json!({"ref": s("asked"), "under": "opr-x"}),
    );
    step(
        &coach,
        "read_artifact",
        json!({"ref": s("asked"), "op_key": "k".repeat(161)}),
    );
    // the same bytes again: a new crossing, the blob already held
    step(
        &builder,
        "return_artifact",
        json!({"bytes_b64": b64(plan), "op_key": "r3", "because": ""}),
    );
    let img = step(
        &picked,
        "return_artifact",
        json!({"bytes_b64": b64(b"\x89PNG\r\n\x1a\nreturned image"), "op_key": "r4",
               "media_type": "image/png"}),
    );
    step(&coach, "read_artifact", read(&img));
    step(
        &planner,
        "return_artifact",
        json!({"bytes_b64": "", "media_type": ""}),
    );
    // Quick Ask: anything held, but restricted work
    step(&quick, "read_artifact", read(&s("asked")));
    step(&quick, "read_artifact", read(&ret2));
    step(&quick, "read_artifact", read(&ret1));
    step(&quick, "read_artifact", read(&s("elsewhere")));
    step(&quick, "read_artifact", read("nothing"));
    // what governing material the run was told draws on: standing, not ended, held
    step(&governed, "read_artifact", read(&s("styled")));
    step(&governed, "read_artifact", read(&s("extra")));
    step(&side_told, "read_artifact", read(&s("styled")));
    step(&side_told, "read_artifact", read(&ret1));
    step(&coach, "read_artifact", read(&s("styled")));
    // acquired material: an image is any grant's, `read_source`'s own reach; the rest is refused
    // with why; a Quick Ask's the same
    let sourced = grant(&s("stranger"), "E-src", Some(&s("sourced")), &c1);
    for name in [
        "acq map_png", "acq words_md", "acq paper_pdf", "acq photo_jpg", "acq purged_png",
        "acq lost_png", "acq huge_png", "acq gone_png", "acq undeclared",
    ] {
        step(&bounded, "read_artifact", read(&s(name)));
        step(&quick, "read_artifact", read(&s(name)));
        step(&sourced, "read_artifact", read(&s(name)));
    }
    // what a refusal says is offered: the image the request was asked with, not the text
    step(&sourced, "read_artifact", read(&s("asked")));
    out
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
        delivered: v["delivered"]
            .as_array()
            .map(|d| d.iter().map(|x| x.as_str().unwrap().to_owned()).collect()),
        operations: None,
        run: None,
        persona: t("persona"),
        host: None,
    }
}

fn rust_answer(w: &Writer, root: &Path, s: &Value) -> Value {
    let s = s.clone();
    let root = root.to_path_buf();
    let ran = w.run(move |tx| {
        let mut ids: Vec<String> =
            s["ids"].as_array().unwrap().iter().map(|i| i.as_str().unwrap().to_owned()).collect();
        let mut next = |_: &str| ids.remove(0);
        let mut world = World { now: s["at"].as_f64().unwrap(), root: &root, new_id: &mut next };
        let args = pyjson::loads(&s["args"].to_string()).unwrap();
        let g = grant_of(&s["grant"]);
        artifacts::answer(tx, s["op"].as_str().unwrap(), &g, &args, &mut world)
    });
    match ran {
        Ok(Answer { status, body }) => json!({"status": status,
                                               "body": serde_json::from_str::<Value>(&body.dumps()).unwrap()}),
        Err(e) => json!({"forwarded": leases::forwarded(&e).expect("a forward, not a failure")}),
    }
}

/// Every row of every table, chained tables in their order.
fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let out = python()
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

/// Why each supplied read was reachable, as the record says, counted.
fn supplied_because(root: &Path) -> BTreeMap<String, u32> {
    let out = python()
        .arg("-c")
        .arg(
            "import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\n\
             print(json.dumps([r[0] for r in c.execute(\"SELECT json_extract(detail, \
             '$.reachable.because') FROM operational WHERE act = 'artifact-supplied'\")]))",
        )
        .arg(root.join("corpus.db"))
        .output()
        .unwrap();
    let got: Vec<String> = serde_json::from_slice(&out.stdout).unwrap();
    let mut n = BTreeMap::new();
    for g in got {
        *n.entry(g).or_insert(0) += 1;
    }
    n
}

/// Every file under `artifacts/`, by its path, with its bytes.
fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(dir: &Path, base: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                walk(&e.path(), base, out);
            } else {
                let rel = e
                    .path()
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.insert(rel, std::fs::read(e.path()).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(&root.join("artifacts"), root, &mut out);
    out
}

#[test]
fn the_rust_door_serves_and_holds_artifacts_as_python_s_door_does() {
    let (base, ids) = seeded("parity");
    let (a, b) = (base.with_file_name("python"), base.with_file_name("rust"));
    copy(&base, &a);
    copy(&base, &b);
    let steps = steps(&ids);
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let rust_says: Vec<Value> = steps.iter().map(|s| rust_answer(&writer, &b, s)).collect();
    drop(writer);
    task.join();
    let mut statuses = BTreeMap::new();
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        assert_eq!(p, r, "step {i}: {}", steps[i]);
        *statuses.entry(p["status"].to_string()).or_insert(0) += 1;
    }
    assert_eq!(python_says.len(), rust_says.len());
    let reasons = supplied_because(&b);
    // Exactly one supply act per read a dispatched run was answered, none for a refusal, a Quick
    // Ask or anything else, on both sides.
    let served = steps
        .iter()
        .zip(&rust_says)
        .filter(|(s, r)| {
            s["op"] == "read_artifact"
                && r["status"] == 200
                && s["grant"]["scope"] != "transient-read"
        })
        .count() as u32;
    assert_eq!(
        reasons.values().sum::<u32>(),
        served,
        "one supply act per served read"
    );
    assert_eq!(supplied_because(&a), reasons, "Python recorded the same");
    println!(
        "{} steps equal; statuses {statuses:?}; supplied {reasons:?}",
        rust_says.len()
    );
    for r in [
        "asked-with",
        "named-by-owner",
        "referenced",
        "inherited-from-request",
        "returned-under",
        "returned-by-child",
        "returned-in-conversation",
        "posted-in-conversation",
        "drawn-on-by-governed",
        "acquired-source",
    ] {
        assert!(
            reasons.contains_key(r),
            "a read reached by {r}: {reasons:?}"
        );
    }
    let (pr, rr) = (rows(&a), rows(&b));
    assert_eq!(pr.keys().collect::<Vec<_>>(), rr.keys().collect::<Vec<_>>());
    for (t, p) in &pr {
        let r = &rr[t];
        assert_eq!(p.len(), r.len(), "the same number of {t} rows");
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {t} row, column for column");
        }
    }
    let (pf, rf) = (files(&a), files(&b));
    assert_eq!(
        pf.keys().collect::<Vec<_>>(),
        rf.keys().collect::<Vec<_>>(),
        "the same files"
    );
    assert!(pf == rf, "the same bytes under artifacts/");
    assert!(pf.len() > files(&base).len(), "the returns put bytes");
}

#[test]
fn what_rust_forwards_it_leaves_unwritten() {
    let (base, ids) = seeded("forward");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let c1 = s("c1");
    let coach = grant(&s("coach"), "E-coach", Some(&s("root")), &c1);
    let planner = grant(&s("planner"), "E-plan", Some(&s("child")), &c1);
    let mut magnet = coach.clone();
    magnet["scope"] = json!("magnet:ent-000000000000");
    let mut session = coach.clone();
    session["scope"] = json!("manual-session");
    let quick = json!({"instance": "qa-1", "scope": "transient-read"});
    let mut untold = coach.clone();
    untold.as_object_mut().unwrap().remove("delivered");
    let cases = [
        // a mirror that doesn't carry `delivered` can't refuse where a `draws-on` link exists
        (untold, "read_artifact", json!({"ref": s("elsewhere")})),
        // an attachment whose Turn was deleted: Python reads every Turn of the Conversation
        (coach.clone(), "read_artifact", json!({"ref": s("deleted")})),
        (quick.clone(), "read_artifact", json!({"ref": s("deleted")})),
        (
            planner.clone(),
            "return_artifact",
            json!({"bytes_b64": b64(b"abc"), "sha256": "0".repeat(64), "op_key": "f1"}),
        ),
        (
            planner.clone(),
            "return_artifact",
            json!({"bytes_b64": "YWJj\n", "op_key": "f2"}),
        ),
        (
            planner.clone(),
            "return_artifact",
            json!({"bytes_b64": "YWJ", "op_key": "f3"}),
        ),
        (
            planner.clone(),
            "return_artifact",
            json!({"bytes_b64": b64(b"x"), "claimed_name": 7,
                                                    "op_key": "f4"}),
        ),
        (
            session,
            "return_artifact",
            json!({"bytes_b64": b64(b"x"), "op_key": "f5"}),
        ),
    ];
    let (before, before_files) = (rows(&base), files(&base));
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    for (i, (g, op, args)) in cases.iter().enumerate() {
        let step = json!({"grant": g, "op": op, "args": args, "at": T0, "ids": ["x-1", "x-2"]});
        let got = rust_answer(&writer, &base, &step);
        assert!(got.get("forwarded").is_some(), "case {i} forwards: {got}");
    }
    // A Magnet-scoped read is confined in the job before anything else: a Magnet id that isn't
    // one confirms no scope, so it is refused in Python's words, at the `place` boundary.
    let step = json!({"grant": magnet.clone(), "op": "read_artifact", "args": {"ref": s("asked")},
                      "at": T0, "ids": ["x-1", "x-2"]});
    let got = rust_answer(&writer, &base, &step);
    assert_eq!(got["status"], json!(403), "{got}");
    assert!(got.to_string().contains("place"), "{got}");
    // So is a Magnet-scoped return, inside its key (`artifacts::MAGNET_SERVED`): refused in
    // Python's words, with nothing written and no byte put in place.
    let step = json!({"grant": magnet, "op": "return_artifact",
                      "args": {"bytes_b64": b64(b"x"), "op_key": "f6"},
                      "at": T0, "ids": ["x-1", "x-2"]});
    let got = rust_answer(&writer, &base, &step);
    assert_eq!(got["status"], json!(403), "{got}");
    assert!(got.to_string().contains("\"boundary\":\"place\""), "{got}");
    drop(writer);
    task.join();
    assert_eq!(rows(&base), before, "nothing written");
    assert_eq!(files(&base), before_files, "no byte put");
}
