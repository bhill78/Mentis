//! The governance composer against its oracle: `Conversations.compose`, `condense` and `render`.
//!
//! `tests/support/compose_side.py` seeds one Brain with every shape of governing material the
//! composer reads and prints what Python composed for each case. This composes the same cases from
//! the same Brain and compares everything: each component (kind, id, scope, words, why, subject,
//! ladder, other scopes, title, tier, trailer, activity, whether it governs), what was withheld,
//! conflicts, the governing ids, the delivery record's sources, the payload, each component's
//! condensed level, and the text the run reads.
//!
//! A case whose question brings knowledge that `recall` does not rank yet must SAY so
//! (`knowledge_unread`) and still equal Python in everything that is not the knowledge channel.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::path::PathBuf;
use std::sync::OnceLock;

use mentis_ops::ReadClass;
use mentis_ops::compose::{self, Args, Repository};
use mentis_ops::pyjson::{Py, loads};
use mentis_record::{Brain, BrainOpener, RecordReader};
use serde_json::{Value, json};

fn world() -> &'static (PathBuf, Value) {
    static WORLD: OnceLock<(PathBuf, Value)> = OnceLock::new();
    WORLD.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("compose-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let done = support::python()
            .arg(support::repo_root().join("crates/mentis-ops/tests/support/compose_side.py"))
            .arg(&root)
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        let out = String::from_utf8_lossy(&done.stdout);
        let last = out
            .lines()
            .rev()
            .find(|line| line.starts_with('{'))
            .unwrap();
        (root, serde_json::from_str(last).unwrap())
    })
}

fn json_of(value: &Py) -> Value {
    serde_json::from_str(&value.dumps()).unwrap()
}

fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn knowledge(component: &Value) -> bool {
    matches!(component["tier"].as_str(), Some("adopted" | "experience"))
}

#[test]
fn every_case_composes_as_python_composes_it() {
    let (root, oracle) = world();
    let reader = Brain::open(root).unwrap();
    let cases = oracle["cases"].as_object().unwrap();
    assert!(cases.len() >= 40, "the oracle lost cases: {}", cases.len());
    let mut unread = Vec::new();
    let mut failures = Vec::new();
    for (name, expected) in cases {
        let args = &expected["args"];
        let behavioural = strings(&args["behavioural"]);
        let known = strings(&args["known"]);
        let activity = args.get("activity").map(|a| loads(&a.to_string()).unwrap());
        let repository = args
            .get("repository")
            .map(|r| loads(&r.to_string()).unwrap());
        let mut scope = reader.read_scope(ReadClass::Agent).unwrap();
        let composed = compose::compose(
            &mut *scope,
            &Args {
                conversation: text(&args["conversation"]).unwrap(),
                participant: text(&args["participant"]).unwrap(),
                persona: text(&args["persona"]),
                behavioural: &behavioural,
                question: text(&args["question"]),
                activity: activity.as_ref(),
                carrying: text(&args["carrying"]),
                request: "",
            },
        );
        // A SHAPE NOT COMPOSED HERE YET IS REFUSED WHOLE, with its reason, never composed short.
        if let Some(why) = text(&args["unported"]) {
            match &composed {
                Err(mentis_ops::OpError::NotOwned { why: said }) if said.contains(why) => {}
                other => failures.push(format!(
                    "{name}: expected `not owned: {why}`, got {:?}",
                    other.as_ref().map(|c| c.components.len())
                )),
            }
            continue;
        }
        let composition = match composed {
            Ok(composition) => composition,
            Err(error) => {
                failures.push(format!("{name}: {error}"));
                continue;
            }
        };
        let declared = if args["repository_stated"] == true {
            Repository::Declared(repository.as_ref().filter(|r| !matches!(r, Py::None)))
        } else {
            Repository::Unstated
        };
        let deliveries = compose::condense(
            &mut *scope,
            &composition,
            &known,
            text(&args["question"]),
            declared,
        );
        let deliveries = match deliveries {
            Ok(deliveries) => deliveries,
            Err(error) => {
                failures.push(format!("{name}: condense: {error}"));
                continue;
            }
        };
        let components: Vec<Value> = composition
            .components
            .iter()
            .map(|c| {
                json!({
                    "source_kind": c.source_kind,
                    "source_id": c.source_id,
                    "scope": c.scope,
                    "text": c.text,
                    "why": c.why,
                    "about": c.about,
                    "supplied_as": c.supplied_as,
                    "also": c.also,
                    "title": c.title,
                    "tier": c.tier,
                    "trailer": c.trailer.as_ref().map(json_of),
                    "activity": c.activity,
                    "governs": c.governs(),
                })
            })
            .collect();
        let mut got = json!({
            "components": components,
            "withheld": composition.withheld.iter().map(json_of).collect::<Vec<_>>(),
            "conflicts": composition.conflicts.iter().map(|k| json!({
                "about": k.about,
                "components": k.components.iter()
                    .map(|at| composition.components[*at].source_id.clone())
                    .collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "governing_ids": composition.governing_ids(),
            "sources": composition.sources().iter().map(json_of).collect::<Vec<_>>(),
            "payload": composition.payload().unwrap(),
            "deliveries": deliveries.iter().map(|d| json_of(&compose::recorded(d)))
                .collect::<Vec<_>>(),
            "rendered": compose::render(&composition, &deliveries).unwrap(),
        });
        let mut want = expected.clone();
        want.as_object_mut().unwrap().remove("args");
        // Python's `about` is whatever the body holds; an absent one is "".
        for c in want["components"].as_array_mut().unwrap() {
            if c["about"].is_null() {
                c["about"] = json!("");
            }
        }
        if let Some(why) = composition.knowledge_unread.as_deref() {
            // SAID, NOT DROPPED: Python's knowledge components are left out of both sides, and
            // everything else must still be equal.
            assert!(
                want["components"].as_array().unwrap().iter().any(knowledge)
                    || want["withheld"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|row| row.get("tier").is_some()),
                "{name}: the knowledge channel is said to be unread ({why}) where Python's is empty"
            );
            unread.push(format!("{name}: {why}"));
            let keep: Vec<bool> = want["components"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| !knowledge(c))
                .collect();
            for field in ["components", "sources", "deliveries"] {
                let rows = want[field].as_array().unwrap().clone();
                want[field] = Value::Array(
                    rows.into_iter()
                        .zip(&keep)
                        .filter(|(_, keep)| **keep)
                        .map(|(row, _)| row)
                        .collect(),
                );
            }
            let rows = want["withheld"].as_array().unwrap().clone();
            want["withheld"] = Value::Array(
                rows.into_iter()
                    .filter(|row| row.get("tier").is_none())
                    .collect(),
            );
            for field in ["payload", "rendered"] {
                want.as_object_mut().unwrap().remove(field);
                got.as_object_mut().unwrap().remove(field);
            }
        }
        for (field, want) in want.as_object().unwrap() {
            if got[field] != *want {
                failures.push(format!(
                    "{name}.{field}:\n  python: {}\n  rust:   {}",
                    serde_json::to_string(want).unwrap(),
                    serde_json::to_string(&got[field]).unwrap()
                ));
            }
        }
    }
    for line in &unread {
        eprintln!("knowledge channel not ranked here: {line}");
    }
    assert!(
        failures.is_empty(),
        "{} differences\n{}",
        failures.len(),
        failures.join("\n")
    );
    // The channel is composed, not always declined.
    assert!(
        unread.len() < cases.len() / 4,
        "the knowledge channel was unread in {} of {} cases",
        unread.len(),
        cases.len()
    );
}
