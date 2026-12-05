//! The walks Rust once capped (`MOST_WALKED`, 200, 512), seeded longer than any cap and answered
//! as Python answers them: the stop walk over a wait chain and a continuation line
//! (`Conversations._stop_walk`, `_continuation_line`), the lineage a delegated run is told
//! (`dispatch.referenced_posts`), a Turn's whole line of versions (`versions.line_deletion`), and
//! `await_work`'s cycle walk. Each runs on two copies of one seeded Brain: the same answer, every
//! row of every table the same. Then the tenfold-history guard: unrelated history does not change
//! what the walk answers, nor make it slower than the guard allows.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mentis_ops::window::Window;
use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::artifacts::Grant;
use mentis_server::leases::Answer;
use mentis_server::resumption;
use mentis_server::turns::{self, World};
use serde_json::{Value, json};

/// Past `MOST_WALKED` (5 000), the largest of the caps this replaces.
const PAST_THE_WALK: usize = 5_100;
/// Past the lineage cap (200) and the cycle walk's (200).
const PAST_200: usize = 260;
/// Past the version-line cap (512).
const PAST_512: usize = 600;
const T0: f64 = 1_795_000_100.5;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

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

/// One of the Python sides, by its file in `tests/support`; answers its stdout.
fn side(script: &str, args: &[&str]) -> String {
    let script = repo_root().join("crates/mentis-server/tests/support").join(script);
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
        .join(format!("long-walks-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A new Brain holding one shape, `n` long; its ids.
fn seeded(shape: &str, n: usize) -> (PathBuf, Value) {
    let root = scratch(shape).join("base");
    let made = python()
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let said = side(
        "long_walks_side.py",
        &["seed", root.to_str().unwrap(), shape, &n.to_string()],
    );
    (root, serde_json::from_str(&said).unwrap())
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

/// `base`'s copies, beside it, by name.
fn copies(base: &Path, names: &[&str]) -> Vec<PathBuf> {
    names
        .iter()
        .map(|name| {
            let to = base.with_file_name(name);
            copy(base, &to);
            to
        })
        .collect()
}

fn grow_unrelated(root: &Path, count: usize) {
    let grown: Value = serde_json::from_str(&side(
        "object_reads_side.py",
        &["grow-unrelated", root.to_str().unwrap(), &count.to_string()],
    ))
    .unwrap();
    assert_eq!(grown["turns"], count);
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

fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let out = python()
        .arg("-c")
        .arg(ROWS)
        .arg(root.join("corpus.db"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Every row of every table the same, column for column.
fn same_rows(a: &Path, b: &Path) {
    let (pr, rr) = (rows(a), rows(b));
    assert_eq!(pr.keys().collect::<Vec<_>>(), rr.keys().collect::<Vec<_>>());
    for (t, p) in &pr {
        let r = &rr[t];
        if p != r {
            let only = |one: &[String], other: &[String]| {
                one.iter()
                    .filter(|row| !other.contains(row))
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
            };
            panic!(
                "{t} differs\nonly Python: {:#?}\nonly Rust: {:#?}",
                only(p, r),
                only(r, p)
            );
        }
    }
}

/// The tenfold-history guard: the same answer over 2 000 unrelated Turns, and no more than ten
/// times slower (or 50 ms).
fn tenfold<F: Fn(&Path) -> Value>(base: &Path, what: &str, run: F) {
    let [small, large] = copies(base, &["tenfold-small", "tenfold-large"])
        .try_into()
        .unwrap();
    let timed = |root: &Path| {
        let started = Instant::now();
        let said = run(root);
        (said, started.elapsed())
    };
    let (before, small_took) = timed(&small);
    grow_unrelated(&large, 2_000);
    let (after, large_took) = timed(&large);
    assert_eq!(after, before, "unrelated history cannot change {what}");
    eprintln!("{what} over +2000 unrelated Turns: {small_took:?} -> {large_took:?}");
    assert!(
        large_took <= small_took.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard for {what}: {small_took:?} -> {large_took:?}"
    );
}

/// `cv.claim_resumption(parent, event)` on both sides: (Python's answer, Rust's).
fn claim_on_both(base: &Path, parent: &str, event: Value) -> (Value, Value) {
    let [py_root, rs_root] = copies(base, &["python", "rust"]).try_into().unwrap();
    let ids = ["opr-walk-claim0", "opr-walk-claim1"];
    let steps = json!([{"op": "claim", "parent": parent, "event": event, "at": T0, "ids": ids}]);
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, steps.to_string()).unwrap();
    let python_says: Vec<Value> = serde_json::from_str(&side(
        "resumption_side.py",
        &["run", py_root.to_str().unwrap(), file.to_str().unwrap()],
    ))
    .unwrap();
    let rust_says = claim(&rs_root, parent, &event);
    same_rows(&py_root, &rs_root);
    (python_says[0].clone(), rust_says)
}

fn claim(root: &Path, parent: &str, event: &Value) -> Value {
    let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
    let event = pyjson::loads(&event.to_string()).unwrap();
    let got = resumption::claim_once(&writer, root, parent, event, T0, "opr-walk-claim0".into())
        .expect("the claim's transaction");
    drop(writer);
    task.join();
    match got {
        Ok(act) => json!({"act": act}),
        Err(why) => json!({"unread": why}),
    }
}

/// A wait chain past every cap, each request's run ended: the first resumes when the second's
/// end is told, because the whole chain below it has stopped.
#[test]
fn a_stop_walk_past_any_cap_answers_as_python_does() {
    let (base, ids) = seeded("stop-chain", PAST_THE_WALK);
    let (parent, ended) = (ids["sw_0"].as_str().unwrap(), ids["sw_1"].as_str().unwrap());
    let event = json!({"kind": "awaited-run-ended", "expectation": ended});
    let (python_says, rust_says) = claim_on_both(&base, parent, event.clone());
    assert_eq!(rust_says, python_says);
    assert_eq!(python_says["act"], "opr-walk-claim0", "it resumed: {python_says}");
    tenfold(&base, "a stop walk", |root| claim(root, parent, &event));
}

/// A request continued past every cap, every continuation ended and claimed met: the work
/// waiting on it resumes, because its whole line has stopped.
#[test]
fn a_continuation_line_past_any_cap_answers_as_python_does() {
    let (base, ids) = seeded("cont-line", PAST_THE_WALK);
    let (parent, ended) = (ids["clw"].as_str().unwrap(), ids["cl"].as_str().unwrap());
    let event = json!({"kind": "awaited-run-ended", "expectation": ended});
    let (python_says, rust_says) = claim_on_both(&base, parent, event.clone());
    assert_eq!(rust_says, python_says);
    assert_eq!(python_says["act"], "opr-walk-claim0", "it resumed: {python_says}");
    tenfold(&base, "a continuation line", |root| claim(root, parent, &event));
}

/// What a run delegated past every cap is told of the posts its work answers to: the original
/// request and every tenth level's referenced post, as Python tells it.
#[test]
fn a_lineage_past_any_cap_is_told_as_python_tells_it() {
    let (base, ids) = seeded("lineage", PAST_200);
    let deepest = format!("ln_{PAST_200}");
    let requests: Vec<String> = [deepest.as_str(), "ln_130", "ln_1", "ln_0"]
        .iter()
        .map(|k| ids[*k].as_str().unwrap().to_owned())
        .collect();
    let mut args = vec!["posts", base.to_str().unwrap()];
    args.extend(requests.iter().map(String::as_str));
    let python: Vec<Value> = serde_json::from_str(&side("long_walks_side.py", &args)).unwrap();
    let told = |root: &Path, request: &str| {
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let (_, posts) = resumption::told_posts(&writer, root, request)
            .unwrap()
            .unwrap_or_else(|why| panic!("{request}: {why}"));
        drop(writer);
        task.join();
        posts
    };
    for row in &python {
        let request = row["request"].as_str().unwrap();
        assert_eq!(told(&base, request), row["posts"].as_str().unwrap(), "{request}");
    }
    let deepest = &python[0]["posts"].as_str().unwrap();
    assert!(deepest.contains("(the original request)"), "{deepest}");
    assert_eq!(
        deepest.matches("referenced for the work above yours").count(),
        PAST_200 / 10 - 1,
        "every tenth level's post above the deepest: {deepest}"
    );
    let request = requests[0].clone();
    tenfold(&base, "a lineage", |root| json!(told(root, &request)));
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
        persona: t("persona"),
        host: t("host"),
    }
}

/// The grant of @Coach's run of `key`, organising, as `tests/turns.rs` answers on it.
fn running(ids: &Value, key: &str) -> Value {
    json!({"participant": ids["coach"], "instance": format!("E-{key}"), "runtime": "claude",
           "scope": "organising", "operations": ["respond"], "expectation": ids[key],
           "conversation": ids["c1"], "run": ids[format!("{key}_run")], "delivered": []})
}

fn step(n: usize, grant: Value, op: &str, args: Value) -> Value {
    json!({"grant": grant, "op": op, "args": args, "at": T0 + n as f64,
           "ids": (0..8).map(|i| format!("opr-walk{n}x{i}")).collect::<Vec<_>>()})
}

/// One worker op through the native door's job, as `tests/turns.rs` runs it.
fn rust_op(writer: &Writer, window: &Arc<Window>, s: &Value) -> Value {
    let s = s.clone();
    let window = window.clone();
    let bundle = window.bundle().expect("the render bundle reads");
    let ran = writer.run(move |tx| {
        let mut ids: Vec<String> = s["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i.as_str().unwrap().to_owned())
            .collect();
        let mut next = |_: &str| ids.remove(0);
        let token = || None;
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
        let args = pyjson::loads(&s["args"].to_string()).unwrap();
        turns::job(tx, s["op"].as_str().unwrap(), &grant_of(&s["grant"]), &args, &mut world)
    });
    let ran = ran.or_else(|e| turns::unwritten(&e).ok_or(e));
    match ran {
        Ok(Answer { status, body }) => json!({"status": status,
            "body": serde_json::from_str::<Value>(&body.dumps()).unwrap()}),
        Err(e) => json!({"forwarded": turns::forwarded(&e).expect("a forward, not a failure")}),
    }
}

fn rust_ops(root: &Path, steps: &[Value]) -> Vec<Value> {
    let window = Arc::new(Window::new(root, &dist()));
    let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
    let said = steps.iter().map(|s| rust_op(&writer, &window, s)).collect();
    drop(writer);
    task.join();
    said
}

/// The steps on both sides: (Python's answers, Rust's), the rows compared.
fn ops_on_both(base: &Path, steps: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let [py_root, rs_root] = copies(base, &["python", "rust"]).try_into().unwrap();
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.to_vec()).to_string()).unwrap();
    let python_says: Vec<Value> = serde_json::from_str(&side(
        "turns_side.py",
        &["run", py_root.to_str().unwrap(), file.to_str().unwrap()],
    ))
    .unwrap();
    let rust_says = rust_ops(&rs_root, steps);
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        assert_eq!(r, p, "step {i} {}", steps[i]["op"]);
    }
    assert_eq!(python_says.len(), rust_says.len());
    same_rows(&py_root, &rs_root);
    (python_says, rust_says)
}

/// A Turn edited past every cap: anchoring its first version reads the whole line for a
/// deletion, finds none, and anchors it as Python does.
#[test]
fn a_line_of_versions_past_any_cap_answers_as_python_does() {
    let (base, ids) = seeded("versions", PAST_512);
    let anchor = step(
        1,
        running(&ids, "run"),
        "anchor",
        json!({"version": ids["vp"], "type": "version", "op_key": "walk-anchor"}),
    );
    let (python_says, _) = ops_on_both(&base, std::slice::from_ref(&anchor));
    assert_eq!(python_says[0]["status"], 200, "{}", python_says[0]);
    tenfold(&base, "a line of versions", |root| {
        rust_ops(root, std::slice::from_ref(&anchor)).remove(0)
    });
}

/// A wait chain past every cap, every run still going: the last waiting on the first closes a
/// circle through all of it and is refused in Python's words; work beside it waits on the first.
#[test]
fn a_wait_cycle_walk_past_any_cap_answers_as_python_does() {
    let (base, ids) = seeded("wait-chain", PAST_200);
    let last = format!("wc_{PAST_200}");
    let wait_on_first = |key: &str| json!({"expectation": ids["wc_0"], "because": "it comes first",
                                          "op_key": format!("walk-{key}")});
    let steps = [
        step(1, running(&ids, &last), "await_work", wait_on_first("circle")),
        step(2, running(&ids, "wx"), "await_work", wait_on_first("beside")),
    ];
    let (python_says, _) = ops_on_both(&base, &steps);
    let circle = python_says[0].to_string();
    assert!(circle.contains("through other work"), "{circle}");
    assert_eq!(python_says[1]["status"], 200, "{}", python_says[1]);
    // The walk alone, which writes nothing: the circle refused.
    tenfold(&base, "a wait cycle walk", |root| {
        rust_ops(root, std::slice::from_ref(&steps[0])).remove(0)
    });
}
