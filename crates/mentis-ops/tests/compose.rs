//! The governance composer against its oracle: `Conversations.compose`, `condense` and `render`.
//!
//! `tests/support/compose_side.py` seeds one Brain with every shape of governing material the
//! composer reads and prints what Python composed for each case. This composes the same cases from
//! the same Brain and compares everything: each component (kind, id, scope, words, why, subject,
//! ladder, other scopes, title, tier, trailer, activity, whether it governs), what was withheld,
//! conflicts, the governing ids, the delivery record's sources, the payload, each component's
//! condensed level, and the text the run reads.
//!
//! The knowledge channel is [`mentis_ops::recall`]'s ranking, and must be read in every case.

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

#[test]
fn every_case_composes_as_python_composes_it() {
    let (root, oracle) = world();
    let reader = Brain::open(root).unwrap();
    let cases = oracle["cases"].as_object().unwrap();
    assert!(cases.len() >= 40, "the oracle lost cases: {}", cases.len());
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
        // CR-6: post lines the orientation shortened, counted where each line is made (the
        // rendered text is compared with Python's below, so the count changes no byte). The
        // carried post's target "An answer.\n\nWith a second paragraph." is told by its first
        // line; every other line shown in these cases is its post whole.
        let lines_cut = match name.as_str() {
            "posts-carrying" => Some(1),
            "posts" | "short" | "empty" => Some(0),
            _ => None,
        };
        if let Some(cut) = lines_cut
            && composition.orientation_lines_cut != cut
        {
            failures.push(format!(
                "{name}: orientation lines cut {} (expected {cut})",
                composition.orientation_lines_cut
            ));
        }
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
                    "step_done_when": c.step_done_when,
                    "governs": c.governs(),
                })
            })
            .collect();
        let got = json!({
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
        // delivery-fix F6: a step named on an older version of a placed Workflow is delivered from
        // the current version; that version's placement is cut to a reference beside it, and the
        // superseded version is never delivered whole.
        if name == "step-older-version" {
            let step = composition
                .components
                .iter()
                .position(|c| c.activity.is_some())
                .expect("the step is delivered");
            let current = composition.components[step].source_id.clone();
            for (c, d) in composition.components.iter().zip(&deliveries) {
                let level = json_of(&compose::recorded(d))["level"].clone();
                if c.activity.is_some() {
                    continue;
                }
                if c.source_id == current {
                    assert_eq!(level, "reference", "{name}: the whole Workflow beside its step");
                } else {
                    assert_ne!(c.source_kind, "workflow", "{name}: another version delivered");
                }
            }
            assert!(
                composition.components.iter().any(|c| c.source_id == current && c.activity.is_none()),
                "{name}: the placement reaches the current version"
            );
        }
        let mut want = expected.clone();
        want.as_object_mut().unwrap().remove("args");
        // Python's `about` is whatever the body holds; an absent one is "".
        for c in want["components"].as_array_mut().unwrap() {
            if c["about"].is_null() {
                c["about"] = json!("");
            }
        }
        // The knowledge channel is composed whole: every shape here is ranked.
        if let Some(why) = composition.knowledge_unread.as_deref() {
            failures.push(format!("{name}: the knowledge channel was not read: {why}"));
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
    assert!(
        failures.is_empty(),
        "{} differences\n{}",
        failures.len(),
        failures.join("\n")
    );
}
