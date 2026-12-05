//! Native resumption (`mentis_server::resumption`) against Python's
//! (`Conversations.claim_resumption`, `dispatch.resume_if_ready`): one script on two copies of one
//! seeded Brain, the same answer for every step and every row of every table the same, chain
//! hashes included. Then: what Rust leaves unread and says so, concurrent claims of one
//! completion, and the tenfold-history guard.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mentis_ops::window::Window;
use mentis_record::pyjson;
use mentis_record::write::{ActRecord, Writer, WriterConfig};
use mentis_server::{detached, resumption, turns};
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// The UI build the seed's form blocks are checked with.
fn dist() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"))
        .join("py-b8e324c")
        .join("apps")
        .join("fluid-web")
        .join("dist")
}

fn python() -> Command {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut c = Command::new(exe);
    c.current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("MENTIS_FLUID_DIST", dist());
    c
}

fn side(args: &[&str]) -> String {
    let script = repo_root().join("crates/mentis-server/tests/support/resumption_side.py");
    let done = python().arg(script).args(args).output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn grow_unrelated(root: &Path, count: usize) -> Value {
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
    serde_json::from_slice(&done.stdout).unwrap()
}

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("resumption-{name}-{}", std::process::id()));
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

/// The script: each step with the clock and the ids its writes take.
struct Script<'a> {
    ids: &'a Value,
    steps: Vec<Value>,
}

impl Script<'_> {
    fn id(&self, key: &str) -> String {
        self.ids[key]
            .as_str()
            .unwrap_or_else(|| panic!("the seed names {key}"))
            .to_owned()
    }

    fn push(&mut self, mut step: Value) -> String {
        let n = self.steps.len() + 1;
        step["at"] = json!(T0 + n as f64);
        step["ids"] = json!(
            (0..6)
                .map(|i| format!("opr-step{n:04}x{i}"))
                .collect::<Vec<_>>()
        );
        self.steps.push(step);
        format!("opr-step{n:04}x0")
    }

    /// `claim_resumption(parent, event={"kind": "child-ended", "expectation": ended})`.
    fn claim(&mut self, parent: &str, ended: &str) {
        let (parent, ended) = (self.id(parent), self.id(ended));
        self.push(json!({"op": "claim", "parent": parent,
            "event": {"kind": "child-ended", "expectation": ended}}));
    }

    fn after_run(&mut self, expectation: &str) {
        let expectation = self.id(expectation);
        self.push(json!({"op": "after_run", "expectation": expectation}));
    }

    /// `dispatch._reconcile_at_end` for the run `E-{key}` of this work.
    fn at_end(&mut self, key: &str) {
        let expectation = self.id(key);
        self.push(json!({"op": "at_end", "expectation": expectation,
            "execution": format!("E-{key}")}));
    }

    /// `completion.reconcile_held_by` for work whose run ended.
    fn held_by(&mut self, key: &str) {
        let expectation = self.id(key);
        self.push(json!({"op": "held_by", "expectation": expectation}));
    }

    /// `POST /api/detached/{op}/report` with this body.
    fn report(&mut self, operation: &str, body: Value) {
        self.push(json!({"op": "report", "operation": operation, "body": body}));
    }

    /// One act between two claims; answers its id.
    fn act(&mut self, actor: &str, act: &str, caused_by: &str, execution: Option<&str>) -> String {
        let record = json!({"actor": actor, "act": act, "conversation": self.id("c1"),
            "execution": execution, "runtime": execution.map(|_| "claude"),
            "caused_by": caused_by, "about": [], "detail": {"terminal": "reported_done"}});
        self.push(json!({"op": "act", "record": record}))
    }
}

fn steps(ids: &Value) -> Vec<Value> {
    let mut s = Script {
        ids,
        steps: Vec::new(),
    };
    let (coach, builder) = (s.id("coach"), s.id("builder"));
    // One child handed back: resumed once, not again while that resumption has not started,
    // not while its run is going, and not on results that run already had.
    s.claim("one", "one_c");
    s.claim("one", "one_c");
    let one = s.id("one");
    let again = s.act(&coach, "execution-started", &one, Some("E-one-again"));
    s.claim("one", "one_c");
    s.act(&coach, "result-returned", &again, Some("E-one-again"));
    s.claim("one", "one_c");
    // Two children: held while one runs, resumed when it ends.
    s.claim("two", "two_a");
    let run = s.id("two_b_run");
    s.act(&builder, "result-returned", &run, Some("E-two_b"));
    s.claim("two", "two_b");
    s.claim("unstarted", "unstarted_c");
    // Acted on alone, beside a runner.
    s.claim("alone", "alone_a");
    for (work, ended) in [
        ("met", "met_c"),
        ("live", "live_c"),
        ("parked", "parked_c"),
        ("bare", "bare"),
        ("failed", "failed_c"),
        ("refused", "refused_c"),
        ("recovered", "recovered_c"),
        ("interrupted", "interrupted_c"),
        ("moved", "moved_c"),
        ("file", "file_c"),
        ("cut", "cut_c"),
        ("halted", "halted_c"),
        ("asked", "asked_c"),
        ("answered", "answered_c"),
        ("withdrew", "withdrew_c"),
        ("formed", "formed_f_q0"),
        ("forming", "forming_f_q0"),
        ("permitted", "permitted_c"),
        ("kidform", "kidform_c"),
        ("worded", "worded_c"),
        ("aw_form", "aw_form_f_q0"),
        ("aw_form_open", "aw_form_f_q1"),
        ("long_0", "long_1"),
        ("input_words", "input_words_q"),
        ("input_read", "input_read_q"),
        ("aw_met", "aw_met_o"),
        ("aw_child", "aw_child_o"),
        ("aw_stop", "aw_stop_o"),
        ("aw_run", "aw_run_o"),
        ("aw_rec", "aw_rec_o"),
        ("aw_gone", "aw_gone_o"),
        ("ch_a", "ch_b"),
        ("aw_pause", "aw_pause_o"),
        ("told", "told_c"),
        ("told", "told_c"),
        ("early", "early"),
        ("going", "going_c"),
        ("gone", "gone_c"),
        ("cont_new", "cont_new_b"),
        ("input", "input_q"),
        ("input_open", "input_open_c"),
        ("helper", "helper"),
        ("helper", "helper"),
        ("helper_stopped", "helper_stopped"),
        // Not requests at all.
        ("one_run", "one_c"),
    ] {
        s.claim(work, ended);
    }
    s.push(json!({"op": "claim", "parent": "opr-nothing",
        "event": {"kind": "child-ended", "expectation": "opr-nothing"}}));
    // The end of a run asks: the work its request was raised under, itself, and what awaits it.
    s.after_run("ran_c");
    s.after_run("ran_c");
    // Awaited work whose run now ends, leaving it stopped: what waited on it resumes.
    let run = s.id("aw_run_o_run");
    s.act(&coach, "result-returned", &run, Some("E-aw_run_o"));
    s.after_run("aw_run_o");
    // A chain: the last one's run ends, so the one waiting on it resumes; the first still waits
    // on that one, which is now about to run.
    let run = s.id("ch_c_run");
    s.act(&coach, "result-returned", &run, Some("E-ch_c"));
    s.after_run("ch_c");
    s.claim("ch_a", "ch_b");
    // The live work's own run ends: what it was refused for stops applying.
    let run = s.id("live_run");
    s.act(&coach, "result-returned", &run, Some("E-live"));
    s.after_run("live");
    reports(&mut s);
    // A run's end reconciles the claim that run made: met; held by how it ended or by what is
    // still out; and nothing for another execution's claim, a claim short of met or no claim.
    // Asked twice, it writes once.
    for key in [
        "end_met",
        "end_met",
        "end_because",
        "end_failed",
        "end_failed",
        "end_pieces",
        "end_other",
        "end_partly",
        "end_none",
    ] {
        s.at_end(key);
    }
    // What a run's end was holding: met now; still held, said anew; other work awaiting it; not
    // after the work was resumed since; nothing held. Asked twice, it writes once.
    for key in [
        "held_c",
        "held_c",
        "held_out_a",
        "held_out_a",
        "held_aw_o",
        "held_since_c",
        "end_none",
    ] {
        s.held_by(key);
    }
    // Nothing waits on these.
    s.after_run("bare");
    s.push(json!({"op": "after_run", "expectation": "opr-nothing"}));
    s.steps
}

/// A detached helper's report: every refusal in Python's words with nothing written, the reply
/// and the verdict, the token spent, and what resumes.
fn reports(s: &mut Script<'_>) {
    let arm = s.id("report_arm");
    let good = |token: &str| {
        json!({"token": token, "result": "succeeded", "summary": "  deployed and healthy  ",
            "evidence": ["deploy.log", "commit abc123"]})
    };
    for operation in ["opr-nothing", "report_run"] {
        let operation = if operation == "opr-nothing" {
            operation.to_owned()
        } else {
            s.id(operation)
        };
        s.report(&operation, good("tok-report"));
    }
    s.report(&arm, good("tok-report-other"));
    s.report(&arm, json!({"result": "succeeded", "summary": "x"}));
    s.report(
        &arm,
        json!({"token": 7, "result": "succeeded", "summary": "x"}),
    );
    for body in [
        json!({"token": "tok-report", "summary": "x"}),
        json!({"token": "tok-report", "result": "done", "summary": "x"}),
        json!({"token": "tok-report", "result": ["succeeded"], "summary": "x"}),
        json!({"token": "tok-report", "result": "failed"}),
        json!({"token": "tok-report", "result": "failed", "summary": " \n "}),
        json!({"token": "tok-report", "result": "failed", "summary": 3}),
        json!({"token": "tok-report", "result": "failed", "summary": "x", "evidence": "log"}),
        json!({"token": "tok-report", "result": "failed", "summary": "x", "evidence": null}),
        json!({"token": "tok-report", "result": "failed", "summary": "x", "evidence": ["a", 1]}),
    ] {
        s.report(&arm, body);
    }
    s.report(&arm, good("tok-report"));
    // Spent, whatever the second report says.
    s.report(&arm, good("tok-report"));
    s.report(&arm, json!({"token": "tok-report", "result": "no"}));
    for (key, result) in [
        ("report_stopped", "rolled_back"),
        ("report_live", "unknown"),
        ("report_late", "failed"),
    ] {
        let arm = s.id(&format!("{key}_arm"));
        // No evidence at all.
        s.report(
            &arm,
            json!({"token": format!("tok-{key}"), "result": result, "summary": "said"}),
        );
    }
    // The end of the run that was still going finds the report that was waiting for it.
    let run = s.id("report_live_run");
    let coach = s.id("coach");
    s.act(&coach, "result-returned", &run, Some("E-report_live"));
    s.after_run("report_live");
}

fn py(v: &Value) -> pyjson::Py {
    pyjson::loads(&v.to_string()).unwrap()
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

fn rust_answer(writer: &Writer, root: &Path, s: &Value) -> Value {
    let at = s["at"].as_f64().unwrap();
    let mut ids: Vec<String> = s["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap().to_owned())
        .collect();
    match s["op"].as_str().unwrap() {
        "claim" => {
            let got = resumption::claim_once(
                writer,
                root,
                s["parent"].as_str().unwrap(),
                py(&s["event"]),
                at,
                ids.remove(0),
            )
            .expect("the claim's transaction");
            match got {
                Ok(act) => json!({"act": act}),
                Err(why) => json!({"unread": why}),
            }
        }
        "after_run" => {
            let after = resumption::after_run(
                writer,
                root,
                s["expectation"].as_str().unwrap(),
                &mut || at,
                &mut |_| ids.remove(0),
            )
            .expect("the run's end is read");
            assert!(after.unread.is_empty(), "left unread: {:?}", after.unread);
            json!({"resumed": after.resumed.iter().map(|(_, act)| act.clone()).collect::<Vec<_>>()})
        }
        "at_end" => {
            mentis_server::mars::completion::reconcile_at_end_with(
                writer,
                s["expectation"].as_str().unwrap().to_owned(),
                s["execution"].as_str().unwrap().to_owned(),
                at,
                move |_| ids.remove(0),
            )
            .expect("the run's claim is read");
            json!({"asked": true})
        }
        "held_by" => {
            let unread = mentis_server::mars::completion::reconcile_held_by_with(
                writer,
                s["expectation"].as_str().unwrap(),
                &mut || at,
                &mut |_| ids.remove(0),
            )
            .expect("what it was holding is read");
            assert!(unread.is_empty(), "{unread:?}");
            json!({"asked": true})
        }
        "report" => {
            let (root, operation, body) = (
                root.to_path_buf(),
                s["operation"].as_str().unwrap().to_owned(),
                py(&s["body"]),
            );
            let window = Arc::new(Window::new(&root, &dist()));
            let bundle = window.bundle().expect("the render bundle");
            let done = writer.run(move |tx| {
                let mut next = |_: &str| ids.remove(0);
                let token = || None;
                let mut world = turns::World {
                    now: at,
                    new_id: &mut next,
                    window: &window,
                    bundle: &bundle,
                    report_at: None,
                    token: &token,
                    offers: None,
                    exact: None,
                    job_nodes: None,
                };
                detached::report(tx, &root, &operation, &body, &mut world)
            });
            let done = done.expect("the report is answered");
            let body: Value = serde_json::from_str(&done.answer.body.dumps()).unwrap();
            // What the door starts is what Python hands `_resume`: the resumed work, by its act.
            assert_eq!(
                done.dispatch.as_ref().and_then(|d| d.resumed_from.clone()),
                body["resumed"].as_str().map(str::to_owned),
                "{body}"
            );
            json!({"status": done.answer.status, "body": body})
        }
        "act" => {
            let r = &s["record"];
            let done = writer
                .append_act(ActRecord {
                    id: ids.remove(0),
                    at,
                    actor: text(&r["actor"]).unwrap(),
                    act: text(&r["act"]).unwrap(),
                    conversation: text(&r["conversation"]),
                    turn: None,
                    execution: text(&r["execution"]),
                    runtime: text(&r["runtime"]),
                    because: None,
                    caused_by: text(&r["caused_by"]),
                    about: Some(py(&r["about"])),
                    detail: Some(py(&r["detail"])),
                })
                .expect("the act is appended");
            json!({"act": done.id})
        }
        other => panic!("no such step: {other}"),
    }
}

const ROWS: &str = r#"
import sqlite3, sys, json
c = sqlite3.connect(sys.argv[1])
out = {}
def enc(x): return {'$bytes': x.hex()} if isinstance(x, bytes) else str(x)
for (t,) in c.execute("SELECT name FROM sqlite_master WHERE type='table'"):
    out[t] = sorted(json.dumps(list(r), default=enc) for r in c.execute(f'SELECT * FROM "{t}"'))
print(json.dumps(out))
"#;

/// Every row of every table.
fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let out = python()
        .arg("-c")
        .arg(ROWS)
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
        let only = |one: &[String], other: &[String]| {
            one.iter()
                .filter(|row| !other.contains(row))
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
        };
        if p != r {
            println!("{t} only Python: {:#?}", only(p, r));
            println!("{t} only Rust: {:#?}", only(r, p));
        }
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {t} row, column for column");
        }
        assert_eq!(p.len(), r.len(), "the same number of {t} rows");
    }
}

fn resumed(root: &Path) -> usize {
    rows(root)["operational"]
        .iter()
        .filter(|row| row.contains("\"work-resumed\""))
        .count()
}

#[test]
fn rust_resumes_work_as_python_does() {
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
    let name = |id: &str| {
        ids.as_object()
            .unwrap()
            .iter()
            .find(|(_, v)| v.as_str() == Some(id))
            .map_or(id.to_owned(), |(k, _)| k.clone())
    };
    let (mut made, mut not) = (0, 0);
    let mut differ = Vec::new();
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        let s = &steps[i];
        let what = s["parent"]
            .as_str()
            .or(s["expectation"].as_str())
            .unwrap_or("");
        println!("step {i} {} {}: python {p} rust {r}", s["op"], name(what));
        if p != r {
            differ.push(format!(
                "step {i} {} {}: python {p} rust {r}",
                s["op"],
                name(what)
            ));
        }
        match s["op"].as_str().unwrap() {
            "claim" if p["act"].is_null() => not += 1,
            "claim" => made += 1,
            "after_run" => made += p["resumed"].as_array().map_or(0, Vec::len),
            _ => {}
        }
    }
    assert!(
        differ.is_empty(),
        "the two sides answer alike:\n{}",
        differ.join("\n")
    );
    assert_eq!(python_says.len(), rust_says.len());
    println!("{made} resumptions recorded, {not} claims that recorded nothing");
    assert!(made >= 20 && not >= 20, "the script covers both answers");
    same_rows(&a, &b);
    same_words(&a, &b);
}

/// A run's end resuming managed work whose words may not be carried: Python's `_resume` raises
/// out of `resume_if_ready` (`resume_dispatch` reads `request_words`), so the claim stands, that
/// work is not dispatched and nothing after it is asked. Rust says the same, with the same rows.
#[test]
fn a_resumption_whose_words_may_not_be_carried_is_not_dispatched() {
    let root = scratch("raising").join("base");
    let made = python()
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let ids: Value =
        serde_json::from_str(&side(&["seed-raising", root.to_str().unwrap()])).unwrap();
    let (a, b) = (root.with_file_name("python"), root.with_file_name("rust"));
    copy(&root, &a);
    copy(&root, &b);
    let step = json!({"op": "after_run_raising", "expectation": ids["raising_c"],
                      "at": T0 + 5000.0,
                      "ids": (0..20).map(|i| format!("opr-raise{i:07}")).collect::<Vec<_>>()});
    let file = root.with_file_name("steps.json");
    std::fs::write(&file, json!([step]).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    assert_eq!(
        python_says[0],
        json!({"raised": "the managed request snapshot is inconsistent", "kind": "Refused"}),
    );
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let mut ids_left: Vec<String> = step["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap().to_owned())
        .collect();
    let after = resumption::after_run(
        &writer,
        &b,
        ids["raising_c"].as_str().unwrap(),
        &mut || T0 + 5000.0,
        &mut |_| ids_left.remove(0),
    )
    .expect("the run's end is read");
    drop(writer);
    task.join();
    assert!(after.resumed.is_empty() && after.unread.is_empty(), "{after:?}");
    let (work, _, why) = after.raised.expect("the resumption raised");
    assert_eq!(work, ids["raising"].as_str().unwrap());
    assert_eq!(why, "the managed request snapshot is inconsistent");
    same_rows(&a, &b);
}

/// A detached helper's report on work whose waiting follow-up is a managed request that may no
/// longer be carried (its frozen context changed): Python commits the report and the claim, then
/// `_resume` raises reading the follow-up's words, so the route answers 400 `{error, kind}`, the
/// report and the claim stand and no run starts. Rust answers the same, starts nothing, and
/// leaves the same rows (m3close verification F1).
#[test]
fn a_detached_report_whose_resumption_may_not_be_carried_starts_nothing() {
    let root = scratch("report-raising").join("base");
    let made = python()
        .arg("-c")
        .arg("import sys
from mentis.api import create_corpus
create_corpus(sys.argv[1]).close()")
        .arg(&root)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let ids: Value =
        serde_json::from_str(&side(&["seed-raising", root.to_str().unwrap()])).unwrap();
    let (a, b) = (root.with_file_name("python"), root.with_file_name("rust"));
    copy(&root, &a);
    copy(&root, &b);
    let body = json!({"token": "tok-report_raising", "result": "succeeded",
                      "summary": "deployed", "evidence": ["deploy.log"]});
    let step = json!({"op": "report_raising", "operation": ids["report_raising_arm"],
                      "body": body, "at": T0 + 5000.0,
                      "ids": (0..20).map(|i| format!("opr-rrais{i:07}")).collect::<Vec<_>>()});
    let file = root.with_file_name("steps.json");
    std::fs::write(&file, json!([step]).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    assert_eq!(
        python_says[0],
        json!({"status": 400, "body": {"error": "the managed request snapshot is inconsistent",
                                       "kind": "Refused"}}),
    );
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let mut as_rust = step.clone();
    as_rust["op"] = json!("report");
    // `rust_answer` also holds that what the door starts is what the answer says resumed: none.
    let rust_says = rust_answer(&writer, &b, &as_rust);
    drop(writer);
    task.join();
    assert_eq!(rust_says, python_says[0]);
    // The claim stands on both sides (and the report with it): the rows are the same.
    assert_eq!(resumed(&b), resumed(&root) + 1);
    same_rows(&a, &b);
}

/// Every branch of the words, over acts built by hand on real records: the owner's follow-ups
/// with what they reply to, each way a child, a decision, an input and awaited work can stand.
#[test]
fn every_wording_of_a_resumption_is_pythons() {
    let root = scratch("wording").join("base");
    let made = python()
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    side(&["wording", root.to_str().unwrap()]);
    let said = same_words(&root, &root);
    let said = said + &same_posts(&root);
    for phrase in [
        "the owner's follow-up #",
        "IN REPLY TO",
        "the work it belongs to:",
        "it recorded and answered no request.",
        "delegated by @Agent",
        "returned INCOMPLETE: uncommitted changes in /w/two (at least 1 files)",
        "returned UNVERIFIED",
        "sent work to the background",
        "blocked: nothing else could take it",
        "answered in their own words (reply ent-r2); read it",
        "withdrawn: no reason given",
        "withdrew it, saying",
        "answered it with a question",
        "not yet interpreted",
        "read against an earlier wording",
        ", changed to blue",
        "could not be read (not read here)",
        "it was WITHDRAWN, not finished",
        "it STOPPED without being finished",
        "delegated work that PAUSED",
        "not claimed met",
        "returned artifact(s) not available",
        "POSTS YOUR WORK ANSWERS TO",
        "(the original request)",
        "referenced for the work above yours",
        "in \"Elsewhere\"",
        "edited since it was posted",
        "DELETED since it was referenced",
        "NOT AVAILABLE, the record does not hold it",
        "ARTIFACTS YOU MAY READ",
        "notes.md (claimed text/markdown, 7 bytes, held)",
        "held-but-missing",
        "(no name given)",
    ] {
        assert!(said.contains(phrase), "the seed words {phrase:?}:\n{said}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// What every request's run is told of the post it replies to and of the posts it answers to.
fn same_posts(root: &Path) -> String {
    let python: Vec<Value> =
        serde_json::from_str(&side(&["posts", root.to_str().unwrap()])).unwrap();
    let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
    let mut said = String::new();
    for row in &python {
        let request = text(&row["request"]).unwrap();
        let (replying, posts) = resumption::told_posts(&writer, root, &request)
            .unwrap()
            .unwrap_or_else(|why| panic!("{request}: {why}"));
        assert_eq!(replying, row["replying"].as_str().unwrap(), "{request} replies to");
        // Python's lines open with two empty ones and a rule, as the note does.
        assert_eq!(posts, row["posts"].as_str().unwrap(), "{request} answers to");
        said.push_str(&replying);
        said.push_str(&posts);
        // Every request's artifact offer matches Python byte for byte, including requests that
        // wait on other work (`awaited_returns`).
        let offer = resumption::told_offer(&writer, root, &request, Vec::new())
            .unwrap()
            .unwrap_or_else(|why| panic!("{request} offer forwarded: {why}"));
        assert_eq!(offer, row["offer"].as_str().unwrap(), "{request} may read");
        said.push_str(&offer);
    }
    drop(writer);
    task.join();
    said
}

/// WHAT EACH RESUMED RUN IS TOLD (`resume_dispatch`'s words), for every resumption the script
/// recorded, over the two Brains the rows of which are the same.
fn same_words(python_root: &Path, rust_root: &Path) -> String {
    let python: Vec<Value> =
        serde_json::from_str(&side(&["words", python_root.to_str().unwrap()])).unwrap();
    let (writer, task) = Writer::open(rust_root, WriterConfig::default()).unwrap();
    let (mut equal, mut unread, mut differ) = (0, Vec::new(), Vec::new());
    for row in &python {
        let (act, parent) = (text(&row["act"]).unwrap(), text(&row["parent"]).unwrap());
        let (Some(expected), Some(because)) = (row["work"].as_str(), row["because"].as_str())
        else {
            continue;
        };
        match resumption::told(&writer, rust_root, &parent, &act).unwrap() {
            Ok(told) if told.work == expected && told.because == because => equal += 1,
            Ok(told) => differ.push(format!(
                "{act} of {parent}\n--- python\n{because}\n{expected}\n--- rust\n{}\n{}",
                told.because, told.work
            )),
            Err(why) => unread.push(format!("{act} of {parent}: {why}")),
        }
    }
    drop(writer);
    task.join();
    let said: String = python
        .iter()
        .filter_map(|row| row["work"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for phrase in [
        "follow-up",
        "IN REPLY TO",
        "returned artifacts",
        "Detached operation",
        "still open",
        "every question is closed",
        "input ",
        "other work you were waiting on",
        "could not act on your question",
        "returned INCOMPLETE",
        "- decision ",
    ] {
        println!("{phrase:?}: {}", said.matches(phrase).count());
    }
    println!(
        "{} resumptions worded: {equal} equal, {} unread",
        python.len(),
        unread.len()
    );
    for line in &unread {
        println!("unread: {line}");
    }
    assert!(
        differ.is_empty(),
        "{} resumption(s) worded differently:\n{}",
        differ.len(),
        differ.join("\n\n")
    );
    assert!(equal >= 20, "the script words resumptions: {equal}");
    assert!(unread.is_empty(), "every resumption is worded natively: {unread:?}");
    said
}

/// An input whose set holds a pending proposal about a field of its form is Python's to hand over
/// (`accounting` reads the form's block): nothing is written by the claim, and the end of a run
/// says so in the record.
#[test]
fn what_rust_does_not_read_it_says() {
    let (base, ids) = seeded("unread");
    // The input whose set holds a pending proposal about a field of its form.
    let s = |k: &str| {
        let k = k.replace("input_words", "input_pending");
        ids[k.as_str()].as_str().unwrap().to_owned()
    };
    let seeded_resumptions = resumed(&base);
    let before = rows(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let event = py(&json!({"kind": "own-run-ended", "expectation": s("input_words")}));
    let got = resumption::claim_once(&writer, &base, &s("input_words"), event, T0, "opr-x".into())
        .unwrap();
    assert!(got.is_err(), "left to Python: {got:?}");
    drop(writer);
    task.join();
    assert_eq!(before, rows(&base), "a claim left unread writes nothing");

    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let mut n = 0;
    let after = resumption::after_run(&writer, &base, &s("input_words"), &mut || T0, &mut |_| {
        n += 1;
        format!("opr-unread-{n}")
    })
    .unwrap();
    drop(writer);
    task.join();
    assert!(after.resumed.is_empty());
    assert_eq!(after.unread.len(), 1, "{after:?}");
    assert_eq!(after.unread[0].0, s("input_words"));
    let noticed: Vec<String> = rows(&base)["operational"]
        .iter()
        .filter(|row| row.contains("\"problem-noticed\""))
        .cloned()
        .collect();
    assert_eq!(noticed.len(), 1, "said once in the record: {noticed:?}");
    assert!(noticed[0].contains(&s("input_words")));
    assert_eq!(resumed(&base), seeded_resumptions, "nothing resumed");
}

/// Two children finishing at the same moment: exactly one writes the act, the others find it.
#[test]
fn concurrent_claims_of_one_completion_resume_once() {
    let (base, ids) = seeded("concurrent");
    let (parent, child) = (
        ids["one"].as_str().unwrap().to_owned(),
        ids["one_c"].as_str().unwrap().to_owned(),
    );
    let seeded_resumptions = resumed(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let handles: Vec<_> = (0..16)
        .map(|n| {
            let (writer, root, parent, child) =
                (writer.clone(), base.clone(), parent.clone(), child.clone());
            std::thread::spawn(move || {
                let event = py(&json!({"kind": "child-ended", "expectation": child}));
                resumption::claim_once(&writer, &root, &parent, event, T0, format!("opr-conc-{n}"))
                    .unwrap()
                    .unwrap()
            })
        })
        .collect();
    let made: Vec<String> = handles
        .into_iter()
        .filter_map(|h| h.join().unwrap())
        .collect();
    drop(writer);
    task.join();
    assert_eq!(made.len(), 1, "one claim wrote it: {made:?}");
    assert_eq!(resumed(&base), seeded_resumptions + 1);
}

#[test]
fn resumption_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("tenfold");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (small_root, large_root) = (base.with_file_name("small"), base.with_file_name("large"));
    copy(&base, &small_root);
    copy(&base, &large_root);
    // A resumption that reads the most (awaited work that paused), a child's form, claims that
    // record nothing, and the end of a run.
    let run = |root: &Path| {
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let mut said = Vec::new();
        for (n, work) in ["aw_pause", "kidform", "aw_run", "ch_a"]
            .into_iter()
            .enumerate()
        {
            let event = py(&json!({"kind": "child-ended", "expectation": s(work)}));
            let got =
                resumption::claim_once(&writer, root, &s(work), event, T0, format!("opr-cost-{n}"));
            said.push(json!(got.unwrap().unwrap()));
        }
        let mut n = 0;
        let after = resumption::after_run(&writer, root, &s("ran_c"), &mut || T0, &mut |_| {
            n += 1;
            format!("opr-cost-after-{n}")
        })
        .unwrap();
        said.push(json!(after.resumed));
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (said, elapsed)
    };
    let (before, small) = run(&small_root);
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(
        after, before,
        "unrelated history cannot change what resumes"
    );
    eprintln!(
        "resumption over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

/// A DEPENDENCY CHANGING WITHOUT A RUN ENDING (native only: `resumption::after_change`): work
/// that awaited a request claimed met outside any run resumes once, said as a change; asked again
/// it writes nothing (the act is the guard, never a poll); work whose awaited request still has a
/// run going stays suspended and nothing is written for it.
#[test]
fn a_dependency_changing_outside_a_run_resumes_what_waited_once() {
    let (base, ids) = seeded("changed");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let id = |k: &str| ids[k].as_str().unwrap().to_owned();
    let mut n = 0;
    let mut fresh = |_: &str| {
        n += 1;
        format!("opr-changed{n:04}")
    };
    let change = resumption::Change::ClaimReconciled;
    let first = resumption::after_change(&writer, &base, &id("aw_met_o"), change, &mut || T0, &mut fresh)
        .expect("read");
    assert!(first.unread.is_empty(), "{:?}", first.unread);
    let woke: Vec<&String> = first.resumed.iter().map(|(w, _)| w).collect();
    assert!(woke.contains(&&id("aw_met")), "the waiter resumes: {first:?}");
    let again = resumption::after_change(&writer, &base, &id("aw_met_o"), change, &mut || T0 + 1.0, &mut fresh)
        .expect("read");
    assert!(
        !again.resumed.iter().any(|(w, _)| *w == id("aw_met")),
        "asked again, nothing more is written for it: {again:?}"
    );
    let still = resumption::after_change(&writer, &base, &id("aw_run_o"), resumption::Change::OwnerStopped, &mut || T0 + 2.0, &mut fresh)
        .expect("read");
    assert!(
        !still.resumed.iter().any(|(w, _)| *w == id("aw_run")),
        "what still has a run going keeps its waiter suspended: {still:?}"
    );
    drop(writer);
    task.join();
    // The resumption names the change, so the record says why it woke without a run's end.
    let act = &first.resumed.iter().find(|(w, _)| *w == id("aw_met")).unwrap().1;
    let conn = rusqlite_free_read(&base, act);
    assert!(conn.contains("awaited-changed") && conn.contains("claim-reconciled"), "{conn}");
}

/// THE OWNER STOPPING AWAITED WORK RELEASES WHAT WAITED ON IT (native only, e2e S2b on TEST
/// 20261203-fee329f): the awaited request has its own question open, so it never reads as ended;
/// before the stop the waiter stays suspended, the owner's stop resumes it once, said as the
/// change `owner-stopped`, and asked again nothing more is written.
#[test]
fn the_owner_stopping_awaited_work_resumes_what_waited_once() {
    let (base, ids) = seeded("parked_awaited");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let id = |k: &str| ids[k].as_str().unwrap().to_owned();
    let mut n = 0;
    let mut fresh = |_: &str| {
        n += 1;
        format!("opr-parkaw{n:04}")
    };
    let change = resumption::Change::OwnerStopped;
    let before = resumption::after_change(&writer, &base, &id("aw_park_o"), change, &mut || T0, &mut fresh)
        .expect("read");
    assert!(
        !before.resumed.iter().any(|(w, _)| *w == id("aw_park")),
        "not stopped yet, its open question keeps the waiter suspended: {before:?}"
    );
    let stopped = mentis_server::mars::stop::NativeOwnerStop {
        writer: writer.clone(),
        control: mentis_server::mars::control::Control::default(),
        root: base.clone(),
        request: id("aw_park_o"),
        at: T0 + 1.0,
        because: "e2e: not wanted".into(),
        new_id: Box::new(|prefix| format!("{prefix}-parkaw-{}", uuid_like())),
    }
    .commit()
    .expect("the owner's stop");
    assert!(!stopped.parked.is_empty());
    let first = resumption::after_change(&writer, &base, &id("aw_park_o"), change, &mut || T0 + 2.0, &mut fresh)
        .expect("read");
    assert!(first.unread.is_empty(), "{:?}", first.unread);
    let act = first
        .resumed
        .iter()
        .find(|(w, _)| *w == id("aw_park"))
        .unwrap_or_else(|| panic!("the waiter resumes: {first:?}"))
        .1
        .clone();
    let again = resumption::after_change(&writer, &base, &id("aw_park_o"), change, &mut || T0 + 3.0, &mut fresh)
        .expect("read");
    assert!(
        !again.resumed.iter().any(|(w, _)| *w == id("aw_park")),
        "asked again, nothing more is written for it: {again:?}"
    );
    drop(writer);
    task.join();
    let conn = rusqlite_free_read(&base, &act);
    assert!(conn.contains("awaited-changed") && conn.contains("owner-stopped"), "{conn}");
}

/// The same stop as the waiter's other readers see it (native `outstanding`: restart, standing,
/// contracts, the liveness pass): restarting the waiter is refused while it waits on the awaited
/// work, and accepted once the owner has stopped that work.
#[test]
fn work_waiting_only_on_stopped_work_may_be_restarted() {
    let (base, ids) = seeded("parked_restart");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let id = |k: &str| ids[k].as_str().unwrap().to_owned();
    let restart = json!({"action": "restart", "because": "e2e: what it waited on was stopped"});
    let fresh = || -> Box<dyn FnMut(&str) -> String + Send> {
        Box::new(|prefix| format!("{prefix}-parkrs-{}", uuid_like()))
    };
    let refused = mentis_server::dependency::owner_coordinate(&writer, &base, id("aw_park"), &restart, T0, fresh())
        .expect("read");
    let Err((status, why)) = refused else {
        panic!("it still waits on aw_park_o, so a restart is refused");
    };
    assert_eq!(status, 409, "{why}");
    assert!(why.to_string().contains("still waits on"), "{why}");
    mentis_server::mars::stop::NativeOwnerStop {
        writer: writer.clone(),
        control: mentis_server::mars::control::Control::default(),
        root: base.clone(),
        request: id("aw_park_o"),
        at: T0 + 1.0,
        because: "e2e: not wanted".into(),
        new_id: fresh(),
    }
    .commit()
    .expect("the owner's stop");
    let done = mentis_server::dependency::owner_coordinate(&writer, &base, id("aw_park"), &restart, T0 + 2.0, fresh())
        .expect("read");
    if let Err((status, why)) = &done {
        panic!("restart once what it waited on is stopped: {status} {why}");
    }
    drop(writer);
    task.join();
}

/// rev2 F1: the owner stops the PARENT of awaited work. The stop holds the child too, so the
/// owner-stop route asks after every request the stop holds (`OwnerStopped::held`), as
/// front/dispatch.rs does: the waiter outside the stopped work resumes once; a waiter under the
/// stopped work stays held.
#[test]
fn the_owner_stopping_the_parent_of_awaited_work_resumes_what_waited_once() {
    let (base, ids) = seeded("parent_stop");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let id = |k: &str| ids[k].as_str().unwrap().to_owned();
    let mut n = 0;
    let mut fresh = |_: &str| {
        n += 1;
        format!("opr-pstop{n:04}")
    };
    let change = resumption::Change::OwnerStopped;
    let stopped = mentis_server::mars::stop::NativeOwnerStop {
        writer: writer.clone(),
        control: mentis_server::mars::control::Control::default(),
        root: base.clone(),
        request: id("aw_pk2_p"),
        at: T0 + 1.0,
        because: "e2e: the parent is not wanted".into(),
        new_id: Box::new(|prefix| format!("{prefix}-pstop-{}", uuid_like())),
    }
    .commit()
    .expect("the owner's stop");
    assert_eq!(stopped.held.len(), stopped.requests_held, "{stopped:?}");
    assert_eq!(stopped.held.first(), Some(&id("aw_pk2_p")), "{stopped:?}");
    assert!(stopped.held.contains(&id("aw_pk2_c")), "the stop holds the awaited child: {stopped:?}");
    let mut resumed = Vec::new();
    for request in &stopped.held {
        let after = resumption::after_change(&writer, &base, request, change, &mut || T0 + 2.0, &mut fresh)
            .expect("read");
        assert!(after.unread.is_empty() && after.raised.is_none(), "{after:?}");
        resumed.extend(after.resumed);
    }
    let waiter: Vec<_> = resumed.iter().filter(|(w, _)| *w == id("aw_pk2")).collect();
    assert_eq!(waiter.len(), 1, "the waiter outside the stopped work resumes once: {resumed:?}");
    assert!(
        !resumed.iter().any(|(w, _)| stopped.held.contains(w)),
        "nothing under the stopped work resumes: {resumed:?}"
    );
    // Asked again (another stop of the same parent, a repeated event), nothing more is written.
    let again = resumption::after_change(&writer, &base, &id("aw_pk2_c"), change, &mut || T0 + 3.0, &mut fresh)
        .expect("read");
    assert!(!again.resumed.iter().any(|(w, _)| *w == id("aw_pk2")), "{again:?}");
    drop(writer);
    task.join();
}

fn uuid_like() -> String {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    format!("{:04}", N.fetch_add(1, Ordering::Relaxed))
}

/// The detail of one act, read with the oracle (as [`rows`] reads the corpus).
fn rusqlite_free_read(root: &Path, act: &str) -> String {
    let done = python()
        .arg("-c")
        .arg("import sys,sqlite3
r=sqlite3.connect(sys.argv[1]).execute('select detail from operational where id=?',(sys.argv[2],)).fetchone()
print(r[0] if r else '')")
        .arg(root.join("corpus.db"))
        .arg(act)
        .output()
        .unwrap();
    String::from_utf8_lossy(&done.stdout).into_owned()
}
