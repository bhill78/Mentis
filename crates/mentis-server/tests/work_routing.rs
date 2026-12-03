//! What work requires, read against the record (`mentis_server::work_routing`), against Python's
//! `dispatch.work_requirements` and `dispatch.routing_inputs`: generated calls over one seeded
//! Brain, each answered the same -- the requirements, the warnings in Python's words, what the
//! work continues, and the routing a request would record.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::work_routing::{self, Ask};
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
    let script = repo_root().join("crates/mentis-server/tests/support/work_routing_side.py");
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

fn seeded(name: &str) -> (PathBuf, Value) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("work-routing-{name}-{}", std::process::id()))
        .join("base");
    let _ = std::fs::remove_dir_all(root.parent().unwrap());
    std::fs::create_dir_all(root.parent().unwrap()).unwrap();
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

/// A small fixed generator: the same cases every run.
struct Picks(u64);

impl Picks {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn of(&mut self, options: &Value) -> Value {
        let options = options.as_array().unwrap();
        options[(self.next() % options.len() as u64) as usize].clone()
    }
}

fn cases(ids: &Value, count: usize) -> Vec<Value> {
    let s = |k: &str| {
        ids[k]
            .as_str()
            .unwrap_or_else(|| panic!("the seed names {k}"))
            .to_owned()
    };
    let wf = s("workflow");
    let mut picks = Picks(0x0077_6f72_6b72_6571);
    let solution = json!([null, null, null, "specified", "open"]);
    let reasoning = json!([null, null, null, "light", "substantial", "deep"]);
    let difficulty = json!([null, null, null, "mechanical", "bounded", "routine", "complex", "ordinary"]);
    let relation = json!([null, null, null, "new", "continues", "revises", "implements", "verifies"]);
    let relation_ref = json!([
        null, null, null,
        s("first"), s("first_run"), s("first_end"), s("first_answer"), s("first_turn"),
        s("decided"), s("decided_answered"), s("undecided"), s("misdecided"),
        s("misdecided_answered"), s("accepted"), s("rejected"), s("self_accepted"),
        s("legacy"), s("advised"), s("owner_words"), s("coach_words"), s("d_same"),
        s("finding"), s("elsewhere"), "opr-missing",
        [s("coach_words"), s("owner_words")], [s("legacy"), s("first")], s("workflow")
    ]);
    let scope = json!([null, null, "narrow", "broad"]);
    let requires = json!([null, [], ["call_mentis_tools"]]);
    let parent = json!([null, s("second"), s("second"), s("second"), s("first"), s("legacy"), s("plain")]);
    let participant = json!([s("builder"), s("builder"), s("coach")]);
    let activity = json!([
        null, null,
        format!("{wf}#implement"), format!(" {wf} # implement "), format!("{wf}#plan"),
        format!("{wf}#release"), format!("{wf}#review"), format!("{wf}#nokey"),
        "ent-ffffffffffff#implement", "implement", "a#b#c"
    ]);
    let references = json!([
        [], [], [],
        [s("first_answer")], [s("second_turn")], [s("elsewhere_answer")],
        [s("d_same_turn")], [s("legacy_answer"), s("advised_answer")], [s("owner_words")],
        [s("finding_turn")], [s("decided_turn")]
    ]);
    let persona = json!([null, null, s("reviewer"), s("maker"), "ent-ffffffffffff"]);
    let repository = json!([null, null, null, {"review_of": s("first")}, {"path": "/work/repo"}]);
    let advisory = json!([null, null, null, "economy", "coding", "frontier"]);
    let sensitive = json!([null, null, null, true, false]);
    let mut out = Vec::new();
    for _ in 0..count {
        let mut args = json!({});
        for (name, options) in [
            ("solution", &solution),
            ("reasoning", &reasoning),
            ("difficulty", &difficulty),
            ("relation", &relation),
            ("relation_ref", &relation_ref),
            ("scope", &scope),
            ("requires", &requires),
            ("activity", &activity),
            ("advisory_tier", &advisory),
            ("authority_sensitive", &sensitive),
        ] {
            let picked = picks.of(options);
            if !picked.is_null() {
                args[name] = picked;
            }
        }
        if picks.next().is_multiple_of(9) {
            args["exploratory"] = json!(true);
            args["done_when"] = json!("when the probe answers");
        }
        out.push(json!({
            "args": args, "parent": picks.of(&parent), "participant": picks.of(&participant),
            "actor": s("coach"), "persona": picks.of(&persona),
            "repository": picks.of(&repository), "references": picks.of(&references),
        }));
    }
    out
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

fn py(v: &Value) -> Py {
    pyjson::loads(&v.to_string()).unwrap()
}

fn ask(case: &Value) -> Ask {
    Ask {
        args: py(&case["args"]),
        parent: text(&case["parent"]),
        participant: text(&case["participant"]),
        actor: text(&case["actor"]),
        persona: text(&case["persona"]),
        repository: (!case["repository"].is_null()).then(|| py(&case["repository"])),
        references: case["references"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(text)
            .collect(),
    }
}

fn rust_says(writer: &Writer, cases: &[Value]) -> Vec<Value> {
    cases
        .iter()
        .map(|case| {
            let asked = ask(case);
            let got = writer
                .run(move |tx| Ok(work_routing::read(tx, &asked)))
                .unwrap();
            match got {
                Ok(Ok(answer)) => serde_json::from_str(&answer.dumps()).unwrap(),
                Ok(Err(why)) => json!({"invalid": why}),
                Err(why) => json!({"unread": why}),
            }
        })
        .collect()
}

#[test]
fn work_requirements_and_routing_are_read_as_python_reads_them() {
    let (base, ids) = seeded("parity");
    let cases = cases(&ids, 3_000);
    let file = base.with_file_name("cases.json");
    std::fs::write(&file, Value::from(cases.clone()).to_string()).unwrap();
    let python: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        base.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let rust = rust_says(&writer, &cases);
    drop(writer);
    task.join();
    assert_eq!(python.len(), rust.len());
    let (mut refused, mut inherited, mut continued, mut approved, mut routed, mut warned) =
        (0, 0, 0, 0, 0, 0);
    let (mut regarding, mut via_result) = (0, 0);
    for (n, (p, r)) in python.iter().zip(&rust).enumerate() {
        assert_eq!(p, r, "case {n}: {}", cases[n]);
        if p.get("invalid").is_some() {
            refused += 1;
            continue;
        }
        let said = p.to_string();
        inherited += usize::from(said.contains("\"source\": \"inherited\"") || said.contains("\"source\":\"inherited\""));
        continued += usize::from(!p["prior"].as_array().unwrap().is_empty());
        approved += usize::from(p["requirements"]["relation"].get("approval").is_some());
        routed += usize::from(!p["routing"].is_null());
        warned += usize::from(!p["warnings"].as_array().unwrap().is_empty());
        regarding += usize::from(!p["regards"].as_array().unwrap().is_empty());
        // A revision naming the returned result (or the run) regards the request it was for,
        // never the act itself, which `regarding` refuses (rev2 F1).
        let args = &cases[n]["args"];
        if args["relation"] == "revises"
            && [&ids["first_end"], &ids["first_run"]].contains(&&args["relation_ref"])
            && cases[n]["parent"] != ids["first"]
        {
            let regards = p["regards"].as_array().unwrap();
            assert!(
                regards.contains(&ids["first"]) && !regards.contains(&args["relation_ref"]),
                "case {n}: {} regards {regards:?}",
                cases[n]
            );
            via_result += 1;
        }
    }
    assert!(via_result > 0, "no case revised the returned result");
    println!(
        "{} cases: {refused} refused, {continued} continuing other work, {inherited} inheriting, \
         {approved} approved by the owner, {routed} with routing, {warned} with warnings,          {regarding} regarding corrected work",
        python.len()
    );
    assert!(refused > 100 && continued > 300 && inherited > 100 && approved > 10);
    assert!(routed > 1_000 && warned > 200);
    // revisions and references into another Conversation, linked when made
    assert!(regarding > 50, "cases regarding what they correct: {regarding}");
}

#[test]
fn reading_requirements_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("tenfold");
    let cases = cases(&ids, 200);
    let (small_root, large_root) = (base.with_file_name("small"), base.with_file_name("large"));
    copy(&base, &small_root);
    copy(&base, &large_root);
    let run = |root: &Path| {
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let said = rust_says(&writer, &cases);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (said, elapsed)
    };
    let (before, small) = run(&small_root);
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change what work requires");
    eprintln!(
        "200 requirement readings over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}
