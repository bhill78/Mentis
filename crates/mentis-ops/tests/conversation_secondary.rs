//! M5's secondary read (`docs/rust/M5-conversation-window.md`, "Secondary"): of every Turn of the
//! window's world, plus a Conversation of what a post's secondary fields say, each answered field is
//! Python's `_turn_view` value key by key; a Turn left pending is one the contract names; Python's
//! `?fields=` form says the same as its whole view; and the statements stay the same however many of
//! the 64 ids are asked.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mentis_ops::conversation_secondary::{
    ConversationSecondary, ConversationSecondaryArgs, FIELDS, MOST, TurnFields, TurnFieldsArgs,
};
use mentis_ops::overlay::{ActiveExecution, Overlay, RunObservations};
use mentis_ops::window::Window;
use mentis_ops::{Position, ReadOp, ReadRequest};
use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};
use serde_json::Value;

/// The window world's history, kept small: the secondary read never reads it.
const H: usize = 30;
const N: usize = 14;

/// Why a Turn may be pending, as the module says it.
const PENDING: [&str; 4] = [
    "an edited or deleted Turn's line",
    "an ask whose answer may continue work",
    "a Turn without lists of parts and addressees",
    "an id that is not a Turn",
];

fn world() -> (PathBuf, Value) {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("conversation-secondary-{}", std::process::id()));
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    let script =
        support::repo_root().join("crates/mentis-ops/tests/support/conversation_secondary_side.py");
    let started = Instant::now();
    let done = support::python()
        .arg(script)
        .arg(&root)
        .arg(H.to_string())
        .arg(N.to_string())
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    eprintln!("Python wrote and answered in {:?}", started.elapsed());
    (root, serde_json::from_slice(&done.stdout).unwrap())
}

fn ask_fields(
    brain: &dyn RecordReader,
    window: &Window,
    live: &Overlay,
    ids: &[String],
    fields: &[&str],
) -> (Value, u32) {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let mut got = TurnFields {
        window: Some(window),
    }
    .read(
        scope.as_mut(),
        &ReadRequest {
            args: TurnFieldsArgs {
                ids: ids.to_vec(),
                fields: fields.iter().map(|field| (*field).to_owned()).collect(),
                overlay: live.clone(),
            },
            cursor: None,
            limit: None,
            deadline: Instant::now() + Duration::from_secs(60),
        },
    )
    .unwrap();
    let statements = scope.statements() - before;
    let row = got.rows.pop().unwrap().0;
    (serde_json::from_str(&row.dumps()).unwrap(), statements)
}

fn overlay(answer: &Value) -> Overlay {
    let active: Vec<ActiveExecution> = serde_json::from_value(answer["active"].clone()).unwrap();
    Overlay::from_decoded_poll_for_server(
        Some(Arc::new(active)),
        Some(Arc::new(RunObservations::default())),
        Some(Position {
            entry: u64::MAX,
            operational: u64::MAX,
            delivery: u64::MAX,
        }),
    )
}

struct Asked {
    json: Value,
    why: Vec<(String, &'static str)>,
    statements: u32,
}

fn ask(
    brain: &dyn RecordReader,
    window: &Window,
    live: &Overlay,
    conversation: &str,
    ids: &[String],
) -> Asked {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let (row, why) = ConversationSecondary {
        window: Some(window),
    }
    .explained(
        scope.as_mut(),
        &ReadRequest {
            args: ConversationSecondaryArgs {
                conversation: conversation.to_owned(),
                ids: ids.to_vec(),
                overlay: live.clone(),
            },
            cursor: None,
            limit: None,
            deadline: Instant::now() + Duration::from_secs(60),
        },
    )
    .unwrap_or_else(|e| panic!("{conversation}: {e}"));
    let statements = scope.statements() - before;
    assert!(
        statements <= ConversationSecondary::BUDGET.statements,
        "{conversation}: {statements} statements"
    );
    Asked {
        json: serde_json::from_str(&row.dumps()).unwrap(),
        why,
        statements,
    }
}

#[test]
fn each_secondary_field_is_pythons_and_its_statements_do_not_follow_the_ids() {
    let (root, py) = world();
    let brain = Brain::open(&root).unwrap();
    let window = Window::new(&root, &root.join("no-dist"));
    let live = overlay(&py);
    let mut answered = 0usize;
    let mut pending: BTreeMap<&'static str, usize> = BTreeMap::new();
    let conversations = py["conversations"].as_object().unwrap();
    for (cid, ids) in conversations {
        let ids: Vec<String> = ids
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap().to_owned())
            .collect();
        for chunk in ids.chunks(MOST) {
            let got = ask(&brain, &window, &live, cid, chunk);
            let rows = got.json["secondary"].as_array().unwrap();
            let left: Vec<&str> = got.json["pending"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap())
                .collect();
            assert_eq!(
                rows.len() + left.len(),
                chunk.len(),
                "{cid}: every id answered or pending"
            );
            for row in rows {
                let id = row["id"].as_str().unwrap();
                let want = &py["turns"][id];
                assert!(want.get("error").is_none(), "{id}: Python failed: {want}");
                for field in FIELDS {
                    assert_eq!(row[field], want[field], "{cid} {id} {field}");
                }
                answered += 1;
            }
            for (id, why) in &got.why {
                assert!(PENDING.contains(why), "{id}: pending because {why}");
                *pending.entry(why).or_default() += 1;
            }
        }
    }
    eprintln!("answered {answered}, pending {pending:?}");

    // What each case says, so the comparison above is about something.
    let cases = &py["cases"];
    let mine = py["secondary"].as_str().unwrap();
    let case_ids: Vec<String> = ["asked", "nobody", "running", "returned", "on"]
        .iter()
        .map(|k| cases[*k].as_str().unwrap().to_owned())
        .collect();
    let got = ask(&brain, &window, &live, mine, &case_ids);
    let by_id = |id: &str| {
        got.json["secondary"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .cloned()
    };
    let asked = by_id(&case_ids[0]).expect("the addressed ask is Rust's");
    let rows = asked["addressees"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "Nadia, then Vera added later");
    assert_eq!(rows[1]["addressed_later"], true);
    assert!(rows[1]["failed"].is_string(), "Vera's failed delivery");
    assert_eq!(rows[1]["responded"], true);
    let answered_by = &asked["expectations"][0]["answered_by"];
    assert_eq!(
        answered_by["said"], "the corrected answer",
        "as the reply now reads"
    );
    let nobody = by_id(&case_ids[1]).unwrap();
    assert_eq!(
        nobody["expectations"][0]["unresolved_because"],
        "nobody designated"
    );
    let running = by_id(&case_ids[2]).unwrap();
    assert_eq!(running["expectations"][0]["live_execution"], true);
    let returned = by_id(&case_ids[3]).unwrap();
    let states: Vec<&str> = returned["returned_with"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["held", "held-but-missing", "unknown"]);
    assert!(
        got.json["pending"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id == &case_ids[4]),
        "a decision form on an agent's post may continue its work: Python's"
    );

    // Python's `?fields=` form is its whole view's fields.
    for row in py["fields_form"]["turns"].as_array().unwrap() {
        let id = row["id"].as_str().unwrap();
        for field in FIELDS {
            assert_eq!(
                row["turn"][field], py["turns"][id][field],
                "fields form {id} {field}"
            );
        }
        assert_eq!(
            row["turn"].as_object().unwrap().len(),
            1 + FIELDS.len(),
            "{id}: only the fields"
        );
    }

    // Rust owns that fields form when every asked Turn is exact. Requested field order and
    // selection are preserved, and its cost is constant in the number of ids.
    let many_ids: Vec<String> = py["many_roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_owned())
        .collect();
    let selected = ["returned_with", "addressees"];
    let (fields_form, fields_cost) = ask_fields(&brain, &window, &live, &many_ids, &selected);
    assert_eq!(fields_form["fields"], serde_json::json!(selected));
    assert_eq!(fields_form["limit"], MOST);
    for row in fields_form["turns"].as_array().unwrap() {
        let id = row["id"].as_str().unwrap();
        assert_eq!(row["turn"]["id"], id);
        assert_eq!(row["turn"].as_object().unwrap().len(), 1 + selected.len());
        for field in selected {
            assert_eq!(row["turn"][field], py["turns"][id][field], "fields form {id} {field}");
        }
    }
    assert!(fields_cost <= TurnFields::BUDGET.statements);

    // Statements: the same for 8 posts as for 64 with the same features (an ask, a reply, a later
    // addressing, a failed delivery, what a run returned), and no more for fewer.
    let many = py["many"].as_str().unwrap();
    let ids: Vec<String> = py["many_roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), MOST);
    let mut cost = Vec::new();
    for n in [1, 2, 4, 8, 16, 32, 64] {
        let got = ask(&brain, &window, &live, many, &ids[..n]);
        assert!(
            got.json["pending"].as_array().unwrap().is_empty(),
            "{:?}",
            got.why
        );
        cost.push((n, got.statements, got.json.to_string().len()));
    }
    eprintln!("statements by ids asked (n, statements, bytes): {cost:?}");
    let full = cost.last().unwrap().1;
    for (n, statements, _) in &cost {
        assert!(
            *statements <= full,
            "{n} ids: {statements} statements, 64 ids: {full}"
        );
        if *n >= 8 {
            assert_eq!(*statements, full, "{n} ids");
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}
