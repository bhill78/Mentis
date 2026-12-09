//! `delegate` naming a runtime, model or effort, citing a basis for them, or handing work to a
//! Participant with a declared default runtime: the Rust door's job (two passes, the catalogues
//! given to the second only when a runtime must be judged: `turns::NEEDS_OFFERS`) against
//! Python's door with the agent service a server holds standing on the same catalogue
//! (`support/delegate_runtime_side.py`), on two copies of the Turn world (`turns_side.py seed`).
//! Every step answered alike, a step the job forwards answered by Python on the Rust copy too, and
//! every row of every table the same at the end. Covered: a named runtime recorded as named, with
//! the default tier's words for it; a named runtime that lacks (or is not confirmed to have) what
//! the work requires, refused with the runtimes that could take it; one unlisted, unavailable or
//! exhausted, warned; a named runtime that is the reviewed work's; a model and effort with their
//! bases, and each way a basis is refused; a declared default that binds, one that declines, and
//! one that gives way to review.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use mentis_ops::window::Window;
use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::artifacts::Grant;
use mentis_server::leases::Answer;
use mentis_server::mars::NodeOffer;
use mentis_server::turns::{self, World};
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn dist() -> PathBuf {
    if let Some(dist) = std::env::var_os("MENTIS_FLUID_DIST") {
        return PathBuf::from(dist);
    }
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

fn side(scratch: &Path, script: &str, args: &[&str]) -> String {
    let done = python(scratch)
        .arg(
            repo_root()
                .join("crates/mentis-server/tests/support")
                .join(script),
        )
        .args(args)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn python_door(scratch: &Path, root: &Path, steps: &[Value]) -> Vec<Value> {
    let file = scratch.join("steps.json");
    std::fs::write(&file, Value::from(steps.to_vec()).to_string()).unwrap();
    serde_json::from_str(&side(
        scratch,
        "delegate_runtime_side.py",
        &["run", root.to_str().unwrap(), file.to_str().unwrap()],
    ))
    .unwrap()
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
        delivered: v["delivered"].as_array().map(|items| {
            items
                .iter()
                .map(|i| i.as_str().unwrap().to_owned())
                .collect()
        }),
        operations: v["operations"]
            .as_array()
            .map(|o| o.iter().map(|x| x.as_str().unwrap().to_owned()).collect()),
        run: t("run"),
        persona: t("persona"),
        host: t("host"),
    }
}

/// The step's catalogue as the local execution node would report it.
fn offers(catalogue: &Value) -> Vec<NodeOffer> {
    vec![NodeOffer {
        node: "local".into(),
        generation: 0,
        facts: None,
        backends: catalogue["backends"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
        capacity: catalogue.get("capacity").cloned().unwrap_or(json!({})),
        backends_error: None,
        capacity_error: None,
    }]
}

fn job(w: &Writer, window: &Arc<Window>, s: &Value, given: Option<Vec<NodeOffer>>) -> Value {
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
        let mut world = World {
            now: s["at"].as_f64().unwrap(),
            new_id: &mut next,
            window: &window,
            bundle: &bundle,
            report_at: None,
            token: &token,
            offers: given.as_deref(),
            exact: None,
            job_nodes: None,
        };
        let args = pyjson::loads(&s["args"].to_string()).unwrap();
        turns::job(
            tx,
            s["op"].as_str().unwrap(),
            &grant_of(&s["grant"]),
            &args,
            &mut world,
        )
    });
    match ran {
        Ok(Answer { status, body }) => json!({"status": status,
            "body": serde_json::from_str::<Value>(&body.dumps()).unwrap()}),
        Err(e) => json!({"forwarded": turns::forwarded(&e).expect("a forward, not a failure")}),
    }
}

/// The door's two passes: `(answer, whether the catalogues were asked for)`.
fn rust_answer(w: &Writer, window: &Arc<Window>, s: &Value) -> (Value, bool) {
    let first = job(w, window, s, None);
    if first["forwarded"] == json!(turns::NEEDS_OFFERS) {
        return (job(w, window, s, Some(offers(&s["catalogue"]))), true);
    }
    (first, false)
}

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

const T0: f64 = 1_797_000_100.5;

fn backend(id: &str, extra: Value) -> Value {
    let mut b = json!({"id": id, "available": true, "authenticated": true,
                       "supports": {"mcp": ["stdio"]}, "capabilities": ["invoke_headless"]});
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
}

/// claude: coding and frontier tuples, lacks the UI build; codex: the UI build and a browser, a
/// coding tuple; gemini: says nothing of either.
fn catalogue(codex: Value, capacity: Value) -> Value {
    json!({"backends": [
        backend("claude", json!({
            "lacks": {"build_ui": "no UI toolchain on this host"},
            "effectiveDefaultModel": "claude-sonnet",
            "routingModels": [
                {"id": "claude-haiku", "tier": "economy", "efforts": ["low", "medium"]},
                {"id": "claude-sonnet", "tier": "coding", "efforts": ["high", "low", "medium"]},
                {"id": "claude-opus", "tier": "frontier", "efforts": ["high", "max"]}]})),
        backend("codex", codex),
        backend("gemini", json!({"capabilities": []}))],
        "capacity": capacity})
}

#[test]
fn a_delegation_s_runtime_model_and_effort_are_python_s() {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("delegate-runtime-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let base = scratch.join("base");
    let made = python(&scratch)
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&base)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let ids: Value = serde_json::from_str(&side(
        &scratch,
        "turns_side.py",
        &["seed", base.to_str().unwrap()],
    ))
    .unwrap();
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    // Declared defaults: the reviewer's is codex, the builder's claude.
    for (who, runtime) in [("reviewer", "codex"), ("builder", "claude")] {
        side(
            &scratch,
            "delegate_runtime_side.py",
            &[
                "declare",
                base.to_str().unwrap(),
                &s(who),
                runtime,
                &s("owner"),
            ],
        );
    }
    let (a, b) = (scratch.join("python"), scratch.join("rust"));
    copy(&base, &a);
    copy(&base, &b);

    let run = &ids["runs"]["dg"];
    let handing = json!({"participant": ids["coach"], "instance": run["exe"], "runtime": "claude",
        "scope": "organising", "operations": ["respond"], "expectation": run["exp"],
        "conversation": ids["c1"], "run": run["run"], "delivered": []});
    let owner_turn = run["turn"].clone();
    let codex_ok = json!({"capabilities": ["invoke_headless", "build_ui", "drive_browser"],
        "routingModels": [{"id": "gpt-coder", "tier": "coding", "efforts": ["medium", "high"]}]});
    let ok = catalogue(codex_ok.clone(), json!({}));
    let mut down_codex = codex_ok.clone();
    down_codex["available"] = json!(false);
    down_codex["reason"] = json!("signed out of its account");
    let down = catalogue(down_codex, json!({}));
    let exhausted = catalogue(
        codex_ok.clone(),
        json!({"codex": {"windows": [{"label": "weekly", "usedFraction": 1.0,
                                      "windowSeconds": 604_800, "resetsAt": T0 + 7200.0}],
                         "ageSeconds": 4}}),
    );
    let builder = s("builder");
    let reviewer = s("reviewer");
    let mut calls: Vec<(Value, Value)> = Vec::new();
    let mut call = |cat: &Value, extra: Value| {
        let mut args = json!({"participant": builder, "work": "Do this piece and hand it back"});
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        calls.push((cat.clone(), args));
    };
    // Named.
    call(&ok, json!({"runtime": "codex"}));
    call(
        &ok,
        json!({"runtime": "claude", "model": "claude-opus", "effort": "high",
        "constraint_basis": owner_turn, "constraint_bases": {"model": owner_turn, "effort": ""}}),
    );
    call(&ok, json!({"runtime": "claude", "requires": ["build_ui"]}));
    call(
        &ok,
        json!({"runtime": "gemini", "requires": ["drive_browser", "build_ui"]}),
    );
    call(&ok, json!({"runtime": "ghost"}));
    call(&down, json!({"runtime": "codex"}));
    call(
        &exhausted,
        json!({"runtime": "codex", "requires": ["build_ui"]}),
    );
    call(&ok, json!({"runtime": "claude", "difficulty": "complex"}));
    call(&ok, json!({"runtime": "claude", "model": "claude-haiku"}));
    call(&ok, json!({"model": "gpt-coder", "effort": "medium"}));
    call(&ok, json!({"runtime": " codex ", "effort": "high"}));
    call(&ok, json!({"runtime": "claude", "review_of": run["exp"]}));
    // Bases, each way refused.
    call(
        &ok,
        json!({"runtime": "codex", "constraint_bases": "a turn"}),
    );
    call(
        &ok,
        json!({"runtime": "codex", "constraint_bases": {"node": owner_turn, "a": 1}}),
    );
    call(
        &ok,
        json!({"runtime": "codex", "constraint_bases": {"model": owner_turn}}),
    );
    call(
        &ok,
        json!({"runtime": "codex", "constraint_basis": ids["c1"]}),
    );
    call(&ok, json!({"constraint_basis": owner_turn}));
    // A named execution node: recorded on the child's request alone, or with a runtime.
    call(&ok, json!({"node": "node-0a1b2c3d4e5f"}));
    call(&ok, json!({"runtime": "codex", "node": "node-0a1b2c3d4e5f"}));
    call(&ok, json!({"node": "  "}));
    // A stated execution mode: only `sandboxed` from an agent.
    call(&ok, json!({"execution_mode": "sandboxed"}));
    call(&ok, json!({"execution_mode": "unrestricted-host"}));
    call(&ok, json!({"execution_mode": "container"}));
    call(&ok, json!({"execution_mode": "elsewhere"}));
    call(&ok, json!({"execution_mode": null}));
    // Declared defaults.
    call(&ok, json!({"participant": reviewer}));
    call(&down, json!({"participant": reviewer}));
    call(
        &ok,
        json!({"participant": reviewer, "requires": ["build_ui"]}),
    );
    call(
        &ok,
        json!({"participant": reviewer, "difficulty": "complex"}),
    );
    call(&exhausted, json!({"participant": reviewer}));
    call(&ok, json!({}));
    call(&ok, json!({"requires": ["build_ui"]}));
    call(&ok, json!({"review_of": run["exp"]}));
    call(
        &ok,
        json!({"participant": reviewer, "review_of": run["exp"]}),
    );
    // What the work above carries down (delivery correction C2), and references beyond posts,
    // some required (C4, A-4): recorded alike, refused alike.
    call(
        &ok,
        json!({"carry": {"scope": " only the cache layer ",
                         "exclusions": ["the database", " "],
                         "constraints": ["keep the public API"],
                         "reserved_decisions": ["deploying it"]}}),
    );
    call(&ok, json!({"carry": {"scope": "x", "permits": ["deploy"]}}));
    call(&ok, json!({"carry": "only the cache"}));
    call(&ok, json!({"carry": {"exclusions": "the database"}}));
    call(&ok, json!({"carry": {"scope": "", "exclusions": []}}));
    call(
        &ok,
        json!({"references": [ids["review_persona"],
                              {"ref": run["exp"], "required": true},
                              {"ref": owner_turn, "required": true}]}),
    );
    call(&ok, json!({"references": ["opr-ffffffffffff"]}));
    call(&ok, json!({"references": [{"required": true}]}));
    call(&ok, json!({"artifacts": [{"ref": "adm-ffffffffffff", "required": true}]}));
    drop(call);
    let self_review_step = calls.len();
    calls.push((ok.clone(), json!({
        "participant": ids["coach"], "work": "Do this piece and hand it back",
        "persona": ids["review_persona"]
    })));

    let mut steps: Vec<Value> = Vec::new();
    for (n, (cat, mut args)) in calls.into_iter().enumerate() {
        args["op_key"] = json!(format!("rt-{n}"));
        let ids: Vec<String> = (0..24).map(|j| format!("opr-{n:04}{j:02}a0b1c2")).collect();
        steps.push(json!({"grant": handing, "op": "delegate", "args": args,
                          "at": T0 + n as f64, "ids": ids, "catalogue": cat}));
    }
    // Under a finding pursued on the owner's follow-up permission: the requester is whoever asked
    // for the original request (the owner), so handing it to the coach is plain, handing it back
    // to the owner is refused as handing it back to who asked, and a basis is theirs to cite.
    let under_finding = json!({"participant": builder, "instance": "E-found", "runtime": "claude",
        "scope": "worker", "expectation": ids["finding"], "conversation": ids["c1"],
        "delivered": []});
    let owner_said = ids["runs"]["dg"]["turn"].clone();
    for (n, args) in [
        json!({"participant": ids["coach"], "work": "the slow build, measured"}),
        json!({"participant": ids["owner"], "work": "the slow build, decided"}),
        json!({"participant": ids["coach"], "work": "on codex", "runtime": "codex",
               "constraint_basis": owner_said}),
    ]
    .into_iter()
    .enumerate()
    {
        let n = steps.len() + n;
        let mut args = args;
        args["op_key"] = json!(format!("rf-{n}"));
        let ids: Vec<String> = (0..24).map(|j| format!("opr-{n:04}{j:02}f1d2e3")).collect();
        steps.push(
            json!({"grant": under_finding, "op": "delegate", "args": args,
                          "at": T0 + n as f64, "ids": ids, "catalogue": ok}),
        );
    }
    // Picking up discovered work: coordinating, so only under `coordinate` (the coordinated
    // request's run) or the owner's permission; only what the owner chose to pursue; once.
    let coordinating = json!({"participant": ids["coach"], "instance": "E-coord",
        "runtime": "claude", "scope": "worker", "expectation": ids["coord_req"],
        "conversation": ids["c1"], "delivered": []});
    let pick = |what: &Value, extra: Value| {
        let mut args = json!({"participant": builder, "work": "pursue the finding",
                              "expectation": what});
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        args
    };
    let mut picks: Vec<(Value, Value)> = vec![
        (handing.clone(), pick(&ids["t_chosen"], json!({}))),
        (
            coordinating.clone(),
            pick(&ids["t_chosen"], json!({"execution_mode": "sandboxed"})),
        ),
        (
            coordinating.clone(),
            pick(&json!("opr-ffffffffffff"), json!({})),
        ),
        (coordinating.clone(), pick(&ids["coord_req"], json!({}))),
        (coordinating.clone(), pick(&ids["t_carried"], json!({}))),
        (coordinating.clone(), pick(&ids["t_free"], json!({}))),
        (coordinating.clone(), pick(&ids["t_dismissed"], json!({}))),
    ];
    picks.push((
        coordinating.clone(),
        pick(
            &ids["t_chosen"],
            json!({"runtime": "codex",
        "reach": "work", "return_to_me": true, "because": "the owner chose it",
        "references": [ids["runs"]["dg"]["turn"]], "restricted": true,
        "restricted_because": "its own"}),
        ),
    ));
    // (A Conversation named is not where a pick-up goes: the discovered request's own is.)
    picks.push((
        coordinating.clone(),
        pick(
            &ids["t_chosen"],
            json!({"conversation": "ent-000000000000"}),
        ),
    ));
    for (g, args) in picks {
        let n = steps.len();
        let mut args = args;
        args["op_key"] = json!(format!("pk-{n}"));
        let ids: Vec<String> = (0..24).map(|j| format!("opr-{n:04}{j:02}b9c8d7")).collect();
        steps.push(json!({"grant": g, "op": "delegate", "args": args,
                          "at": T0 + n as f64, "ids": ids, "catalogue": ok}));
    }
    // A hand-started session delegates only under a request it recorded, which is its parent and
    // place; a dispatched run's `under` is refused.
    let session = json!({"participant": ids["session"], "instance": "E-sess-dl", "runtime": "claude",
        "scope": "manual-session", "operations": null, "expectation": null, "conversation": null,
        "host": null, "delivered": []});
    let under = |what: &Value, extra: Value| {
        let mut args = json!({"participant": builder, "work": "a piece of the session's work",
                              "under": what});
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        args
    };
    let sessions: Vec<(Value, Value)> = vec![
        (
            session.clone(),
            json!({"participant": builder, "work": "no request named"}),
        ),
        (session.clone(), under(&ids["s_other"], json!({}))),
        (session.clone(), under(&ids["s_parked"], json!({}))),
        (
            session.clone(),
            under(&ids["s_req"], json!({"conversation": ids["c2"]})),
        ),
        (session.clone(), under(&ids["s_req"], json!({}))),
        (
            session.clone(),
            under(
                &ids["s_req"],
                json!({"runtime": "codex", "authorized_by": "owner"}),
            ),
        ),
        (handing.clone(), under(&ids["s_req"], json!({}))),
    ];
    for (g, args) in sessions {
        let n = steps.len();
        let mut args = args;
        args["op_key"] = json!(format!("sd-{n}"));
        let ids: Vec<String> = (0..24).map(|j| format!("opr-{n:04}{j:02}e5e5e5")).collect();
        steps.push(json!({"grant": g, "op": "delegate", "args": args,
                          "at": T0 + n as f64, "ids": ids, "catalogue": ok}));
    }
    let picked_once = steps.len() - 2 - 7;
    // (The full pick-up is the one before the last pick-up: the last finds it carried.)
    let mut resent = steps[picked_once].clone();
    resent["at"] = json!(T0 + 6000.0);
    steps.push(resent);
    // A resend of the first: replayed, nothing judged or written again.
    let mut again = steps[0].clone();
    again["at"] = json!(T0 + 5000.0);
    steps.push(again);

    let python_says = python_door(&scratch, &a, &steps);
    assert_eq!(python_says.len(), steps.len());
    assert!(
        python_says[self_review_step]["body"]["error"]
            .as_str()
            .is_some_and(|error| error.contains("author") && error.contains("Participant")),
        "the Python door must refuse a review delegated to its author: {}",
        python_says[self_review_step]
    );
    let w = Arc::new(Window::new(&b, &dist()));
    let mut tally: BTreeMap<String, usize> = BTreeMap::new();
    for (i, step) in steps.iter().enumerate() {
        let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
        let (rust, judged) = rust_answer(&writer, &w, step);
        drop(writer);
        task.join();
        let python = &python_says[i];
        if let Some(why) = rust["forwarded"].as_str() {
            let again = python_door(&scratch, &b, std::slice::from_ref(step));
            assert_eq!(&again[0], python, "step {i} forwarded ({why}): {step}");
            *tally.entry(format!("forwarded: {why}")).or_default() += 1;
            continue;
        }
        assert_eq!(&rust, python, "step {i}: {step}");
        let body = &rust["body"];
        let what = if body["replayed"] == json!(true) {
            "replayed".to_owned()
        } else if rust["status"] == json!(200) {
            format!("delegated{}", if judged { ", judged" } else { "" })
        } else {
            format!(
                "refused: {}",
                body["error"]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(60)
                    .collect::<String>()
            )
        };
        println!(
            "step {i}: {what} {}",
            body.get("warnings").map_or(String::new(), Value::to_string)
        );
        *tally.entry(what).or_default() += 1;
    }
    println!("{tally:#?}");
    // demoE E2-4: a review naming the `work-delegated` act (step 0's delegation) is recorded as a
    // review of the Work it handed out; one naming another act of the lineage (the run's
    // `execution-started`) is refused in words. Both doors alike.
    let first = &python_says[0]["body"];
    let (delegation, handed) = (
        first["delegation"].as_str().expect("step 0 delegated").to_owned(),
        first["expectation"].as_str().unwrap().to_owned(),
    );
    let mut reviews = Vec::new();
    for (k, of) in [delegation.clone(), run["run"].as_str().unwrap().to_owned()]
        .into_iter()
        .enumerate()
    {
        let n = steps.len() + 100 + k;
        let ids: Vec<String> = (0..24).map(|j| format!("opr-{n:04}{j:02}e2e4e2")).collect();
        reviews.push(json!({"grant": handing, "op": "delegate",
            "args": {"participant": reviewer, "work": "review the piece", "review_of": of,
                     "op_key": format!("e24-{k}")},
            "at": T0 + 7000.0 + k as f64, "ids": ids, "catalogue": ok}));
    }
    let python_reviews = python_door(&scratch, &a, &reviews);
    for (i, step) in reviews.iter().enumerate() {
        let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
        let (rust, _) = rust_answer(&writer, &w, step);
        drop(writer);
        task.join();
        assert!(rust["forwarded"].is_null(), "review step {i} forwarded");
        assert_eq!(rust, python_reviews[i], "review step {i}: {step}");
    }
    assert_eq!(python_reviews[0]["status"], json!(200), "{}", python_reviews[0]);
    let refused = python_reviews[1]["body"]["error"].as_str().unwrap_or("");
    assert!(
        refused.contains("execution-started") && refused.contains("not a Work"),
        "{}",
        python_reviews[1]
    );
    let (pr, rr) = (rows(&scratch, &a), rows(&scratch, &b));
    let recorded = rr["operational"].join("\n");
    assert!(
        recorded.contains(&format!(r#"\"review_of\": \"{handed}\""#))
            && !recorded.contains(&format!(r#"\"review_of\": \"{delegation}\""#)),
        "the review is recorded as one of the Work handed out ({handed}), not of {delegation}"
    );
    assert_eq!(pr.keys().collect::<Vec<_>>(), rr.keys().collect::<Vec<_>>());
    for (t, p) in &pr {
        let r = &rr[t];
        assert_eq!(p.len(), r.len(), "the same number of {t} rows");
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {t} row, column for column");
        }
    }
    // What was recorded, not only that it matched: a named runtime, a declared default that bound
    // (with its declaration), and a model and effort cited on a basis.
    let operational = rr["operational"].join("\n");
    for said in [
        r#"\"picked_up_under\": "#,
        r#"\"picked_up\": true"#,
        r#"\"node\": \"node-0a1b2c3d4e5f\""#,
        r#"\"node\": \"named\""#,
        r#"\"execution_mode\": {\"ack\": null, \"mode\": \"sandboxed\""#,
        r#"\"source\": \"named\""#,
        r#"\"source\": \"participant-default\""#,
        r#"\"declaration\": "#,
        r#"\"constraint_bases\": {\"model\": "#,
    ] {
        assert!(operational.contains(said), "{said} recorded");
    }
    assert!(
        tally.get("delegated, judged").copied().unwrap_or(0) >= 12,
        "{tally:?}"
    );
    assert!(
        tally.keys().filter(|k| k.starts_with("refused")).count() >= 5,
        "{tally:?}"
    );
    assert!(
        !tally.keys().any(|k| k.starts_with("forwarded")),
        "{tally:?}"
    );
    let _ = std::fs::remove_dir_all(&scratch);
}
