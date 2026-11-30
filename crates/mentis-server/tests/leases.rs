//! The lease ops through the Rust door's job (`mentis_server::leases::answer` on the M2 writer)
//! against Python's door (`opkeys.keyed` around `worker._operate`, `refusal.body`): one script on two
//! copies of one Brain, the same status and body for every step, and every `operational` row the
//! same, chain hashes included. Then concurrency: claims racing in Rust threads, and Rust and Python
//! claiming one port at once from two processes, of which exactly one wins.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::leases::{self, Answer, Holder, World};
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
    let script = repo_root().join("crates/mentis-server/tests/support/leases_side.py");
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
        .join(format!("leases-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn seeded(name: &str) -> PathBuf {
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
    side(&["seed", root.to_str().unwrap()]);
    root
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_file() {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

const T0: f64 = 1_795_000_100.5;

/// Each step: who, what, and the ids its writes take in order.
fn steps() -> Value {
    let mut n = 0;
    let mut step = |who: &str, ex: &str, op: &str, args: Value, at: f64| {
        n += 1;
        json!({"participant": who, "execution": ex, "runtime": "claude", "op": op, "args": args,
               "at": at, "ids": (0..3).map(|i| format!("opr-{:06x}{:06x}", n, i)).collect::<Vec<_>>()})
    };
    let t = |s: f64| T0 + s;
    json!([
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"kind": "port", "name": 8790, "op_key": "k1"}),
            t(0.0)
        ),
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"kind": "port", "name": 8790, "op_key": "k1"}),
            t(1.0)
        ),
        step(
            "@B",
            "E2",
            "claim_resource",
            json!({"kind": "port", "name": "8790", "op_key": "k2",
                                                  "purpose": "tests"}),
            t(2.0)
        ),
        // a refused claim recorded nothing: its resend is refused again, not replayed
        step(
            "@B",
            "E2",
            "claim_resource",
            json!({"kind": "port", "name": "8790", "op_key": "k2",
                                                  "purpose": "tests"}),
            t(3.0)
        ),
        step(
            "@B",
            "E2",
            "claim_resource",
            json!({"kind": "port", "name": " +8_790 ", "mode": "shared",
                                                  "op_key": "k3"}),
            t(4.0)
        ),
        // claiming again renews
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"kind": "port", "name": 8790, "ttl_s": "600",
                                                  "op_key": "k4"}),
            t(5.0)
        ),
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"kind": "worktree", "name": "/work/x/../x/",
                                                  "ttl_s": 60, "purpose": " build ", "op_key": "k5"}),
            t(6.0)
        ),
        step(
            "@B",
            "E2",
            "claim_resource",
            json!({"kind": "path", "name": "/work/x/sub",
                                                  "op_key": "k6"}),
            t(7.0)
        ),
        step(
            "@B",
            "E2",
            "claim_resource",
            json!({"kind": "service", "name": "Test  Server ",
                                                  "mode": "shared", "op_key": "k7"}),
            t(8.0)
        ),
        step(
            "@C",
            "E3",
            "claim_resource",
            json!({"kind": "service", "name": "test server",
                                                  "mode": "shared", "op_key": "k8"}),
            t(9.0)
        ),
        step("@B", "E2", "resources", json!({}), t(10.0)),
        step(
            "@B",
            "E2",
            "resources",
            json!({"kind": "path", "name": "/work"}),
            t(10.5)
        ),
        step(
            "@B",
            "E2",
            "release_resource",
            json!({"kind": "port", "name": 8790, "op_key": "k9"}),
            t(11.0)
        ),
        step(
            "@A",
            "E1",
            "release_resource",
            json!({"lease": "opr-000006000000", "op_key": "k10",
                                                    "because": "done"}),
            t(12.0)
        ),
        step(
            "@A",
            "E1",
            "release_resource",
            json!({"kind": "port", "name": 8790, "op_key": "k11"}),
            t(13.0)
        ),
        step(
            "@A",
            "E1",
            "release_resource",
            json!({"lease": "opr-nothere", "op_key": "k12"}),
            t(14.0)
        ),
        step(
            "@A",
            "E1",
            "release_resource",
            json!({"op_key": "k13"}),
            t(15.0)
        ),
        // arguments it refuses, in Python's words
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"kind": "disk", "name": "x", "op_key": "k14"}),
            t(16.0)
        ),
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"kind": "port", "name": "abc", "op_key": "k15"}),
            t(17.0)
        ),
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"kind": "port", "name": 70000, "op_key": "k16"}),
            t(18.0)
        ),
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"kind": "port", "name": 1, "ttl_s": 0, "op_key": "k17"}),
            t(19.0)
        ),
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"kind": "port", "name": 1, "mode": "x", "op_key": "k18"}),
            t(20.0)
        ),
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"kind": "path", "name": "rel/x", "op_key": "k19"}),
            t(21.0)
        ),
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"name": "x", "op_key": "k20"}),
            t(22.0)
        ),
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"kind": "port", "name": 2, "op_key": "x".repeat(161)}),
            t(23.0)
        ),
        // the same key for another call
        step(
            "@A",
            "E1",
            "claim_resource",
            json!({"kind": "port", "name": 9999, "op_key": "k1"}),
            t(24.0)
        ),
        // a run that ended holds nothing: E4 takes what E3 claimed
        step(
            "@C",
            "E3",
            "claim_resource",
            json!({"kind": "port", "name": 9000, "op_key": "k21"}),
            t(25.0)
        ),
        step(
            "@D",
            "E4",
            "claim_resource",
            json!({"kind": "port", "name": 9000, "op_key": "k22"}),
            t(26.0)
        ),
        // Windows-shaped paths, as Python keys them (case, either slash, verbatim prefixes, UNC,
        // trailing dots and spaces, `..`), and their containment
        step("@A", "E1", "claim_resource", json!({"kind": "worktree", "name": r"C:\Work\Mentis-workspace\M3",
                                                  "op_key": "w1"}), t(30.0)),
        step("@B", "E2", "claim_resource", json!({"kind": "path", "name": "c:/work/mentis-workspace/m3/crates/",
                                                  "op_key": "w2"}), t(31.0)),
        step("@B", "E2", "claim_resource", json!({"kind": "path", "name": r"\\?\C:\WORK\Mentis-workspace\M3. \x\..",
                                                  "op_key": "w3"}), t(32.0)),
        step("@B", "E2", "claim_resource", json!({"kind": "worktree", "name": r"C:\Work\Mentis-workspace\M3-other",
                                                  "op_key": "w4"}), t(33.0)),
        step("@B", "E2", "claim_resource", json!({"kind": "path", "name": r"\\Server\Share\Dir\",
                                                  "op_key": "w5"}), t(34.0)),
        step("@C", "E3", "claim_resource", json!({"kind": "path", "name": "//server/share/dir/sub",
                                                  "op_key": "w6"}), t(35.0)),
        step("@B", "E2", "claim_resource", json!({"kind": "path", "name": r"\\?\UNC\server\share",
                                                  "op_key": "w7"}), t(36.0)),
        step("@B", "E2", "claim_resource", json!({"kind": "path", "name": r"C:relative\x", "op_key": "w8"}), t(37.0)),
        step("@B", "E2", "resources", json!({"kind": "path", "name": r"C:\"}), t(38.0)),
        step("@A", "E1", "release_resource", json!({"kind": "worktree", "name": r"c:\work\MENTIS-WORKSPACE\m3\",
                                                    "op_key": "w9"}), t(39.0)),
        // two hours on: the 60 s lease and the renewed 600 s lease are gone
        step("@B", "E2", "resources", json!({}), t(7200.0)),
        step(
            "@B",
            "E2",
            "claim_resource",
            json!({"kind": "path", "name": "/work/x/sub",
                                                  "op_key": "k23"}),
            t(7201.0)
        ),
    ])
}

/// Hand-started sessions among runs: S1 and S2 are live (a grant names them), S3 has ended (the
/// record says so). Every session whose lease a step has to judge is one of the two kinds this
/// door judges itself; the third kind is `a_session_no_grant_is_known_for_is_python_s`.
fn session_steps() -> Vec<Value> {
    let mut n = 0;
    let mut step = |who: &str, ex: &str, op: &str, args: Value, at: f64| {
        n += 1;
        let scope = if ex.starts_with('S') { "manual-session" } else { "worker" };
        json!({"participant": who, "execution": ex, "runtime": "claude", "op": op, "args": args,
               "at": T0 + at, "scope": scope, "held": ["S1", "S2"],
               "ids": (0..3).map(|i| format!("opr-5e55{:04x}{:04x}", n, i)).collect::<Vec<_>>()})
    };
    let claim = |kind: &str, name: Value, mode: &str, key: &str| {
        json!({"kind": kind, "name": name, "mode": mode, "op_key": key})
    };
    vec![
        // a session's claim names no run and says `session`; its resend is the same answer
        step("@S1", "S1", "claim_resource", claim("port", json!(9100), "exclusive", "s1"), 8000.0),
        step("@S1", "S1", "claim_resource", claim("port", json!(9100), "exclusive", "s1"), 8001.0),
        // held by a live session: a run and another session are refused, naming it
        step("@A", "E1", "claim_resource", claim("port", json!(9100), "exclusive", "s2"), 8002.0),
        step("@S2", "S2", "claim_resource", claim("port", json!(9100), "shared", "s3"), 8003.0),
        // renewal, and a run's lease refusing a session
        step("@S1", "S1", "claim_resource", claim("port", json!(9100), "exclusive", "s4"), 8004.0),
        step("@A", "E1", "claim_resource", claim("port", json!(9101), "exclusive", "s5"), 8005.0),
        step("@S1", "S1", "claim_resource", claim("port", json!(9101), "exclusive", "s6"), 8006.0),
        // the ended session's claims: written, and holding nothing
        step("@S3", "S3", "claim_resource", claim("port", json!(9102), "exclusive", "s7"), 8007.0),
        step("@S3", "S3", "claim_resource", claim("path", json!("/srv/a/one"), "shared", "s8"), 8008.0),
        step("@S3", "S3", "claim_resource", claim("path", json!("/srv/a/two"), "shared", "s9"), 8009.0),
        step("@S3", "S3", "claim_resource", claim("service", json!("db"), "shared", "s10"), 8010.0),
        step("@S2", "S2", "resources", json!({}), 8011.0),
        // shared beside shared ends nothing
        step("@S2", "S2", "claim_resource", claim("service", json!("db"), "shared", "s11"), 8012.0),
        // a conflicting claim ends what stopped counting, one lease or several, by record
        step("@S1", "S1", "claim_resource", claim("port", json!(9102), "exclusive", "s12"), 8013.0),
        step("@A", "E1", "claim_resource", claim("path", json!("/srv/a"), "exclusive", "s13"), 8014.0),
        // (its own shared lease renewed in the same claim)
        step("@S2", "S2", "claim_resource", claim("service", json!("DB"), "exclusive", "s14"), 8015.0),
        // the ended session claiming what a live one holds is refused
        step("@S3", "S3", "claim_resource", claim("port", json!(9100), "exclusive", "s15"), 8016.0),
        step("@S1", "S1", "resources", json!({}), 8017.0),
        step("@A", "E1", "resources", json!({"kind": "port", "name": 9100}), 8018.0),
        // releases: another session's, a superseded lease's, one's own
        step("@S2", "S2", "release_resource", json!({"kind": "port", "name": 9100, "op_key": "r1"}), 8019.0),
        step("@S1", "S1", "release_resource", json!({"lease": "opr-5e5500080000", "op_key": "r2"}), 8020.0),
        step("@S1", "S1", "release_resource", json!({"kind": "port", "name": 9100, "op_key": "r3"}), 8021.0),
        step("@S1", "S1", "release_resource", json!({"kind": "port", "name": 9100, "op_key": "r4"}), 8022.0),
        step("@S2", "S2", "resources", json!({}), 8023.0),
    ]
}

fn rust_answer(w: &Writer, s: &Value) -> Value {
    let s = s.clone();
    let ran = w.run(move |tx| {
        let mut ids: Vec<String> =
            s["ids"].as_array().unwrap().iter().map(|i| i.as_str().unwrap().to_owned()).collect();
        let mut next = || ids.remove(0);
        let held: Vec<String> = s["held"]
            .as_array()
            .map(|h| h.iter().filter_map(|e| e.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let session_held = |execution: &str| held.iter().any(|h| h == execution);
        let mut world = World {
            now: s["at"].as_f64().unwrap(),
            new_id: &mut next,
            session_held: &session_held,
        };
        let who = Holder {
            participant: s["participant"].as_str().unwrap().into(),
            execution: Some(s["execution"].as_str().unwrap().into()),
            runtime: Some("claude".into()),
            node: None,
            session: s["scope"] == "manual-session",
        };
        let args = pyjson::loads(&s["args"].to_string()).unwrap();
        leases::answer(tx, s["op"].as_str().unwrap(), &who, &args, &mut world)
    });
    match ran {
        Ok(Answer { status, body }) => json!({"status": status,
                                               "body": serde_json::from_str::<Value>(&body.dumps()).unwrap()}),
        Err(e) => json!({"forwarded": leases::forwarded(&e).expect("a forward, not a failure")}),
    }
}

fn rows(root: &Path) -> Vec<String> {
    let out = python()
        .arg("-c")
        .arg("import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\n\
              print(json.dumps([list(r) for r in c.execute('SELECT * FROM operational ORDER BY seq')]))")
        .arg(root.join("corpus.db"))
        .output()
        .unwrap();
    let rows: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    rows.iter().map(Value::to_string).collect()
}

#[test]
fn the_rust_door_leases_as_python_s_door_does() {
    let base = seeded("parity");
    let (a, b) = (base.with_file_name("python"), base.with_file_name("rust"));
    copy(&base, &a);
    copy(&base, &b);
    let mut steps = steps();
    steps.as_array_mut().unwrap().extend(session_steps());
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, steps.to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let rust_says: Vec<Value> = steps
        .as_array()
        .unwrap()
        .iter()
        .map(|s| rust_answer(&writer, s))
        .collect();
    drop(writer);
    task.join();
    let mut statuses = std::collections::BTreeMap::new();
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        assert_eq!(p, r, "step {i}: {}", steps[i]);
        *statuses.entry(p["status"].to_string()).or_insert(0) += 1;
    }
    assert_eq!(python_says.len(), rust_says.len());
    println!("{} steps equal; statuses {statuses:?}", rust_says.len());
    let (pr, rr) = (rows(&a), rows(&b));
    // The session steps do end what stopped counting, by record.
    let ended = pr.iter().filter(|r| r.contains("superseded-not-live")).count();
    assert_eq!(ended, 3, "claims that superseded an ended session's leases");
    assert_eq!(pr.len(), rr.len(), "the same number of acts");
    for (p, r) in pr.iter().zip(&rr) {
        assert_eq!(p, r, "one act, column for column");
    }
}

#[test]
fn a_session_no_grant_is_known_for_is_python_s() {
    let base = seeded("unknown-session");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let step = |n: u32, ex: &str, op: &str, args: Value, held: Value| {
        json!({"participant": format!("@{ex}"), "execution": ex, "runtime": "claude", "op": op,
               "args": args, "at": T0 + f64::from(n), "scope": "manual-session", "held": held,
               "ids": (0..3).map(|i| format!("opr-0dd0{n:04x}{i:04x}")).collect::<Vec<_>>()})
    };
    let port = |name: u32, key: &str| json!({"kind": "port", "name": name, "op_key": key});
    // S9 claims while its grant is known.
    let first = step(1, "S9", "claim_resource", port(9200, "u1"), json!(["S9"]));
    assert_eq!(rust_answer(&writer, &first)["status"], 200);
    let before = rows(&base);
    // Its grant no longer known, and its end not recorded: whether the lease holds isn't ours.
    for (n, op, args) in [
        (2, "claim_resource", port(9200, "u2")),
        (3, "resources", json!({})),
        (4, "release_resource", json!({"kind": "port", "name": 9200, "op_key": "u4"})),
    ] {
        let got = rust_answer(&writer, &step(n, "S8", op, args, json!(["S8"])));
        assert_eq!(
            got["forwarded"], "a session's lease no grant is known for here",
            "{op}: {got}"
        );
    }
    assert_eq!(rows(&base), before, "a forward writes nothing");
    // A claim that overlaps no such lease needs no judgement of it.
    let other = step(5, "S8", "claim_resource", port(9201, "u5"), json!(["S8"]));
    assert_eq!(rust_answer(&writer, &other)["status"], 200);
    drop(writer);
    task.join();
}

fn claim(w: &Writer, who: &str, key: String, at: f64) -> u16 {
    let who = who.to_owned();
    w.run(move |tx| {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let mut next = || {
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            format!("opr-a{n:011x}")
        };
        let mut world = World {
            now: at,
            new_id: &mut next,
            session_held: &|_| false,
        };
        let holder = Holder {
            participant: who.clone(),
            execution: Some(format!("X-{who}")),
            runtime: None,
            node: None,
            session: false,
        };
        let args = pyjson::dict([
            ("kind", Py::str("port")),
            ("name", Py::int(7000)),
            ("op_key", Py::str(&key)),
        ]);
        leases::answer(tx, "claim_resource", &holder, &args, &mut world).map(|a| a.status)
    })
    .unwrap_or_else(|e| {
        assert!(leases::forwarded(&e).is_some(), "a forward, not a failure: {e:?}");
        0
    })
}

#[test]
fn claims_racing_for_one_port_give_it_to_exactly_one() {
    let root = seeded("race");
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let writer = Arc::new(writer);
    // 8 participants, each sending its claim twice (a resend under the same key)
    let threads: Vec<_> = (0..16)
        .map(|i| {
            let w = Arc::clone(&writer);
            std::thread::spawn(move || {
                claim(
                    &w,
                    &format!("@R{}", i % 8),
                    format!("race-{}", i % 8),
                    T0 + i as f64 * 1e-3,
                )
            })
        })
        .collect();
    let got: Vec<u16> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    let won = got.iter().filter(|s| **s == 200).count();
    // the winner's resend is a replay (200 too); every other claim is refused
    assert_eq!(won, 2, "{got:?}");
    assert_eq!(got.iter().filter(|s| **s == 403).count(), 14, "{got:?}");
    drop(writer);
    task.join();
    let claims = rows(&root)
        .iter()
        .filter(|r| r.contains("\"resource-claimed\""))
        .count();
    assert_eq!(claims, 1);
}

#[test]
fn rust_and_python_claiming_at_once_give_it_to_exactly_one() {
    let root = seeded("cross");
    let r = root.clone();
    let py = std::thread::spawn(move || side(&["race", r.to_str().unwrap(), "7000", "@Py", "20"]));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    // Python judges expiry by its own clock, so this side claims at the same, real, time.
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
    };
    let mine: Vec<u16> = (0..20)
        .map(|i| claim(&writer, "@Rs", format!("rs-{i}"), now()))
        .collect();
    drop(writer);
    task.join();
    let theirs: Vec<u16> = serde_json::from_str(&py.join().unwrap()).unwrap();
    let claims = rows(&root)
        .iter()
        .filter(|r| r.contains("\"resource-claimed\""))
        .count();
    // whoever got there first holds it and renews it; the other is refused every time
    let rust_won = mine.contains(&200);
    let python_won = theirs.contains(&200);
    assert!(
        rust_won ^ python_won,
        "exactly one side holds it: rust {mine:?} python {theirs:?}"
    );
    assert_eq!(
        claims, 20,
        "the holder's 20 claims (each renews), none of the other's"
    );
}

/// THE SHAPE EVERY DOOR WRITE JOB ENDS IN (`leases::rolled_back`, used by the lease, artifact and
/// Turn jobs): a forward found after the job has appended is the job's error, so the writer rolls
/// it all back and Python, answering it whole, finds nothing of it written. An answer commits.
#[test]
fn a_forward_found_after_a_write_commits_nothing() {
    let root = seeded("inject");
    let before = rows(&root);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let append = |tx: &mut mentis_record::write::Txn<'_>, id: &str| {
        tx.append_act(&mentis_record::write::ActRecord {
            id: id.into(),
            at: 1_795_000_000.0,
            actor: "ent-injected0000".into(),
            act: "injected".into(),
            ..Default::default()
        })
    };
    let forwarded = writer.run(move |tx| {
        append(tx, "opr-injected-1")?;
        leases::rolled_back(Ok(Err(leases::Forward("found after a write"))))
    });
    let e = forwarded.expect_err("a forward is the job's error");
    assert_eq!(leases::forwarded(&e), Some("found after a write"));
    assert_eq!(rows(&root), before, "the appended act was rolled back");
    let answered = writer.run(move |tx| {
        append(tx, "opr-injected-2")?;
        leases::rolled_back(Ok(Ok(Answer { status: 200, body: Py::None })))
    });
    assert_eq!(answered.unwrap().status, 200);
    drop(writer);
    task.join();
    let after = rows(&root);
    assert_eq!(after.len(), before.len() + 1, "an answer's write is committed");
    assert!(after.iter().any(|r| r.contains("opr-injected-2")));
    assert!(!after.iter().any(|r| r.contains("opr-injected-1")));
}

/// Execution nodes: a path is meaningful only on its node. The same port claimed on two nodes is
/// two leases, and a claim on the node that holds it is refused as before. A local claim records no
/// `node` (absent is `local`); a node's claim records it.
#[test]
fn one_port_leased_on_two_nodes_does_not_conflict() {
    let root = seeded("nodes");
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let on = |who: &str, node: Option<&str>, key: &str, at: f64| {
        let who = who.to_owned();
        let node = node.map(str::to_owned);
        let key = key.to_owned();
        writer
            .run(move |tx| {
                let mut n = 0u32;
                let mut next = || {
                    n += 1;
                    format!("opr-n{n:03}{}", key.len())
                };
                let mut world = World {
                    now: at,
                    new_id: &mut next,
                    session_held: &|_| false,
                };
                let holder = Holder {
                    participant: who.clone(),
                    execution: Some(format!("X-{who}")),
                    runtime: None,
                    node,
                    session: false,
                };
                let args = pyjson::dict([
                    ("kind", Py::str("port")),
                    ("name", Py::int(7100)),
                    ("op_key", Py::str(&key)),
                ]);
                leases::answer(tx, "claim_resource", &holder, &args, &mut world).map(|a| a.status)
            })
            .unwrap()
    };
    assert_eq!(on("@L", None, "n-1", T0), 200, "local");
    assert_eq!(
        on("@D", Some("node-devbox"), "n-22", T0 + 1.0),
        200,
        "another node"
    );
    assert_eq!(
        on("@E", Some("node-devbox"), "n-333", T0 + 2.0),
        403,
        "the same node"
    );
    assert_eq!(
        on("@F", Some("local"), "n-4444", T0 + 3.0),
        403,
        "`local` named is local"
    );
    drop(writer);
    task.join();
    let claims: Vec<String> = rows(&root)
        .into_iter()
        .filter(|r| r.contains("\"resource-claimed\""))
        .collect();
    assert_eq!(claims.len(), 2, "{claims:?}");
    assert!(
        !claims[0].contains("node"),
        "a local claim names no node: {}",
        claims[0]
    );
    assert!(claims[1].contains("node-devbox"), "{}", claims[1]);
}

/// What a dispatched run is told of other live work's leases inside its workspace, native and
/// Python, over claims held, released, ended with their run and expired.
#[test]
fn a_run_is_told_of_leases_as_python_tells_it() {
    let root = scratch("note").join("base");
    side(&["note-seed", root.to_str().unwrap()]);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let mut told = 0;
    for workspace in ["/c/srv/work/proj", "/c/srv/work", "/c/srv/elsewhere", "/tmp/none", "relative"] {
        let python: String = serde_json::from_str(&side(&[
            "note",
            root.to_str().unwrap(),
            workspace,
            "exe-own",
        ]))
        .unwrap();
        // Python reads no node: its lines are compared with the other node's lease taken out.
        let python = python
            .lines()
            .filter(|line| !line.contains("other-node"))
            .collect::<Vec<_>>()
            .join("\n");
        let native = mentis_server::leases::prompt_note(&writer, workspace, "local", "exe-own", now)
            .unwrap();
        assert_eq!(native, python, "{workspace}");
        told += native.lines().filter(|line| line.starts_with("- ")).count();
    }
    assert!(told >= 4, "the claims are told: {told}");
    let there = mentis_server::leases::prompt_note(
        &writer,
        "/c/srv/work/proj",
        "node-1",
        "exe-own",
        now,
    )
    .unwrap();
    assert!(there.contains("other-node") && !there.contains("tree --"), "{there}");
    drop(writer);
    task.join();
}
