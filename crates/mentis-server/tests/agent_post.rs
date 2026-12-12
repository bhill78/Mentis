//! The post that asks an agent for work (`mentis_server::agent_post` on the M2 writer) against
//! Python's door (`fluid.commands.write_post`, which is `posting.post`): one script on two copies
//! of one seeded Brain, the same status and answer for every post, the same requests handed to
//! dispatch, and every row of every table the same, chain hashes included. Then: what Rust
//! forwards, with nothing written, and the cost against unrelated history.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use mentis_record::write::{WriteError, Writer, WriterConfig};
use mentis_server::agent_post::{self, Decision};
use mentis_server::mars::NodeOffer;
use serde_json::{Map, Value, json};

/// The posts' moments: after everything the seed wrote (it writes at the real clock), so what a
/// post answers is newer than the runs it may resume.
const T0: f64 = 1_900_000_100.5;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let fixtures =
        PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"));
    let mut c = Command::new(exe);
    c.current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env(
            "MENTIS_FLUID_DIST",
            fixtures.join("py-b8e324c/apps/fluid-web/dist"),
        );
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
    c.arg(repo_root().join("crates/mentis-server/tests/support/agent_post_side.py"))
        .args(args);
    ran(c)
}

fn seeded(name: &str) -> (PathBuf, Value) {
    seeded_with(name, "one")
}

/// A seeded Brain whose intake carrier is designated as `carriers` says.
fn seeded_with(name: &str, carriers: &str) -> (PathBuf, Value) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("agent-post-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("base");
    let mut made = python();
    made.arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root);
    ran(made);
    let ids =
        serde_json::from_str(&side(&["seed", root.to_str().unwrap(), carriers])).unwrap();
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

/// Every row of every table.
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

/// The catalogues a step's `judge` describes, as the execution node would report them.
fn offers(judge: &Value) -> Vec<NodeOffer> {
    let backends = ["claude", "codex"]
        .map(|runtime| {
            let unavailable = judge["unavailable"]
                .as_array()
                .is_some_and(|names| names.iter().any(|n| n == runtime));
            let lacks = judge["lacks"][runtime]
                .as_array()
                .cloned()
                .unwrap_or_default();
            json!({"id": runtime, "available": !unavailable, "capabilities": ["invoke_headless"],
                   "lacks": lacks, "supports": {"mcp": ["stdio"]}})
        })
        .to_vec();
    vec![NodeOffer {
        node: "local".into(),
        generation: 0,
        facts: None,
        backends,
        capacity: json!({}),
        backends_error: None,
        capacity_error: None,
    }]
}

fn ids_of(step: &Value) -> Vec<String> {
    step["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap().to_owned())
        .collect()
}

fn decide(
    writer: &Writer,
    root: &Path,
    step: &Value,
    given: Option<Vec<NodeOffer>>,
) -> Result<Decision, WriteError> {
    let asked = agent_post::asked(&step["body"])
        .unwrap_or_else(|| panic!("a shape the module owns: {}", step["body"]));
    let mut ids = ids_of(step).into_iter();
    agent_post::run(
        writer,
        asked,
        root.to_path_buf(),
        step["at"].as_f64().unwrap(),
        Box::new(move |_| ids.next().expect("an id the step gave")),
        given,
    )
}

/// The front's two passes: the catalogues are given only when a declared default must be judged.
fn rust_answer(writer: &Writer, root: &Path, step: &Value) -> (Value, bool) {
    let mut judged = false;
    let mut said = decide(writer, root, step, None);
    if matches!(said, Ok(Decision::NeedsOffers)) {
        judged = true;
        said = decide(writer, root, step, Some(offers(&step["judge"])));
    }
    let conversation = step["body"]["conversation"].as_str().unwrap();
    let answer = match said {
        Ok(Decision::Posted(posted)) => {
            let answer = agent_post::answer(conversation, &posted, None);
            // Python hands the resumed work to dispatch after what the post asks for.
            let mut dispatch: Vec<Value> = posted
                .dispatch
                .iter()
                .map(|(expectation, said)| json!([expectation, said.because, said.work]))
                .collect();
            dispatch.extend(
                posted
                    .resumed
                    .iter()
                    .map(|(work, _)| json!([work, null, null])),
            );
            json!({"status": 200, "dispatch": dispatch,
                   "answer": serde_json::from_str::<Value>(&answer.dumps()).unwrap()})
        }
        Ok(Decision::Refused { status, body }) => json!({"status": status,
            "body": serde_json::from_str::<Value>(&body.dumps()).unwrap()}),
        Ok(other) => panic!("a post the module owns was {other:?}: {step}"),
        Err(WriteError::NotWritable { .. }) => json!({"status": 409}),
        Err(error) => panic!("{error}: {step}"),
    };
    (answer, judged)
}

fn post(conversation: &str, author: &str, text: &str, dispatch: Value, op: &str) -> Value {
    let addressed: Vec<Value> = dispatch
        .as_array()
        .unwrap()
        .iter()
        .map(|spec| spec["participant"].clone())
        .collect();
    // The composer's own body (`apps/fluid-web/src/composer/draft.ts`, `bodyOf`).
    json!({"author": author, "parts": [{"type": "text", "text": text}], "text": text,
           "addressed_to": addressed, "topics": [], "because": null,
           "action": "ask-participant", "dispatch": dispatch, "conversation": conversation,
           "op": op})
}

/// One addressee as the composer sends them, `extra` over its nulls.
fn who(participant: &str, extra: Value) -> Value {
    let mut spec = Map::new();
    for (key, value) in [
        ("participant", json!(participant)),
        ("runtime", Value::Null),
        ("model", Value::Null),
        ("effort", Value::Null),
        ("persona", Value::Null),
        ("new_instance", json!(false)),
        ("coordinate", json!(false)),
    ] {
        spec.insert(key.into(), value);
    }
    for (key, value) in extra.as_object().unwrap() {
        spec.insert(key.clone(), value.clone());
    }
    Value::Object(spec)
}

fn steps(ids: &Value) -> Vec<(Value, Value)> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1) = (s("owner"), s("c1"));
    let one = |name: &str, extra: Value| json!([who(&s(name), extra)]);
    let mut out: Vec<(Value, Value)> = Vec::new();
    let mut filed = post(&c1, &owner, "Tidy the cache", one("coach", json!({})), "k1");
    filed["topics"] = json!([s("t1"), s("t2"), s("t1")]);
    out.push((filed.clone(), json!({})));
    out.push((filed.clone(), json!({})));
    let mut other = filed.clone();
    other["text"] = json!("Tidy another cache");
    out.push((other, json!({})));
    // INSTRUCTION INTEGRITY: the receipt of words with CRLF, accents and an emoji, as both doors
    // received them (`received`).
    out.push((
        post(
            &c1,
            &owner,
            "## Ünïcödé\r\n\r\nDetermine whether adapting it — 😀 — is worth it.\r\n",
            one("coach", json!({})),
            "k-crlf",
        ),
        json!({}),
    ));
    let ask = |who_: &str, extra: Value, op: &str| {
        post(&c1, &owner, &format!("work {op}"), one(who_, extra), op)
    };
    out.push((
        ask(
            "checker",
            json!({"coordinate": true, "runtime": "codex", "model": "gpt-x", "effort": "high"}),
            "k2",
        ),
        json!({}),
    ));
    // A request that names its execution node, with a runtime and alone: recorded as it was said.
    out.push((
        ask("checker", json!({"runtime": "codex", "node": "devbox"}), "kn1"),
        json!({}),
    ));
    out.push((ask("coach", json!({"node": "devbox"}), "kn2"), json!({})));
    out.push((
        ask("coach", json!({"persona": "none", "model": "opus"}), "k3"),
        json!({}),
    ));
    out.push((
        ask(
            "coach",
            json!({"persona": format!("  {} ", s("chosen_p")), "effort": "low"}),
            "k4",
        ),
        json!({}),
    ));
    out.push((
        ask("coach", json!({"persona": s("review_p")}), "k5"),
        json!({}),
    ));
    out.push((
        post(
            &c1,
            &owner,
            "two of you",
            json!([
                who(&s("plain"), json!({})),
                who(&s("intake"), json!({"coordinate": true}))
            ]),
            "k6",
        ),
        json!({}),
    ));
    // Somebody other than the owner: no Persona they didn't name.
    out.push((
        post(
            &c1,
            &s("coach"),
            "please check",
            one("checker", json!({})),
            "k7",
        ),
        json!({}),
    ));
    out.push((ask("builder", json!({}), "k8"), json!({})));
    out.push((
        ask("builder", json!({}), "k9"),
        json!({"unavailable": ["claude"]}),
    ));
    out.push((
        ask("builder", json!({"model": "opus"}), "k10"),
        json!({"unavailable": ["claude"]}),
    ));
    out.push((ask("auto", json!({"effort": "max"}), "k11"), json!({})));
    out.push((ask("auto", json!({}), "k12"), json!({})));
    for (name, op) in [("several", "k13"), ("stale", "k14"), ("plain", "k15")] {
        out.push((ask(name, json!({}), op), json!({})));
    }
    // A declared default judged by what governs here requires: in full, and by reference only.
    let here = |conversation: &str, who_: &str, extra: Value, op: &str| {
        post(conversation, &owner, "check the page", one(who_, extra), op)
    };
    let lacks = json!({"lacks": {"claude": ["drive_browser"]}});
    out.push((
        here(&s("c4"), "builder", json!({"model": "m"}), "k16"),
        lacks.clone(),
    ));
    out.push((
        here(&s("c4"), "builder", json!({"model": "m"}), "k17"),
        json!({}),
    ));
    out.push((
        here(&s("c6"), "builder", json!({"model": "m"}), "k18"),
        lacks.clone(),
    ));
    // What the Persona carries requires, and nothing when the Persona isn't worn.
    let build = json!({"lacks": {"claude": ["build_ui"]}});
    out.push((
        here(&c1, "carried", json!({"model": "m"}), "k19"),
        build.clone(),
    ));
    out.push((
        here(
            &c1,
            "carried",
            json!({"model": "m", "persona": "none"}),
            "k20",
        ),
        build,
    ));
    // Record-only posts in a Magnet's Conversation (`message_context.post_refusal`): anybody but
    // the owner may post, and the owner may answer a question (`chose`, which `posting.chosen`
    // then checks). The owner's own asking or plain post there is the Conversation's managed
    // request, which this module forwards (`what_a_managed_request_forwards_writes_nothing`).
    out.push((note(&s("c5"), &s("coach"), "k21b", json!({})), json!({})));
    out.push((
        note(&s("c5"), &s("owner"), "k21e", json!({"replies_to": s("formed_post"),
            "chose": {"expectation": "opr-000000000000", "option": 0}})),
        json!({}),
    ));
    out.push((here(&s("c2"), "coach", json!({}), "k22"), json!({})));
    out.push((
        here("ent-000000000000", "coach", json!({}), "k23"),
        json!({}),
    ));
    let mut bare = here(&c1, "gem", json!({}), "k24");
    bare.as_object_mut().unwrap().remove("parts");
    bare["because"] = json!("said why");
    out.push((bare, json!({})));
    let mut unkeyed = here(&c1, "coach", json!({}), "k25");
    unkeyed.as_object_mut().unwrap().remove("op");
    unkeyed.as_object_mut().unwrap().remove("topics");
    out.push((unkeyed, json!({})));
    replies(ids, &mut out);
    permissions(ids, &mut out);
    requirements(ids, &mut out);
    execution_and_workspace(ids, &mut out);
    unaddressed(ids, &mut out);
    recorded(ids, &mut out);
    choices(ids, &mut out);
    out
}

/// Answers, withdrawals and their refusals: forms that close and resume work, questions asked
/// as their own posts, and an answer that also asks for work.
fn choices(ids: &Value, out: &mut Vec<(Value, Value)>) {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1) = (s("owner"), s("c1"));
    let on = |post: &str, chose: Value| json!({"replies_to": s(post), "chose": chose});
    let pick = |q: &str, option: i64| json!({"expectation": s(q), "option": option});
    let words = |q: &str| json!({"expectation": s(q)});
    let withdraw = |q: &str| json!({"expectation": s(q), "withdraw": true});
    let steps: Vec<(&str, String, Value)> = vec![
        ("c1", owner.clone(), on("formed_post", pick("formed_q0", 0))),
        ("c2", owner.clone(), on("formed_post", pick("formed_q0", 1))),
        ("c3", owner.clone(), on("formed_post", pick("formed_q1", 7))),
        (
            "c4",
            owner.clone(),
            on("formed_post", json!({"expectation": s("formed_q1"), "option": 1, "label": "yes"})),
        ),
        ("c5", s("coach"), on("formed_post", pick("formed_q1", 1))),
        ("c6", owner.clone(), on("done_result", pick("formed_q1", 1))),
        (
            "c7",
            owner.clone(),
            on("formed_post", json!({"expectation": s("formed_q1"), "option": 1,
                "label": "no, keep it"})),
        ),
        // In the owner's own words, asking back; blank words are no answer.
        (
            "c8",
            owner.clone(),
            json!({"replies_to": s("worded_post"), "chose": words("worded_q0"),
                   "text": "  ", "parts": [{"type": "text", "text": "  "}]}),
        ),
        (
            "c9",
            owner.clone(),
            json!({"replies_to": s("worded_post"), "chose": words("worded_q0"),
                   "text": "What does it cost?",
                   "parts": [{"type": "text", "text": "What does it cost?"}]}),
        ),
        ("c10", s("coach"), on("dropped_post", withdraw("dropped_q0"))),
        (
            "c11",
            owner.clone(),
            json!({"replies_to": s("dropped_post"), "chose": withdraw("dropped_q0"),
                   "dispatch": [who(&s("coach"), json!({}))]}),
        ),
        (
            "c12",
            owner.clone(),
            on("dropped_post", json!({"expectation": s("dropped_q0"), "withdraw": false})),
        ),
        (
            "c13",
            owner.clone(),
            on("dropped_post", json!({"expectation": s("dropped_q0"), "withdraw": true,
                "option": 0})),
        ),
        ("c14", owner.clone(), on("dropped_post", withdraw("dropped_q0"))),
        ("c15", owner.clone(), on("dropped_post", withdraw("dropped_q0"))),
        ("c16", owner.clone(), on("handed_form_post", pick("handed_form_q0", 0))),
        ("c17", owner.clone(), on("single_post", pick("single", 1))),
        ("c18", owner.clone(), on("single_post", withdraw("single"))),
        ("c19", owner.clone(), on("bare_post", pick("bare", 0))),
        ("c20", owner.clone(), on("bare_post", withdraw("ordinary"))),
        ("c21", owner.clone(), on("bare_post", json!({"expectation": "opr-000000000000"}))),
        ("c22", owner.clone(), on("bare_post", json!("yes"))),
        ("c23", owner.clone(), on("single2_post", pick("bare", 0))),
        // The last answer closing a form under managed work that may not be carried: 400
        // `Refused`, nothing written, so asked again it is answered the same.
        ("c25", owner.clone(), on("managed_post", pick("managed_q0", 0))),
        ("c25", owner.clone(), on("managed_post", pick("managed_q0", 0))),
    ];
    for (op, author, extra) in steps {
        out.push((note(&c1, &author, op, extra), json!({})));
    }
    decided(ids, out);
    // An answer that also asks the carrier on.
    let mut asking = reply(
        &c1,
        &owner,
        &s("single2_post"),
        json!([who(&s("coach"), json!({}))]),
        "c24",
    );
    asking["chose"] = pick("single2", 0);
    out.push((asking, json!({})));
}

/// Choices about findings, answers about empty runs and a run's permission question.
fn decided(ids: &Value, out: &mut Vec<(Value, Value)>) {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1, coach) = (s("owner"), s("c1"), s("coach"));
    let on = |post: &str, chose: Value| json!({"replies_to": s(post), "chose": chose});
    let pick = |q: &str, option: i64| json!({"expectation": s(q), "option": option});
    let each = |q: &str, pairs: &[(&str, &str)]| {
        let selections: serde_json::Map<String, Value> = pairs
            .iter()
            .map(|(finding, choice)| {
                let finding = if finding.starts_with('f') { s(finding) } else { (*finding).into() };
                (finding, json!(choice))
            })
            .collect();
        json!({"expectation": s(q), "option": 3, "selections": selections})
    };
    let with = |q: &str, option: i64, selections: Value| {
        json!({"expectation": s(q), "option": option, "selections": selections})
    };
    let steps: Vec<(&str, String, Value)> = vec![
        ("d1", coach.clone(), on("multi_post", pick("multi", 0))),
        ("d2", owner.clone(), on("multi_post", pick("multi", 9))),
        ("d3", owner.clone(), on("multi_post", with("multi", 0, json!({"x": "pursue"})))),
        ("d4", owner.clone(), on("multi_post", pick("multi", 3))),
        ("d5", owner.clone(), on("multi_post", each("multi", &[("ent-1", "pursue")]))),
        ("d6", owner.clone(), on("multi_post", each("multi", &[("f1", "later")]))),
        ("d7", owner.clone(), on("multi_post", with("multi", 3, json!("pursue")))),
        (
            "d8",
            owner.clone(),
            on("multi_post", each("multi", &[("f2", "dismiss"), ("f1", "pursue")])),
        ),
        // The same choice again is answered with the first; another is refused.
        (
            "d9",
            owner.clone(),
            on("multi_post", each("multi", &[("f1", "pursue"), ("f2", "dismiss")])),
        ),
        ("d10", owner.clone(), on("multi_post", pick("multi", 1))),
        ("d11", owner.clone(), on("overlap_post", pick("overlap", 0))),
        ("d12", owner.clone(), on("alone_post", pick("alone", 1))),
        ("d13", owner.clone(), on("taken_back_post",
            json!({"expectation": s("taken_back"), "withdraw": true}))),
        ("d14", owner.clone(), on("taken_back_post", pick("taken_back", 0))),
        // Words alone choose nothing, and a decision with no findings takes no selections.
        ("d15", owner.clone(), on("overlap_post", json!({"expectation": s("overlap")}))),
        ("d16", owner.clone(), on("single_post", with("single", 0, json!({})))),
        // Empty runs: only the person asked starts anything, once.
        ("d17", coach.clone(), on("empty_post", pick("empty", 0))),
        ("d18", owner.clone(), on("empty_post", pick("empty", 0))),
        ("d19", owner.clone(), on("empty_post", pick("empty", 0))),
        ("d19b", owner.clone(), on("refused_post", pick("refused", 0))),
        ("d20", owner.clone(), on("parked_post", pick("parked", 1))),
        ("d21", owner.clone(), on("parked_post", pick("parked", 0))),
        // A running run's permission question, answered once.
        ("d22", coach.clone(), on("asking_post", pick("asking_q0", 0))),
        ("d23", owner.clone(), on("asking_post", pick("asking_q0", 0))),
        ("d24", owner.clone(), on("asking_post", pick("asking_q0", 1))),
        // One whose run stopped waiting: closed, by nobody, and said so.
        ("d25", coach.clone(), on("gave_up_post", pick("gave_up_q0", 0))),
        ("d26", owner.clone(), on("gave_up_post", pick("gave_up_q0", 0))),
        (
            "d27",
            owner.clone(),
            on("gave_up_post", json!({"expectation": s("gave_up_q0"), "withdraw": true})),
        ),
    ];
    for (op, author, extra) in steps {
        out.push((note(&c1, &author, op, extra), json!({})));
    }
}

/// The composer's body for a post that only records, `extra` over it.
fn note(conversation: &str, author: &str, op: &str, extra: Value) -> Value {
    let words = format!("noted {op}");
    let mut body = json!({"author": author, "parts": [{"type": "text", "text": words.clone()}],
        "text": words, "addressed_to": [], "topics": [], "because": null,
        "action": "record-only", "dispatch": [], "conversation": conversation, "op": op});
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

/// Posts that only record: references among their words, what they ignore, and an answer to a
/// question asked under work.
fn recorded(ids: &Value, out: &mut Vec<(Value, Value)>) {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1, c4) = (s("owner"), s("c1"), s("c4"));
    let referred = json!([
        {"type": "text", "text": "see "},
        {"type": "topic", "ref": s("t1"), "text": "#Caching"},
        {"type": "turn", "ref": s("done_result"), "text": "#9"},
        {"type": "conversation", "ref": c4.clone(), "text": "#Browser"},
        {"type": "acquired", "ref": "adm-0123456789ab", "text": "a file"},
        {"type": "text", "text": " and #Caching"}
    ]);
    let steps = [
        ("n1", &c1, &owner, json!({})),
        (
            "n2",
            &c1,
            &owner,
            json!({"parts": referred.clone(), "topics": [s("t1")], "addressed_to": [s("coach")],
                   "because": "worth keeping"}),
        ),
        (
            "n3",
            &c1,
            &owner,
            json!({"dispatch": [who(&s("coach"), json!({}))], "governed": []}),
        ),
        ("n4", &c1, &owner, json!({"governed": [s("discipline")]})),
        ("n5", &c1, &owner, json!({"parts": [], "text": ""})),
        ("n6", &c1, &s("coach"), json!({"replies_to": s("away_turn")})),
        ("n7", &c1, &owner, json!({"replies_to": s("question2"), "text": "yes"})),
        ("n8", &c4, &owner, json!({"dispatch": null})),
        // A reply to what isn't a Turn is recorded as Python records it: a link to whatever id.
        ("n11", &c1, &owner, json!({"replies_to": c4.clone()})),
        ("n12", &c1, &owner, json!({"replies_to": "ent-000000000000"})),
        ("n13", &c1, &owner, json!({"replies_to": s("t1")})),
        ("n14", &c1, &owner, json!({"replies_to": owner.clone()})),
        // Object references: each refusal Python words, in the order it asks.
        ("o1", &c1, &owner, json!({"parts": [{"type": "object", "ref": s("silent"), "key": "k", "exact": {}}]})),
        ("o2", &c1, &owner, json!({"parts": [{"type": "object"}]})),
        ("o3", &c1, &owner, json!({"parts": [{"type": "object", "ref": s("silent"), "key": "k", "exact": "exact:v:-:k", "text": "x", "about": {"kind": "chart", "number": "7"}}]})),
        ("o4", &c1, &owner, json!({"parts": [{"type": "object", "ref": s("silent"), "key": "k", "exact": "exact:v:-:k", "text": "x", "about": {"kind": "chart", "bogus": 1}}]})),
        ("o5", &c1, &owner, json!({"parts": [{"type": "object", "ref": "ent-000000000000", "key": "k", "exact": "exact:v:-:k", "text": "x", "about": {}}]})),
        ("o6", &c1, &owner, json!({"parts": [{"type": "object", "ref": c4.clone(), "key": "k", "exact": "exact:v:-:k", "text": "x", "about": {}}]})),
        ("o7", &c1, &owner, json!({"parts": [{"type": "object", "ref": s("silent"), "key": "k", "exact": "nonsense", "text": "x", "about": {}}]})),
        ("o8", &c1, &owner, json!({"parts": [{"type": "object", "ref": s("silent"), "key": "k", "exact": "live:silent:k", "text": "x", "about": {}}]})),
        ("o9", &c1, &owner, json!({"parts": [{"type": "object", "ref": s("silent"), "key": "k", "exact": "exact:v:-:other", "text": "x", "about": {}}]})),
        ("o11", &c1, &owner, json!({"parts": [{"type": "object", "ref": s("silent"), "key": "k", "exact": "exact:v:-:k", "text": "x", "about": {"title": "\u{e9}\"\\u{1b}"}, "extra": 1}]})),
        ("o12", &c1, &owner, json!({"parts": [{"type": "object", "ref": s("silent"), "key": "k", "exact": "exact:v:-:k", "text": "x", "about": {"title": "t".repeat(201)}}]})),
        ("o13", &c1, &owner, json!({"parts": [{"type": "object", "ref": s("silent"), "key": "k", "exact": "exact:v:-:k", "text": "x", "about": {"title": "\u{1b}".repeat(200), "kind": "k"}}]})),
        ("n2", &c1, &owner, json!({"parts": referred, "topics": [s("t1")],
             "addressed_to": [s("coach")], "because": "worth keeping"})),
    ];
    for (op, conversation, author, extra) in steps {
        out.push((note(conversation, author, op, extra), json!({})));
    }
    // The plain shape, and references in a post that asks for work.
    out.push((
        json!({"conversation": c1.clone(), "author": owner.clone(), "text": "plainly",
               "action": "record-only", "op": "n9"}),
        json!({}),
    ));
    let mut referring = post(&c1, &owner, "unused", json!([who(&s("coach"), json!({}))]), "n10");
    referring["parts"] = json!([
        {"type": "text", "text": "carry on from "},
        {"type": "turn", "ref": s("done_result"), "text": "#9"}
    ]);
    out.push((referring, json!({})));
}

/// Posts that attach staged bytes (`staged`, as Python's staging answered them): submitted in the
/// post's own transaction, once per crossing; a ref whose bytes never arrived is refused.
fn attaching(ids: &Value, staged: &[Value], out: &mut Vec<(Value, Value)>) {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1) = (s("owner"), s("c1"));
    let of = |at: usize| -> Value {
        let answer: Value = serde_json::from_str(staged[at]["answer"].as_str().unwrap()).unwrap();
        answer["staged"].clone()
    };
    // The composer's part (`draft.ts`, `attachedParts`).
    let part = |at: usize, kind: &str, media: Value, name: &str| {
        json!({"type": kind, "ref": of(at), "media_type": media, "alt": name})
    };
    let words = json!({"type": "text", "text": "attached"});
    let never = format!("sha256:{}", "0".repeat(64));
    let steps = [
        (
            "at1",
            json!({"parts": [words, part(0, "image", json!("image/png"), "shot.png")]}),
        ),
        (
            "at2",
            json!({"parts": [part(1, "file", json!("text/markdown; charset=utf-8"), "notes é.md"),
                             part(2, "file", json!("application/pdf"), "page.pdf"),
                             part(3, "file", Value::Null, "opaque.bin")], "text": ""}),
        ),
        // The same bytes again, claimed to be what they are not: a crossing of their own.
        (
            "at3",
            json!({"parts": [part(4, "image", json!("image/png"), "plain.png"),
                             part(0, "file", json!("text/plain"), "again.txt"),
                             {"type": "file", "ref": of(5)}], "topics": [s("t1")]}),
        ),
        (
            "at4",
            json!({"parts": [words, {"type": "file", "ref": never, "alt": "lost"}]}),
        ),
        (
            "at5",
            json!({"parts": [words, {"type": "file", "ref": "sha256:zz", "alt": "bad"}]}),
        ),
        (
            "at1",
            json!({"parts": [words, part(0, "image", json!("image/png"), "shot.png")]}),
        ),
    ];
    for (op, extra) in steps {
        out.push((note(&c1, &owner, op, extra), json!({})));
    }
    let mut asking = post(&c1, &owner, "read this", json!([who(&s("coach"), json!({}))]), "at6");
    asking["parts"] = json!([
        {"type": "text", "text": "read this"},
        part(6, "file", json!("application/json"), "data.json")
    ]);
    out.push((asking, json!({})));
}

/// Replies and references to deleted material, and anchor parts: refused and recorded in Python's
/// words.
fn quoting(ids: &Value, out: &mut Vec<(Value, Value)>) {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1, c4, c5) = (s("owner"), s("c1"), s("c4"), s("c5"));
    let anchor = |k: &str| json!({"type": "anchor", "ref": s(k)});
    let words = json!({"type": "text", "text": "about that"});
    let gone = json!({"type": "turn", "ref": s("gone"), "text": "#gone"});
    let steps = [
        ("q1", &c1, json!({"replies_to": s("gone")})),
        ("q2", &c1, json!({"parts": [words, gone]})),
        ("q3", &c1, json!({"replies_to": s("quoted"),
              "parts": [anchor("quoted_anchor"), words]})),
        ("q3", &c1, json!({"replies_to": s("quoted"),
              "parts": [anchor("quoted_anchor"), words]})),
        ("q4", &c1, json!({"replies_to": s("silent"),
              "parts": [anchor("quoted_anchor"), words]})),
        ("q5", &c4, json!({"replies_to": s("quoted"),
              "parts": [anchor("quoted_anchor"), words]})),
        ("q6", &c4, json!({"replies_to": s("linked"),
              "parts": [anchor("linked_anchor"), words]})),
        ("q7", &c1, json!({"parts": [anchor("quoted_anchor"), words]})),
        ("q8", &c1, json!({"replies_to": s("quoted"),
              "parts": [anchor("quoted_anchor"), anchor("linked_anchor")]})),
        ("q9", &c1, json!({"replies_to": s("quoted"),
              "parts": [{"type": "anchor", "ref": s("quoted")}, words]})),
        ("q10", &c1, json!({"replies_to": s("quoted"),
              "parts": [{"type": "anchor", "ref": "ent-000000000000"}]})),
        ("q11", &c1, json!({"parts": [anchor("gone_anchor"), words], "replies_to": s("quoted")})),
        ("q12", &c1, json!({"replies_to": s("gone"),
              "parts": [anchor("gone_anchor"), words]})),
        // Owner's anchored comment in a Magnet's Conversation: valid passes `post_refusal` and
        // records natively; invalid anchor refuses natively. (With `governed` it is a managed
        // request, which is forwarded: `what_a_managed_request_forwards_writes_nothing`.)
        ("q13", &c5, json!({"replies_to": s("magnet_post"),
              "parts": [anchor("magnet_anchor"), words]})),
        ("q14", &c5, json!({"replies_to": s("magnet_post"),
              "parts": [anchor("quoted_anchor"), words]})),
        ("q15", &c5, json!({"replies_to": s("magnet_post"),
              "parts": [{"type": "anchor", "ref": "ent-000000000000"}, words]})),
    ];
    for (op, conversation, extra) in steps {
        out.push((note(conversation, &owner, op, extra), json!({})));
    }
}

/// Each step with its moment and the ids it may mint.
fn numbered(out: Vec<(Value, Value)>) -> Vec<Value> {
    out.into_iter()
        .enumerate()
        .map(|(n, (body, judge))| {
            json!({"body": body, "judge": judge, "at": T0 + n as f64,
                   "ids": (0..24).map(|i| format!("id-{n:04}-{i}")).collect::<Vec<_>>()})
        })
        .collect()
}

/// The composer's body for a post addressed to nobody, `extra` over it.
fn ask_mentis(conversation: &str, author: &str, op: &str, extra: Value) -> Value {
    let words = format!("someone {op}");
    let mut body = json!({"author": author, "parts": [{"type": "text", "text": words.clone()}],
        "text": words, "addressed_to": [], "topics": [], "because": null,
        "action": "ask-mentis", "dispatch": [], "conversation": conversation, "op": op});
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

/// Requests addressed to nobody: permissions, governing material, joining the Conversation,
/// replies that hand nothing on, and refusals.
fn unaddressed(ids: &Value, out: &mut Vec<(Value, Value)>) {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1, c4) = (s("owner"), s("c1"), s("c4"));
    let steps = [
        ("a1", &c1, &owner, json!({})),
        ("a2", &c4, &owner, json!({})),
        (
            "a3",
            &c1,
            &owner,
            json!({"ask_mentis": {"follow_up": {"depth": 3}, "coordinate": false}}),
        ),
        ("a4", &c1, &owner, json!({"ask_mentis": {"reach": "work", "coordinate": true}})),
        ("a5", &c1, &owner, json!({"ask_mentis": {"follow_up": null}})),
        ("a6", &c1, &owner, json!({"ask_mentis": {}})),
        ("a7", &c1, &owner, json!({"ask_mentis": "all"})),
        ("a8", &c1, &owner, json!({"ask_mentis": {"zeal": 1, "also": 2}})),
        ("a9", &c1, &owner, json!({"ask_mentis": {"reach": "conversation"}})),
        ("a10", &c1, &owner, json!({"ask_mentis": {"coordinate": "yes"}})),
        // Run consent was retired on 2026-12-10: naming it is refused (422), whatever its value.
        ("a11", &c1, &owner, json!({"ask_mentis": {"consent": {"mode": "task"}}})),
        ("a12", &c1, &owner, json!({"ask_mentis": {"follow_up": {"depth": 1, "more": 2}}})),
        ("a13", &c1, &owner, json!({"ask_mentis": {"follow_up": {"depth": 0}}})),
        ("a14", &c1, &s("coach"), json!({"ask_mentis": {"coordinate": true}})),
        ("a15", &c1, &s("coach"), json!({})),
        ("a16", &c1, &owner, json!({"governed": [s("discipline")]})),
        ("a17", &c1, &owner, json!({"governed": []})),
        ("a18", &c1, &owner, json!({"governed": ["ent-000000000000"]})),
        ("a19", &c1, &owner, json!({"replies_to": s("silent")})),
        ("a20", &c1, &owner, json!({"replies_to": s("question")})),
        ("a21", &c1, &owner, json!({"replies_to": s("done_result"), "governed": []})),
        ("a22", &c1, &owner, json!({"topics": [s("t1")], "because": "why"})),
        // A reply the record hands straight to open work: resumed with it, or left for a run
        // that has yet to start.
        ("a23", &c1, &owner, json!({"replies_to": s("done_result")})),
        // The same, saying what the work may do.
        (
            "a26",
            &c1,
            &owner,
            json!({"replies_to": s("ordinary_turn"), "ask_mentis": {"follow_up": {"depth": 1}}}),
        ),
        ("a24", &c1, &owner, json!({"replies_to": s("ordinary_turn")})),
        (
            "a25",
            &c1,
            &owner,
            json!({"replies_to": s("wondering_turn"), "ask_mentis": {"follow_up": "unrestricted"}}),
        ),
        ("a1", &c1, &owner, json!({})),
    ];
    for (op, conversation, author, extra) in steps {
        out.push((ask_mentis(conversation, author, op, extra), json!({})));
    }
}

/// One reply asking for work: the composer's body with the post it answers.
fn reply(
    conversation: &str,
    author: &str,
    to: &str,
    dispatch: Value,
    op: &str,
) -> Value {
    let mut body = post(conversation, author, &format!("then {op}"), dispatch, op);
    body["replies_to"] = json!(to);
    body
}

/// The replies: each way a reply continues work, or doesn't.
fn replies(ids: &Value, out: &mut Vec<(Value, Value)>) {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1) = (s("owner"), s("c1"));
    let mut ask = |to: &str, specs: &[(&str, Value)], op: &str, judge: Value| {
        let dispatch: Vec<Value> = specs
            .iter()
            .map(|(name, extra)| who(&s(name), extra.clone()))
            .collect();
        out.push((
            reply(&c1, &owner, &s(to), Value::from(dispatch), op),
            judge,
        ));
    };
    let plain = || json!({});
    let organise = || json!({"coordinate": true});
    ask("ordinary_turn", &[("coach", plain())], "r1", plain());
    ask("ordinary_turn", &[("coach", organise())], "r2", plain());
    ask("authorised_turn", &[("coach", plain())], "r3", plain());
    ask("done_result", &[("coach", plain())], "r4", plain());
    ask("follow", &[("coach", plain())], "r5", plain());
    ask("done_result", &[("checker", plain())], "r6", plain());
    let lacks = json!({"lacks": {"claude": ["build_ui"]}});
    ask("governed_result", &[("builder", plain())], "r7", lacks.clone());
    ask("governed_result", &[("builder", plain())], "r8", plain());
    ask("loose_result", &[("builder", plain())], "r9", lacks);
    ask("stated_turn", &[("auto", plain())], "r10", plain());
    ask("question", &[("coach", plain())], "r11", plain());
    ask("question", &[("coach", plain())], "r12", plain());
    ask("both", &[("checker", plain())], "r13", plain());
    ask("both", &[("coach", plain()), ("checker", plain())], "r14", plain());
    ask("both", &[("checker", organise())], "r15", plain());
    ask("handed", &[("checker", plain())], "r16", plain());
    ask("handed", &[("coach", plain())], "r17", plain());
    ask("away_turn", &[("coach", plain())], "r18", plain());
    ask("review_turn", &[("checker", plain())], "r19", plain());
    ask("done_result", &[("checker", json!({"runtime": "codex"}))], "r20", plain());
    ask(
        "authorised_turn",
        &[("coach", organise()), ("builder", json!({"effort": "high"}))],
        "r21",
        plain(),
    );
    ask("plain_question", &[("coach", plain())], "r24", plain());
    // The same reply again is the same post.
    let again = out.iter().find(|(body, _)| body["op"] == "r4").unwrap().clone();
    out.push(again);
    // Somebody other than the owner, and a reply to a post that asked nothing.
    out.push((
        reply(
            &c1,
            &s("coach"),
            &s("ordinary_turn"),
            json!([who(&s("checker"), json!({}))]),
            "r22",
        ),
        json!({}),
    ));
    out.push((
        reply(
            &c1,
            &owner,
            &s("silent"),
            json!([who(&s("coach"), json!({}))]),
            "r23",
        ),
        json!({}),
    ));
}

/// What an author says the work may do, on new work and on replies: authority, follow-up and
/// governing material, accepted and refused; the retired run consent, refused.
fn permissions(ids: &Value, out: &mut Vec<(Value, Value)>) {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1) = (s("owner"), s("c1"));
    let lacks = json!({"lacks": {"claude": ["build_ui", "drive_browser"]}});
    let said = [
        ("p1", None, "coach", json!({"follow_up": "ask"})),
        ("p2", None, "coach", json!({"follow_up": "unrestricted"})),
        ("p3", None, "coach", json!({"follow_up": {"depth": 2, "more": true}})),
        ("p4", None, "coach", json!({"follow_up": {"depth": 0}})),
        ("p5", None, "coach", json!({"follow_up": "sometimes"})),
        // Run consent was retired on 2026-12-10: a spec naming it is refused (422).
        ("p7", None, "coach", json!({"consent": {"mode": "all"}})),
        (
            "p10",
            None,
            "coach",
            json!({"authority": ["write_source", "coordinate", "write_source"]}),
        ),
        ("p11", None, "coach", json!({"authority": [], "coordinate": true})),
        ("p12", None, "coach", json!({"authority": ["delegate", "respond"]})),
        ("p13", None, "coach", json!({"authority": ["rule"]})),
        ("p14", None, "builder", json!({"model": "m", "governed": [s("discipline"), ""]})),
        ("p15", None, "builder", json!({"model": "m", "governed": []})),
        ("p16", None, "coach", json!({"governed": ["ent-000000000000"]})),
        // On a reply: each word reaches the continued work, and silence inherits.
        ("p17", Some("authorised_turn"), "coach", json!({"authority": []})),
        ("p18", Some("ordinary_turn"), "coach", json!({"follow_up": "ask"})),
        ("p20", Some("loose_result"), "builder", json!({"governed": []})),
        ("p21", Some("governed_result"), "builder", json!({"governed": [s("discipline")]})),
        ("p22", Some("both"), "checker", json!({"authority": ["coordinate"]})),
        ("p23", Some("both"), "checker", json!({"follow_up": "unrestricted"})),
        ("p24", Some("parent_turn"), "coach", json!({"authority": ["respond"], "coordinate": true})),
        // Task Gravity said on work with a run open.
        ("p25", Some("running_turn"), "coach", json!({"follow_up": "unrestricted"})),
    ];
    for (op, to, carrier, extra) in said {
        let dispatch = json!([who(&s(carrier), extra)]);
        let body = match to {
            Some(to) => reply(&c1, &owner, &s(to), dispatch, op),
            None => post(&c1, &owner, &format!("work {op}"), dispatch, op),
        };
        let judge = if carrier == "builder" { lacks.clone() } else { json!({}) };
        out.push((body, judge));
    }
}

/// What an author says of execution mode, repository, and reach: validated, accepted and refused.
fn execution_and_workspace(ids: &Value, out: &mut Vec<(Value, Value)>) {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1) = (s("owner"), s("c1"));
    let lacks = json!({"lacks": {"claude": ["build_ui", "drive_browser"]}});
    let said = [
        ("ew1", None, "coach", json!({"execution_mode": "sandboxed"})),
        (
            "ew2",
            None,
            "coach",
            json!({"execution_mode": "unrestricted-host", "execution_mode_ack": "unrestricted-host/v1"}),
        ),
        ("ew3", None, "coach", json!({"execution_mode": "unrestricted-host"})),
        ("ew4", None, "coach", json!({"execution_mode": "container"})),
        ("ew5", None, "coach", json!({"execution_mode": "magic"})),
        ("ew6", None, "coach", json!({"repository": {"path": "/work/mentis"}})),
        ("ew7", None, "coach", json!({"repository": "/work/mentis/src"})),
        ("ew8", None, "coach", json!({"repository": {"base": "mentis-base"}})),
        ("ew9", None, "coach", json!({"repository": {"path": "relative/path"}})),
        ("ew10", None, "coach", json!({"repository": {"path": ""}})),
        ("ew11", None, "coach", json!({"reach": "work"})),
        ("ew12", None, "coach", json!({"reach": "conversation"})),
        ("ew13", None, "coach", json!({"reach": "everything"})),
        (
            "ew14",
            Some("ordinary_turn"),
            "coach",
            json!({"repository": {"path": "/work/repo"}, "reach": "work"}),
        ),
        (
            "ew15",
            Some("ordinary_turn"),
            "coach",
            json!({"execution_mode": "sandboxed"}),
        ),
        // A directory is recorded as this platform's `os.path` writes it: each of these is
        // judged and normalised differently by `ntpath` and `posixpath`.
        (
            "ew17",
            None,
            "coach",
            json!({"repository": {"path": " \t/work//mentis/./src/../docs/ \u{1f}"}}),
        ),
        (
            "ew18",
            None,
            "coach",
            json!({"repository": "C:/Work/Mentis\\..\\MARS\\."}),
        ),
        (
            "ew19",
            None,
            "coach",
            json!({"repository": {"path": "\\\\server\\share\\a\\..\\b\\"}}),
        ),
        (
            "ew20",
            None,
            "coach",
            json!({"repository": {"path": "C:relative"}}),
        ),
        ("ew21", None, "coach", json!({"repository": "//host/share"})),
        (
            "ew22",
            None,
            "coach",
            json!({"repository": {"path": "\\rooted\\..\\.."}}),
        ),
        (
            "ew23",
            None,
            "coach",
            json!({"repository": {"path": "  ", "base": " mentis-base "}}),
        ),
    ];
    for (op, to, carrier, extra) in said {
        let dispatch = json!([who(&s(carrier), extra)]);
        let body = match to {
            Some(to) => reply(&c1, &owner, &s(to), dispatch, op),
            None => post(&c1, &owner, &format!("work {op}"), dispatch, op),
        };
        let judge = if carrier == "builder" { lacks.clone() } else { json!({}) };
        out.push((body, judge));
    }
    // Somebody other than the owner choosing wider than sandboxed: refused.
    let non_owner_post = post(
        &c1,
        &s("coach"),
        "non-owner choosing host",
        json!([who(
            &s("checker"),
            json!({"execution_mode": "unrestricted-host", "execution_mode_ack": "unrestricted-host/v1"})
        )]),
        "ew16",
    );
    out.push((non_owner_post, json!({})));
}

/// What an author says of what the work requires: stated requirements, difficulty, requires,
/// advisory tier and authority sensitivity on new work and replies, accepted and refused.
fn requirements(ids: &Value, out: &mut Vec<(Value, Value)>) {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1) = (s("owner"), s("c1"));
    let lacks = json!({"lacks": {"claude": ["build_ui", "drive_browser"]}});
    let said = [
        ("req1", None, "coach", json!({"requires": ["drive_browser"]})),
        ("req2", None, "coach", json!({"difficulty": "mechanical"})),
        ("req3", None, "coach", json!({"difficulty": "complex"})),
        ("req4", None, "coach", json!({"advisory_tier": "economy"})),
        ("req5", None, "coach", json!({"advisory_tier": "frontier"})),
        ("req6", None, "coach", json!({"advisory_tier": "invalid"})),
        ("req7", None, "coach", json!({"authority_sensitive": true})),
        ("req8", None, "coach", json!({"authority_sensitive": "not_a_bool"})),
        (
            "req9",
            None,
            "coach",
            json!({"solution": "clean", "reasoning": "deep", "relation": "new"}),
        ),
        ("req10", None, "coach", json!({"exploratory": true, "done_when": "found"})),
        ("req11", None, "coach", json!({"solution": "magic"})),
        ("req12", None, "coach", json!({"relation_ref": ["ent-000000000000"]})),
        ("req13", Some("ordinary_turn"), "coach", json!({"difficulty": "routine"})),
        ("req14", Some("ordinary_turn"), "coach", json!({"relation": "continues"})),
        ("req15", Some("ordinary_turn"), "coach", json!({"requires": ["build_ui"]})),
        ("req16", Some("ordinary_turn"), "builder", json!({"advisory_tier": "coding"})),
    ];
    for (op, to, carrier, extra) in said {
        let dispatch = json!([who(&s(carrier), extra)]);
        let body = match to {
            Some(to) => reply(&c1, &owner, &s(to), dispatch, op),
            None => post(&c1, &owner, &format!("work {op}"), dispatch, op),
        };
        let judge = if carrier == "builder" { lacks.clone() } else { json!({}) };
        out.push((body, judge));
    }
}

#[test]
fn an_agent_post_is_recorded_as_python_s_door_records_it() {
    let (base, mut ids) = seeded("parity");
    let of = |k: &str| ids[k].as_str().unwrap().to_owned();
    let quoted: Value = serde_json::from_str(&side(&[
        "quoted",
        base.to_str().unwrap(),
        &of("owner"),
        &of("c1"),
        &of("c4"),
        &of("c5"),
    ]))
    .unwrap();
    for (key, value) in quoted.as_object().unwrap() {
        ids[key] = value.clone();
    }
    // The bytes are staged before the copies, so both doors hold them.
    let staged: Vec<Value> =
        serde_json::from_str(&side(&["stage", base.to_str().unwrap()])).unwrap();
    let (a, b) = (base.with_file_name("python"), base.with_file_name("rust"));
    copy(&base, &a);
    copy(&base, &b);
    let mut bodies = steps(&ids);
    quoting(&ids, &mut bodies);
    attaching(&ids, &staged, &mut bodies);
    let steps = numbered(bodies);
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let mut judged = 0;
    for (i, step) in steps.iter().enumerate() {
        let (mut rust, asked) = rust_answer(&writer, &b, step);
        judged += usize::from(asked);
        // (Python's side answers a Conversation that may not be written with its status alone.)
        if rust["status"] == 409 && python_says[i].get("body").is_none() {
            rust = json!({"status": 409});
        }
        assert_eq!(python_says[i], rust, "step {i}: {step}");
        println!(
            "step {i} {}: {} {}",
            step["body"]["op"], rust["status"], rust["body"]["error"]
        );
    }
    drop(writer);
    task.join();
    assert!(judged >= 6, "the declared defaults were judged: {judged}");
    same_rows(&a, &b);
    // What the choices started is dispatched from the record: a pursued finding by the carrier
    // designated for requests addressed to nobody, on a runtime that can call Mentis; a retried
    // request as it was asked.
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let pursued = mentis_server::mars::admission::read(&writer, &b, ids["f1"].as_str().unwrap()).unwrap();
    assert_eq!(pursued.participant, ids["intake"].as_str().unwrap());
    assert_eq!(pursued.requires, ["call_mentis_tools"]);
    assert!(pursued.persona.is_some());
    let retried = mentis_server::mars::admission::read(&writer, &b, ids["empty_work"].as_str().unwrap()).unwrap();
    assert_eq!(retried.participant, ids["coach"].as_str().unwrap());
    assert_eq!(retried.model.as_deref(), Some("m-1"));
    assert_eq!(retried.effort.as_deref(), Some("high"));
    drop(writer);
    task.join();
    // The replies took every path they are here for, in the record both doors wrote alike.
    let written = rows(&b);
    let acts = &written["operational"];
    for mark in [
        "continues the author's authorised request",
        "continues the author's request",
        "governed_continues",
        "continued-bound",
        "in_reply_to",
        "inherited_tier",
        "reconciled_from",
        "record-only",
        "attached by its author to this Turn",
        "work-resumed",
        "decision-answered",
        "asked-back",
        "follow-up-attached",
        "work-pursued",
        "work-dismissed",
        "work-retried",
        "work-parked",
        "chosen_in",
        "repository",
        "execution_mode",
        "reach",
    ] {
        let mark = if mark == "continued-bound" {
            // `constraint_of` of a runtime kept from the work continued.
            "\\\"continues\\\": \\\"opr-"
        } else {
            mark
        };
        assert!(
            acts.iter().any(|row| row.contains(mark)),
            "a reply recorded {mark}"
        );
    }
    assert_eq!(
        acts.iter()
            .filter(|row| row.contains("\"expectation-met\"") && row.contains("reconciled_from"))
            .count(),
        2,
        "both answered questions let the claim they held be recorded met"
    );
    assert_eq!(
        acts.iter()
            .filter(|row| row.contains("\"work-resumed\"") && row.contains("decision-form-closed"))
            .count(),
        4,
        "each closed form resumed its work once"
    );
    assert!(
        acts.iter()
            .any(|row| row.contains("\"work-resumed\"") && row.contains("follow-up")),
        "a handed reply resumed the work it follows up"
    );
    assert!(
        python_says
            .iter()
            .any(|said| said["answer"]["operation"]["requirement_warnings"].is_array()),
        "a reply was warned of what it keeps"
    );
}

#[test]
fn a_request_nobody_is_designated_to_carry_stays_owed_as_python_records_it() {
    for carriers in ["none", "several", "stale"] {
        let (base, ids) = seeded_with(carriers, carriers);
        let s = |k: &str| ids[k].as_str().unwrap().to_owned();
        let (a, b) = (base.with_file_name("python"), base.with_file_name("rust"));
        copy(&base, &a);
        copy(&base, &b);
        // Then a finding the owner chooses to pursue: carried by the designated carrier, or
        // chosen and unassigned.
        let mut chosen = note(&s("c1"), &s("owner"), "u2", json!({}));
        chosen["replies_to"] = json!(s("alone_post"));
        chosen["chose"] = json!({"expectation": s("alone"), "option": 0});
        let steps = numbered(vec![
            (ask_mentis(&s("c1"), &s("owner"), "u1", json!({})), json!({})),
            (chosen, json!({})),
        ]);
        let file = base.with_file_name("steps.json");
        std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
        let python_says: Vec<Value> = serde_json::from_str(&side(&[
            "run",
            a.to_str().unwrap(),
            file.to_str().unwrap(),
        ]))
        .unwrap();
        let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
        let (rust, _) = rust_answer(&writer, &b, &steps[0]);
        assert_eq!(python_says[0], rust, "{carriers}");
        assert_eq!(rust["answer"]["operation"]["unresolved"], true, "{carriers}: {rust}");
        assert_eq!(rust["dispatch"], json!([]), "{carriers}");
        let (rust, _) = rust_answer(&writer, &b, &steps[1]);
        assert_eq!(python_says[1], rust, "{carriers}");
        assert_eq!(
            rust["answer"]["operation"]["reconsidered"]["started"][0]["assigned"],
            false,
            "{carriers}: {rust}"
        );
        drop(writer);
        task.join();
        same_rows(&a, &b);
    }
}

/// The owner's answer whose work Fluid routed under a Magnet definition Python calls unreadable:
/// retrying it after empty runs (`retry_if_chosen`'s `MC.accepted`) and closing a decision form
/// under it (`resume_dispatch` reading its words) raise out of `posting.post`'s transaction, so
/// both doors answer 400 `{error: str(exc), kind: <class>}` and nothing of the post stands, keyed
/// or not. The context names this folder's Brain, so each side answers on that one folder in turn.
#[test]
fn an_answer_whose_managed_work_raises_is_answered_as_python_s_door_does() {
    let (base, ids) = seeded_with("raising", "raising");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1) = (s("owner"), s("c1"));
    let pristine = base.with_file_name("pristine");
    copy(&base, &pristine);
    let on = |post: &str, q: &str, op: Option<&str>| {
        let mut body = note(
            &c1,
            &owner,
            op.unwrap_or("unkeyed"),
            json!({"replies_to": s(post), "chose": {"expectation": s(q), "option": 0}}),
        );
        if op.is_none() {
            body["op"] = Value::Null;
        }
        (body, json!({}))
    };
    let steps = numbered(vec![
        on("u_empty_post", "u_empty", Some("u1")),
        on("u_empty_post", "u_empty", Some("u1")),
        on("u_empty_post", "u_empty", None),
        on("u_form_post", "u_form_q0", Some("u2")),
        on("u_form_post", "u_form_q0", Some("u2")),
        on("u_form_post", "u_form_q0", None),
    ]);
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        base.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();
    let python_rows = rows(&base);
    std::fs::remove_dir_all(&base).unwrap();
    copy(&pristine, &base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let rust_says: Vec<Value> = steps
        .iter()
        .map(|step| rust_answer(&writer, &base, step).0)
        .collect();
    drop(writer);
    task.join();
    let unreadable = "the Magnet definition mag-unreadable0 is not one: \
                      definition mag-unreadable0: 'sources' is missing";
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        assert_eq!(p, r, "step {i}: {}", steps[i]);
        assert_eq!(
            r,
            &json!({"status": 400, "body": {"error": unreadable, "kind": "Unreadable"}}),
            "step {i}"
        );
    }
    assert_eq!(python_rows, rows(&base), "nothing of any post stands");
    assert_eq!(rows(&pristine), rows(&base), "nothing written");
}

#[test]
fn what_an_agent_post_forwards_writes_nothing() {
    let (base, ids) = seeded("forwards");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1) = (s("owner"), s("c1"));
    let plain = post(
        &c1,
        &owner,
        "work",
        json!([who(&s("coach"), json!({}))]),
        "f1",
    );
    // Shapes the module doesn't own are refused before the record is touched.
    for (key, value) in [
        ("replies_to", json!("")),

        ("governed", json!([s("discipline")])),
        ("requires", json!(["drive_browser"])),
        ("magnet_context", json!({})),
        ("parts", json!([{"type": "turn", "ref": s("c1")}])),
        ("topics", Value::Null),
        ("dispatch", json!([])),
        (
            "dispatch",
            json!([who(&s("coach"), json!({"governed": "none"}))]),
        ),
        (
            "dispatch",
            json!([who(&s("coach"), json!({"authority": [1]}))]),
        ),
    ] {
        let mut body = plain.clone();
        body[key] = value;
        assert!(agent_post::asked(&body).is_none(), "{key}: {body}");
    }
    for (key, value) in [
        ("dispatch", json!([who(&s("coach"), json!({}))])),
        ("requires", json!(["drive_browser"])),
        ("governed", json!("none")),
    ] {
        let mut body = ask_mentis(&c1, &owner, "f5", json!({}));
        body[key] = value;
        assert!(agent_post::asked(&body).is_none(), "{key}: {body}");
    }
    for (key, value) in [
        ("ask_mentis", json!({"coordinate": true})),
        ("dispatch", json!("coach")),
        ("parts", json!([{"type": "artifact", "ref": "staged:sha256:00", "text": "x"}])),
        ("parts", json!([{"type": "turn", "ref": "staged:sha256:00", "text": "x"}])),
        ("parts", json!([{"type": "anchor", "ref": s("silent"), "text": "x"}])),
    ] {
        let mut body = note(&c1, &owner, "f6", json!({}));
        body[key] = value;
        assert!(agent_post::asked(&body).is_none(), "{key}: {body}");
    }
    // Shapes it reads, whose facts Python words.
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let before = rows(&base);
    // Any run consent, valid as it once was or not, is refused natively (422) since run consent
    // was retired on 2026-12-10, never handed to Python, and writes nothing.
    for consent in [
        json!({"mode": "task", "workspaces": ["/nowhere/at/all"]}),
        json!({"mode": "always"}),
        json!("ask"),
    ] {
        let mut body = plain.clone();
        body["dispatch"] = json!([who(&s("coach"), json!({"consent": consent}))]);
        let step = json!({"body": body, "at": T0, "ids": (0..12).map(|i| format!("f-{i}")).collect::<Vec<_>>()});
        let said = decide(&writer, &base, &step, None).unwrap();
        let Decision::Refused { status: 422, body } = &said else {
            panic!("{consent}: {said:?}");
        };
        assert_eq!(
            body.get("error").and_then(|e| e.as_str()),
            Some(
                "run consent was retired on 2026-12-10: Mentis does not approve individual runtime operations; a run's reach is its runtime and Execution Mode"
            ),
            "{consent}"
        );
    }
    for (key, value) in [
        (
            "dispatch",
            json!([who(&s("coach"), json!({"governed": [s("t1")]}))]),
        ),
        ("conversation", json!(s("renamed"))),
        ("author", json!(c1)),
        ("topics", json!([s("elsewhere")])),
        ("dispatch", json!([who(&c1, json!({}))])),
    ] {
        let mut body = plain.clone();
        body[key] = value;
        let step = json!({"body": body, "at": T0, "ids": (0..12).map(|i| format!("f-{i}")).collect::<Vec<_>>()});
        let said = decide(&writer, &base, &step, None).unwrap();
        assert!(matches!(said, Decision::Forward(_)), "{key}: {said:?}");
    }
    // A declared default that must be judged writes nothing until it is.
    let body = post(
        &c1,
        &owner,
        "work",
        json!([who(&s("coach"), json!({})), who(&s("builder"), json!({}))]),
        "f2",
    );
    let step = json!({"body": body, "at": T0, "ids": (0..24).map(|i| format!("j-{i}")).collect::<Vec<_>>()});
    assert!(matches!(
        decide(&writer, &base, &step, None).unwrap(),
        Decision::NeedsOffers
    ));
    drop(writer);
    task.join();
    assert_eq!(before, rows(&base), "nothing was written");
}

/// In a Conversation a Magnet claims, the owner's asking post, plain post and reply, and an
/// anchored comment that carries `governed`, are that Conversation's managed request: forwarded to
/// the request door (`commands.post_command` -> `agent_request`), never refused with a routing
/// instruction, and nothing is written here. Anybody else's post there still records natively.
#[test]
fn what_a_managed_request_forwards_writes_nothing() {
    let (base, mut ids) = seeded("managed");
    let of = |k: &str| ids[k].as_str().unwrap().to_owned();
    let quoted: Value = serde_json::from_str(&side(&[
        "quoted",
        base.to_str().unwrap(),
        &of("owner"),
        &of("c1"),
        &of("c4"),
        &of("c5"),
    ]))
    .unwrap();
    for (key, value) in quoted.as_object().unwrap() {
        ids[key] = value.clone();
    }
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c5) = (s("owner"), s("c5"));
    let anchored = json!({"replies_to": s("magnet_post"), "governed": [s("discipline")],
        "parts": [{"type": "anchor", "ref": s("magnet_anchor")},
                  {"type": "text", "text": "about that"}]});
    let mut ask_mentis = note(&c5, &owner, "m4", json!({"action": "ask-mentis"}));
    ask_mentis["dispatch"] = json!([]);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let before = rows(&base);
    for body in [
        post(&c5, &owner, "check the page", json!([who(&s("coach"), json!({}))]), "m1"),
        note(&c5, &owner, "m2", json!({})),
        note(&c5, &owner, "m3", json!({"replies_to": s("formed_post")})),
        ask_mentis,
        note(&c5, &owner, "m5", anchored),
    ] {
        let step = json!({"body": body, "at": T0, "ids": (0..24).map(|i| format!("m-{i}")).collect::<Vec<_>>()});
        let said = decide(&writer, &base, &step, None).unwrap();
        assert!(
            matches!(said, Decision::Forward(why) if why.contains("managed request")),
            "{body}: {said:?}"
        );
    }
    assert_eq!(before, rows(&base), "nothing was written");
    let step = json!({"body": note(&c5, &s("coach"), "m6", json!({})), "at": T0,
                      "ids": (0..24).map(|i| format!("n-{i}")).collect::<Vec<_>>()});
    assert!(matches!(decide(&writer, &base, &step, None).unwrap(), Decision::Posted(_)));
    drop(writer);
    task.join();
    // Where a door cannot send it (the production Turns door), the refusal is Python's own,
    // word for word, and names no route.
    let mut said = python();
    said.arg("-c").arg(
        "import json\nfrom mentis.fluid.message_context import DOOR_REFUSAL\nprint(json.dumps(DOOR_REFUSAL))",
    );
    let python_says: Value = serde_json::from_str(&ran(said)).unwrap();
    let rust_says: Value =
        serde_json::from_str(&agent_post::managed_door_refusal_body().dumps()).unwrap();
    assert_eq!(python_says, rust_says);
    assert_eq!(rust_says["code"], "managed-request-door");
    assert!(!rust_says["error"].as_str().unwrap().contains('/'), "{rust_says}");
}

/// TWO-DOOR PARITY FOR A MAGNET CONVERSATION'S MANAGED REQUEST. The shapes the managed door takes
/// (an owner's ask, plain post, reply, Ask Mentis, and an anchored comment carrying `governed`) are
/// answered on one copy by Python's `POST /fluid/api/posts` door alone (`commands.post_command`),
/// and on the other copy as the front answers them: Rust decides first, forwards with nothing
/// written, and the forwarded request is Python's. Another author's post there is recorded by
/// each door natively. Same status, answer and starts per step, and every row the same.
#[test]
fn a_managed_request_is_answered_through_the_front_as_python_s_door_answers_it() {
    let (base, mut ids) = seeded("managed-parity");
    let owner = ids["owner"].as_str().unwrap().to_owned();
    let made: Value = serde_json::from_str(&side(&["managed", base.to_str().unwrap(), &owner]))
        .unwrap();
    for (key, value) in made.as_object().unwrap() {
        ids[key] = value.clone();
    }
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let c7 = s("c7");
    let mut ask_mentis = note(&c7, &owner, "k21a", json!({}));
    ask_mentis["action"] = json!("ask-mentis");
    let mut anchored = note(&c7, &owner, "q16", json!({"replies_to": s("managed_post"),
        "governed": [s("discipline")],
        "parts": [{"type": "anchor", "ref": s("managed_anchor")},
                  {"type": "text", "text": "about that"}]}));
    anchored["text"] = json!("about that");
    let managed = 5;
    let steps = numbered(vec![
        (post(&c7, &owner, "check the page", json!([who(&s("coach"), json!({}))]), "k21"), json!({})),
        (note(&c7, &owner, "k21c", json!({})), json!({})),
        (note(&c7, &owner, "k21d", json!({"replies_to": s("managed_post")})), json!({})),
        (ask_mentis, json!({})),
        (anchored, json!({})),
        (note(&c7, &s("coach"), "k21b", json!({})), json!({})),
    ]);
    let pristine = base.with_file_name("pristine");
    copy(&base, &pristine);
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        base.to_str().unwrap(),
        file.to_str().unwrap(),
        "posts",
    ]))
    .unwrap();
    let python_rows = rows(&base);
    std::fs::remove_dir_all(&base).unwrap();
    copy(&pristine, &base);
    let mut front_says = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
        if i >= managed {
            front_says.push(rust_answer(&writer, &base, step).0);
            drop(writer);
            task.join();
            continue;
        }
        let before = rows(&base);
        let said = decide(&writer, &base, step, None).unwrap();
        drop(writer);
        task.join();
        assert!(
            matches!(said, Decision::Forward(why) if why == agent_post::MANAGED_REQUEST),
            "step {i}: {said:?}"
        );
        assert_eq!(before, rows(&base), "step {i}: nothing written before the forward");
        let one = base.with_file_name(format!("step-{i}.json"));
        std::fs::write(&one, Value::from(vec![step.clone()]).to_string()).unwrap();
        let mut answered: Vec<Value> = serde_json::from_str(&side(&[
            "run",
            base.to_str().unwrap(),
            one.to_str().unwrap(),
            "posts",
        ]))
        .unwrap();
        front_says.push(answered.remove(0));
    }
    for (i, (p, f)) in python_says.iter().zip(&front_says).enumerate() {
        assert_eq!(p, f, "step {i}: {}", steps[i]);
        assert_eq!(p["status"], 200, "step {i}: {p}");
        if i < managed {
            assert_eq!(
                p["answer"]["route"],
                json!({"rule": "conversation", "conversation": c7, "created": false}),
                "step {i}: answered as the Conversation's managed request"
            );
        } else {
            assert!(p["answer"].get("route").is_none(), "step {i}: {p}");
        }
    }
    // The asks were handed to dispatch; the posts that ask nothing were not.
    for (i, wants) in [1, 0, 0, 1, 0, 0].iter().enumerate() {
        assert_eq!(
            python_says[i]["dispatch"].as_array().unwrap().len(),
            *wants,
            "step {i}: {}",
            python_says[i]
        );
    }
    assert_eq!(python_rows, rows(&base), "every row the same");
}

#[test]
fn agent_post_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("tenfold");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    // Both phases start from the seeded Brain, one of them grown: the posts a phase makes are its
    // Conversations' own history, which this guard doesn't ask about.
    let larger = base.with_file_name("larger");
    copy(&base, &larger);
    let time = |brain: &Path, phase: &str| {
        let (writer, task) = Writer::open(brain, WriterConfig::default()).unwrap();
        // The writer's SQLite instructions, triggers and the search index's included: a count
        // that a walk of unrelated history raises, however fast the machine.
        let steps = Arc::new(AtomicU64::new(0));
        let counter = steps.clone();
        writer.run(move |tx| tx.meter_work(counter)).unwrap();
        let mut least = u64::MAX;
        let mut best = Duration::MAX;
        for attempt in 0..5 {
            let key = format!("{phase}-{attempt}");
            let body = post(
                &s("c4"),
                &s("owner"),
                "history cost",
                json!([
                    who(&s("builder"), json!({})),
                    who(&s("plain"), json!({"coordinate": true}))
                ]),
                &key,
            );
            // A reply that continues work, and one that answers a question asked under work.
            let replying = [("c1", "done_result", "coach"), ("c1", "question", "coach")]
                .map(|(home, to, carrier)| {
                    reply(
                        &s(home),
                        &s("owner"),
                        &s(to),
                        json!([who(&s(carrier), json!({}))]),
                        &format!("{key}-{to}"),
                    )
                });
            let mut spent = 0;
            let mut took = Duration::ZERO;
            // And one addressed to nobody, in a Conversation its carrier takes part in.
            let nobody = ask_mentis(&s("c1"), &s("owner"), &format!("{key}-intake"), json!({}));
            for (n, body) in [body, nobody].into_iter().chain(replying).enumerate() {
                let step = json!({"body": body, "judge": {}, "at": T0 + f64::from(attempt),
                    "ids": (0..24).map(|i| format!("{key}-{n}-{i}")).collect::<Vec<_>>()});
                let before = steps.load(Ordering::Relaxed);
                let started = Instant::now();
                let said = decide(&writer, brain, &step, Some(offers(&step["judge"]))).unwrap();
                took += started.elapsed();
                spent += steps.load(Ordering::Relaxed) - before;
                assert!(matches!(said, Decision::Posted(_)), "{said:?}");
            }
            best = best.min(took);
            // The least of five: the index merges its segments in some writes and not others.
            least = least.min(spent);
        }
        drop(writer);
        task.join();
        (best, least)
    };
    let (small, small_steps) = time(&base, "small");
    let mut grow = python();
    grow.arg(repo_root().join("crates/mentis-server/tests/support/object_reads_side.py"))
        .arg("grow-unrelated")
        .arg(&larger)
        .arg("2000");
    let grown: Value = serde_json::from_str(&ran(grow)).unwrap();
    assert_eq!(grown["turns"], 2_000);
    let (large, large_steps) = time(&larger, "large");
    eprintln!(
        "agent post over +2000 unrelated Turns: {small:?} -> {large:?},          {small_steps} -> {large_steps} instructions"
    );
    assert!(
        large_steps <= small_steps + small_steps / 4,
        "a post's work grew with unrelated history: {small_steps} -> {large_steps} instructions"
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

/// A Work's Repository on a Linux node, named from a server on any platform (probe defect B3c):
/// a POSIX-absolute directory is recorded as that node writes it -- `posixpath.normpath`, never
/// this server's `ntpath`, which turns `/home/dev/...` into a rooted Windows path the node refuses
/// ("is not an absolute POSIX path"). A Windows directory is still this platform's to normalise.
/// Both doors record it alike.
#[test]
fn a_linux_node_s_repository_is_recorded_as_that_node_names_it() {
    let (base, ids) = seeded("posix-repo");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1) = (s("owner"), s("c1"));
    let (a, b) = (base.with_file_name("python"), base.with_file_name("rust"));
    copy(&base, &a);
    copy(&base, &b);
    let said = [
        ("px1", json!({"repository": {"path": "/home/dev/mentis-node-test/workspace/probe-e"}})),
        ("px2", json!({"repository": " /home/dev//node/./work/../repo-b/ "})),
    ];
    let steps = numbered(
        said.into_iter()
            .map(|(op, extra)| {
                let dispatch = json!([who(&s("coach"), extra)]);
                (post(&c1, &owner, &format!("work {op}"), dispatch, op), json!({}))
            })
            .collect(),
    );
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    for (i, step) in steps.iter().enumerate() {
        let (rust, _) = rust_answer(&writer, &b, step);
        assert_eq!(rust["status"], 200, "step {i}: {rust}");
        assert_eq!(python_says[i], rust, "step {i}: {step}");
    }
    drop(writer);
    task.join();
    same_rows(&a, &b);
    let written: Vec<String> = rows(&b).into_values().flatten().collect();
    // Whole paths, so a separator other than `/` anywhere in them fails.
    for path in ["/home/dev/mentis-node-test/workspace/probe-e", "/home/dev/node/repo-b"] {
        let quoted = format!("{path}\\\"");
        assert!(
            written.iter().any(|row| row.contains(&quoted)),
            "{path} recorded as the node names it"
        );
    }
    for windows in ["\\mentis-node-test", "\\repo-b"] {
        assert!(
            !written.iter().any(|row| row.contains(windows)),
            "no Windows-normalised Linux path ({windows})"
        );
    }
}

/// U1 (2026-12-10), E7: a result put to ANOTHER Participant keeps the owner's earlier words. The
/// new request's lineage follows the work the post belongs to, across two hand-overs, and nothing
/// but what was said comes with it: no runtime, Workflow, activity or authority.
#[test]
fn a_reply_handed_to_another_participant_keeps_the_owners_earlier_words() {
    let (base, ids) = seeded("handed-over");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, c1) = (s("owner"), s("c1"));
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let n = AtomicU64::new(0);
    let ask = |to: &str, carrier: &str, op: &str| -> (String, String) {
        let body = reply(&c1, &owner, to, json!([who(&s(carrier), json!({}))]), op);
        let k = n.fetch_add(1, Ordering::Relaxed);
        let minted: Vec<String> = (0..24).map(|i| format!("opr-{:012x}", 0xabc0_0000 + k * 100 + i)).collect();
        let step = json!({"body": body, "at": T0 + k as f64, "ids": minted, "judge": {}});
        let (answer, _) = rust_answer(&writer, &base, &step);
        assert_eq!(answer["status"], 200, "{answer}");
        (answer["dispatch"][0][0].as_str().unwrap().to_owned(),
         answer["answer"]["post"].as_str().unwrap().to_owned())
    };
    let detail = |id: &str| -> Value {
        let mut c = python();
        c.arg("-c").arg(
            "import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\n\
             row = c.execute('SELECT detail, caused_by FROM operational WHERE id = ?', (sys.argv[2],)).fetchone()\n\
             grants = c.execute(\"SELECT count(*) FROM operational WHERE act = 'authority-granted' AND caused_by = ?\", (sys.argv[2],)).fetchone()\n\
             print(json.dumps({'detail': json.loads(row[0] or '{}'), 'caused_by': row[1], 'grants': grants[0]}))",
        ).arg(base.join("corpus.db")).arg(id);
        serde_json::from_str(&ran(c)).unwrap()
    };
    let told = |id: &str| mentis_server::lineage::told_above(&writer, &base, id).unwrap().unwrap().0;

    // @Coach's governed-by-nothing result, put to @Checker; then that post put to @Builder.
    let (first, first_turn) = ask(&s("done_result"), "checker", "h1");
    let got = detail(&first);
    assert_eq!(got["detail"]["continues_request"], json!(s("done")), "{got}");
    assert_eq!(got["detail"]["continues_as"], "handed-over");
    assert_eq!(got["grants"], 0, "no authority travels: {got}");
    assert!(got["caused_by"].is_null() && got["detail"].get("constraints").is_none(), "{got}");
    assert!(told(&first).contains(&format!("The owner's request ({}):\n> please do done", s("done"))), "{}", told(&first));
    let (second, _) = ask(&first_turn, "builder", "h2");
    let above = told(&second);
    let newer = above.find(&format!("The owner's request ({first}):\n> then h1")).unwrap_or_else(|| panic!("{above}"));
    let earlier = above.find("> please do done").unwrap_or_else(|| panic!("{above}"));
    assert!(newer < earlier, "newest owner words first: {above}");
    // A governed result put to somebody else: the Workflow and its step stay with the carrier.
    let (third, _) = ask(&s("governed_result"), "coach", "h3");
    let got = detail(&third);
    assert_eq!(got["detail"]["continues_request"], json!(s("governed")), "{got}");
    for kept in ["governed", "activity", "constraints"] {
        assert!(got["detail"].get(kept).is_none(), "{kept}: {got}");
    }
    // The same carrier's own result keeps what it always kept, and is no hand-over.
    let (same, _) = ask(&s("done_result"), "coach", "h4");
    let got = detail(&same);
    assert_eq!(got["detail"]["constraints"]["runtime"], "codex", "{got}");
    assert!(got["detail"].get("continues_as").is_none(), "{got}");
    drop(writer);
    task.join();
}
