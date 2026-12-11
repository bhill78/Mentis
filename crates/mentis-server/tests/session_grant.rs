//! `POST /api/worker/session` through the Rust job (`mentis_server::session_grant::job` on the M2
//! writer) against Python's route (`web._routes`): one script on two copies of one seeded Brain,
//! the same status and body for every step, and every row of every table the same, chain hashes
//! included. Then: each case the job forwards writes nothing (Python answers it), a grant Python
//! won't hold forwards, and sixteen sessions asking at once are each granted once.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use mentis_record::write::{Writer, WriterConfig};
use mentis_server::leases::Answer;
use mentis_server::session_grant::{self, Adoption, World};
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
    let script = repo_root().join("crates/mentis-server/tests/support/session_grant_side.py");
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
        .join(format!("session-grant-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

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

/// One request, with the ids, time, token and uuid both sides write it with.
fn step(n: usize, body: Value) -> Value {
    json!({"body": body, "at": T0 + n as f64,
           "ids": (0..4).map(|i| format!("opr-{n:06x}{i:06x}")).collect::<Vec<_>>(),
           "token": format!("tok{n:040}"),
           "uuid": format!("00000000-0000-4000-8000-{:012x}", 0x1000 + n)})
}

fn served(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let bodies = vec![
        json!({"runtime": "LoadAgent0", "host": "hostA"}),
        // a resend is another session: a grant and an execution of its own
        json!({"runtime": "LoadAgent0", "host": "hostA"}),
        json!({"runtime": "claude", "host": "hostA"}),
        json!({"runtime": "claude", "host": "hostA", "continues": s("claude_exe")}),
        json!({"runtime": "codex", "host": "hostB", "continues": s("codex_exe"), "corpus": ""}),
        // its recorded work was reassigned away
        json!({"runtime": "LoadAgent3", "host": "hostA"}),
        // found by `lower()`
        json!({"runtime": "LoadAgent4", "host": "hostA"}),
        // found by its current alias
        json!({"runtime": "LoadAgent6", "host": "hostA"}),
        json!({"runtime": " LoadAgent0\t", "host": "  hostA ", "participant": " "}),
        // this machine's own name
        json!({"runtime": "LoadAgent0"}),
        json!({"runtime": "LoadAgent0", "host": null, "continues": ""}),
        // renewing what this script started, its grant given back
        json!({"runtime": "LoadAgent0", "host": "hostA",
               "continues": "00000000-0000-4000-8000-000000001001"}),
        json!({"runtime": "LoadAgent0", "host": "hostA", "unknown": [1, 2]}),
        // work the owner assigned it: never a reason (D2)
        json!({"runtime": "LoadAgent2", "host": "hostA"}),
        // Mentis ran it on its own runtime: the same author (D2)
        json!({"runtime": "LoadAgent7", "host": "hostA"}),
    ];
    let mut steps: Vec<Value> = bodies
        .into_iter()
        .enumerate()
        .map(|(i, b)| step(i + 1, b))
        .collect();
    // The session the first step started gave its grant back (memory only, as `/end` minus its
    // act), so the record and no live grant decide its renewal.
    steps[11]["release"] = json!([steps[0]["token"]]);
    steps
}

/// The job, as the door runs it, with the step's world. `refuse` is what Python's table refuses.
fn rust_answer(w: &Writer, s: &Value, refuse: Option<&str>) -> (Value, Vec<Adoption>) {
    let s = s.clone();
    let refuse = refuse.map(str::to_owned);
    let adopted = Arc::new(Mutex::new(Vec::new()));
    let seen = adopted.clone();
    let ran = w.run(move |tx| {
        let asked = match session_grant::asked(s["body"].to_string().as_bytes()) {
            Ok(a) => a,
            Err(why) => {
                return Err(mentis_record::write::WriteError::Refused {
                    detail: format!("asked: {why}"),
                });
            }
        };
        let mut ids: Vec<String> = s["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i.as_str().unwrap().to_owned())
            .collect();
        let mut new_id = |_: &str| ids.remove(0);
        let tok = s["token"].as_str().unwrap().to_owned();
        let mut token = || tok.clone();
        let uid = s["uuid"].as_str().unwrap().to_owned();
        let mut uuid4 = || uid.clone();
        let hostname = session_grant::hostname;
        let mut adopt = |a: &Adoption| {
            seen.lock().unwrap().push(a.clone());
            if refuse
                .as_deref()
                .is_some_and(|r| r == a.execution || a.corpus.as_deref() == Some(r))
            {
                Err("Python did not hold the grant")
            } else {
                Ok(())
            }
        };
        let mut world = World {
            now: s["at"].as_f64().unwrap(),
            new_id: &mut new_id,
            token: &mut token,
            uuid4: &mut uuid4,
            hostname: &hostname,
            adopt: &mut adopt,
        };
        session_grant::job(tx, &asked, &mut world)
    });
    let got = match ran {
        Ok(Answer { status, body }) => json!({"status": status,
            "body": serde_json::from_str::<Value>(&body.dumps()).unwrap()}),
        Err(e) => match session_grant::forwarded(&e) {
            Some(why) => json!({"forwarded": why}),
            None => json!({"forwarded": e.to_string()}),
        },
    };
    let adopted = adopted.lock().unwrap().clone();
    (got, adopted)
}

/// Every row of every table.
fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let out = python()
        .arg("-c")
        .arg(
            "import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\nout = {}\n\
             for (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n\
             \x20   out[t] = sorted(json.dumps(list(r), default=lambda x: {'__bytes__': x.hex()}) for r in c.execute(f'SELECT * FROM \"{t}\"'))\n\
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

fn same_rows(a: &Path, b: &Path) {
    let (pr, rr) = (rows(a), rows(b));
    assert_eq!(pr.keys().collect::<Vec<_>>(), rr.keys().collect::<Vec<_>>());
    for (t, p) in &pr {
        let r = &rr[t];
        assert_eq!(p.len(), r.len(), "the same number of {t} rows");
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {t} row, column for column");
        }
    }
}

fn python_answers(root: &Path, steps: &[Value]) -> Vec<Value> {
    let file = root.with_extension("steps.json");
    std::fs::write(&file, Value::Array(steps.to_vec()).to_string()).unwrap();
    serde_json::from_str(&side(&[
        "run",
        root.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap()
}

#[test]
fn the_rust_job_grants_sessions_as_python_s_route_does() {
    let (base, ids) = seeded("parity");
    let (a, b) = (base.with_file_name("python"), base.with_file_name("rust"));
    copy(&base, &a);
    copy(&base, &b);
    let steps = served(&ids);
    let python_says = python_answers(&a, &steps);
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    for (i, s) in steps.iter().enumerate() {
        let (r, adopted) = rust_answer(&writer, s, None);
        assert_eq!(python_says[i], r, "step {i}: {s}");
        // Python was asked to hold exactly the grant the session is told.
        assert_eq!(adopted.len(), 1);
        let body = &r["body"];
        assert_eq!(adopted[0].token, body["grant"].as_str().unwrap());
        assert_eq!(adopted[0].execution, body["execution"].as_str().unwrap());
        assert_eq!(
            adopted[0].participant,
            body["participant"].as_str().unwrap()
        );
        assert_eq!(
            adopted[0].host_defaulted,
            s["body"].get("host").is_none_or(Value::is_null)
        );
    }
    drop(writer);
    task.join();
    println!("{} steps equal", steps.len());
    same_rows(&a, &b);
    let chains: Value = serde_json::from_str(&side(&["verify", b.to_str().unwrap()])).unwrap();
    assert_eq!(chains["intact"], json!(true), "{chains}");
}

#[test]
fn what_the_job_forwards_writes_nothing() {
    let (base, ids) = seeded("forwarded");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let cases = vec![
        // read before the job
        (
            json!({"runtime": "LoadAgent0", "host": "hostA", "participant": "Helper"}),
            None,
            "asked",
        ),
        (json!({"runtime": "Claude", "host": "hostA"}), None, "asked"),
        (json!({"runtime": "", "host": "hostA"}), None, "asked"),
        (json!({"runtime": "LoadAgent0", "host": 7}), None, "asked"),
        (json!({"host": "hostA"}), None, "asked"),
        // decided in the job, before anything is written
        (
            json!({"runtime": "LoadAgent1", "host": "hostA"}),
            None,
            "a default with a runtime declared",
        ),
        (
            json!({"runtime": "LoadAgent8", "host": "hostA"}),
            None,
            "a default that has acted outside its sessions and its runs on this runtime",
        ),
        (
            json!({"runtime": "LoadAgent5", "host": "hostA"}),
            None,
            "a former default Participant alias",
        ),
        (
            json!({"runtime": "claude", "host": "hostA", "continues": s("ended_exe")}),
            None,
            "a renewal Python refuses",
        ),
        (
            json!({"runtime": "claude", "host": "hostA", "continues": s("load0_exe")}),
            None,
            "a renewal Python refuses",
        ),
        (
            json!({"runtime": "claude", "host": "hostA", "continues": "never-started"}),
            None,
            "a renewal Python refuses",
        ),
        // Python won't hold it: a live grant holds that execution, another corpus
        (
            json!({"runtime": "claude", "host": "hostA", "continues": s("claude_exe")}),
            Some(s("claude_exe")),
            "Python did not hold the grant",
        ),
        (
            json!({"runtime": "claude", "host": "hostA", "corpus": "/elsewhere"}),
            Some("/elsewhere".to_owned()),
            "Python did not hold the grant",
        ),
    ];
    let a = base.with_file_name("python");
    copy(&base, &a);
    let before = rows(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let mut steps = Vec::new();
    for (i, (body, refuse, why)) in cases.iter().enumerate() {
        let st = step(100 + i, body.clone());
        let (r, adopted) = rust_answer(&writer, &st, refuse.as_deref());
        let said = r["forwarded"]
            .as_str()
            .unwrap_or_else(|| panic!("case {i} was served: {r}"));
        assert!(said.contains(why), "case {i}: {said}");
        assert_eq!(adopted.len(), usize::from(refuse.is_some()), "case {i}");
        let mut st = st;
        if let Some(exe) = refuse.as_deref().filter(|r| !r.starts_with('/')) {
            st["held"] = json!([exe]);
        }
        steps.push(st);
    }
    drop(writer);
    task.join();
    assert_eq!(
        before,
        rows(&base),
        "nothing of a forwarded case is written"
    );
    // What Python answers each: a refusal for most, a new Participant for some.
    let python_says = python_answers(&a, &steps);
    let statuses: Vec<u64> = python_says
        .iter()
        .map(|p| p["status"].as_u64().unwrap())
        .collect();
    println!("Python answers the forwarded cases {statuses:?}");
    assert_eq!(
        statuses,
        [
            200, 400, 400, 200, 400, 200, 200, 400, 403, 403, 403, 403, 400
        ]
    );
}

#[test]
fn a_fresh_brain_s_first_session_creates_python_s_exact_participant() {
    let base = scratch("fresh-participant").join("base");
    mentis_record::Brain::create(&base).unwrap();
    mentis_install::initialize_new_brain(&base).unwrap();
    let (python_brain, rust_brain) = (base.with_file_name("python"), base.with_file_name("rust"));
    copy(&base, &python_brain);
    copy(&base, &rust_brain);
    let first = step(50, json!({"runtime": "codex", "host": "Fresh Host"}));
    let python_says = python_answers(&python_brain, std::slice::from_ref(&first));
    let (writer, task) = Writer::open(&rust_brain, WriterConfig::default()).unwrap();
    let (rust_says, adopted) = rust_answer(&writer, &first, None);
    drop(writer);
    task.join();

    assert_eq!(python_says[0], rust_says);
    assert_eq!(adopted.len(), 1);
    assert_eq!(rust_says["body"]["alias"], "@Codex-CLI-Fresh-Host");
    same_rows(&python_brain, &rust_brain);
    let chains: Value =
        serde_json::from_str(&side(&["verify", rust_brain.to_str().unwrap()])).unwrap();
    assert_eq!(chains["intact"], json!(true), "{chains}");
}

#[test]
fn sixteen_sessions_asking_at_once_are_each_granted_once() {
    let (base, _) = seeded("sixteen");
    let (a, b) = (base.with_file_name("python"), base.with_file_name("rust"));
    copy(&base, &a);
    copy(&base, &b);
    let steps: Vec<Value> = (0..16)
        .map(|i| step(200 + i, json!({"runtime": "LoadAgent0", "host": "hostA"})))
        .collect();
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let writer = Arc::new(writer);
    let threads: Vec<_> = steps
        .iter()
        .cloned()
        .map(|s| {
            let w = writer.clone();
            std::thread::spawn(move || rust_answer(&w, &s, None))
        })
        .collect();
    let rust_says: Vec<(Value, Vec<Adoption>)> =
        threads.into_iter().map(|t| t.join().unwrap()).collect();
    drop(writer);
    task.join();
    let python_says = python_answers(&a, &steps);
    let mut executions = std::collections::BTreeSet::new();
    for (i, ((r, adopted), p)) in rust_says.iter().zip(&python_says).enumerate() {
        assert_eq!(p, r, "session {i}");
        assert_eq!(adopted.len(), 1);
        executions.insert(r["body"]["execution"].as_str().unwrap().to_owned());
    }
    assert_eq!(executions.len(), 16, "sixteen executions");
    // The same acts, in whatever order the writer took them: every column but the order's own.
    let strip = |root: &Path| {
        let mut acts: Vec<Value> = rows(root)["operational"]
            .iter()
            .map(|r| {
                let mut v: Vec<Value> = serde_json::from_str(r).unwrap();
                v.remove(0);
                v.truncate(v.len() - 2);
                Value::Array(v)
            })
            .collect();
        acts.sort_by_key(Value::to_string);
        acts
    };
    assert_eq!(strip(&a), strip(&b));
    let chains: Value = serde_json::from_str(&side(&["verify", b.to_str().unwrap()])).unwrap();
    assert_eq!(chains["intact"], json!(true), "{chains}");
}

#[test]
fn work_assigned_to_a_default_is_granted_whatever_the_reference_index_says() {
    // D2: receiving work never makes a CLI Participant unbindable, so nothing here reads who
    // carries what -- a reference index behind the record changes no answer.
    let (base, ids) = seeded("index-behind");
    let lowered = python()
        .arg("-c")
        .arg(
            "import sqlite3, sys\nc = sqlite3.connect(sys.argv[1])\n\
              c.execute('UPDATE ref_index_mark SET op_seq = op_seq - 3')\nc.commit()",
        )
        .arg(base.join("corpus.db"))
        .output()
        .unwrap();
    assert!(
        lowered.status.success(),
        "{}",
        String::from_utf8_lossy(&lowered.stderr)
    );
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    for (n, runtime, key) in [(300, "LoadAgent2", "carries"), (301, "LoadAgent3", "away")] {
        let (got, adopted) = rust_answer(
            &writer,
            &step(n, json!({"runtime": runtime, "host": "hostA"})),
            None,
        );
        assert_eq!(got["status"], json!(200), "{got}");
        assert_eq!(got["body"]["participant"], ids[key], "{got}");
        assert_eq!(adopted.len(), 1);
    }
    drop(writer);
    task.join();
}
