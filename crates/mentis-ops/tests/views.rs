#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mentis_ops::conversation_live::{
    ConversationLinked, ConversationLinkedArgs, ConversationResponses, ConversationResponsesArgs,
    ResponseField,
};
use mentis_ops::conversation_whole::{ConversationWhole, ConversationWholeArgs};
use mentis_ops::overlay::{ActiveExecution, Overlay, RunObservations};
use mentis_ops::views::{
    ConversationFields, ConversationFieldsArgs, DecisionsView, DecisionsViewArgs, IntakeView,
    IntakeViewArgs, Personas, ThreadView, ThreadViewArgs, TurnView, TurnViewArgs, TurnsView,
    TurnsViewArgs, ViewRow,
};
use mentis_ops::window::Window;
use mentis_ops::{Position, ReadClass, ReadRequest};
use mentis_record::{Brain, BrainOpener, RecordReader};
use serde_json::Value;

fn world(label: &str) -> (PathBuf, Value) {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("views-{}-{label}", std::process::id()));
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    let script = support::repo_root().join("crates/mentis-ops/tests/support/views_side.py");
    let done = support::python().arg(script).arg(&root).output().unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    (root, serde_json::from_slice(&done.stdout).unwrap())
}

fn request<A>(args: A) -> ReadRequest<A> {
    ReadRequest {
        args,
        cursor: None,
        limit: None,
        deadline: Instant::now() + Duration::from_secs(20),
    }
}
fn window(brain: &std::path::Path) -> Window {
    Window::new(brain, &support::repo_root().join("ui/dist"))
}
/// Where the two first differ, if they do.
fn compare(wrong: &mut Vec<String>, what: &str, got: &Value, want: &Value) {
    if let Some(at) = difference("", got, want) {
        wrong.push(format!("{what}: {at}"));
    }
}
fn difference(path: &str, got: &Value, want: &Value) -> Option<String> {
    match (got, want) {
        (Value::Object(got), Value::Object(want)) => {
            for key in got.keys().chain(want.keys()) {
                let at = format!("{path}.{key}");
                match (got.get(key), want.get(key)) {
                    (Some(g), Some(w)) => {
                        if let Some(found) = difference(&at, g, w) {
                            return Some(found);
                        }
                    }
                    (g, w) => return Some(format!("{at}: rust {g:?} python {w:?}")),
                }
            }
            None
        }
        (Value::Array(got), Value::Array(want)) if got.len() == want.len() => got
            .iter()
            .zip(want)
            .enumerate()
            .find_map(|(i, (g, w))| difference(&format!("{path}[{i}]"), g, w)),
        _ => (got != want).then(|| format!("{path}: rust {got} python {want}")),
    }
}
fn value(row: ViewRow) -> Value {
    serde_json::from_str(&row.0.dumps()).unwrap()
}
fn overlay_at(answer: &Value, marker: Option<Position>) -> Overlay {
    let active: Vec<ActiveExecution> = serde_json::from_value(answer["active"].clone()).unwrap();
    Overlay::from_decoded_poll_for_server(
        Some(Arc::new(active)),
        Some(Arc::new(RunObservations::default())),
        marker,
    )
}
fn overlay(answer: &Value) -> Overlay {
    overlay_at(
        answer,
        Some(Position {
            entry: u64::MAX,
            operational: u64::MAX,
            delivery: u64::MAX,
        }),
    )
}

#[test]
fn r42_fixture_views_match_python() {
    let (brain, answer) = world("parity");
    let reader = Brain::open(&brain).unwrap();
    let live = overlay(&answer);
    assert_eq!(
        answer["raw_live"].as_array().unwrap().len(),
        2,
        "raw state has durable and boundary refs"
    );
    let run = |op: &dyn Fn() -> Value, want: &str| {
        let started = Instant::now();
        assert_eq!(op(), answer[want], "{want}");
        eprintln!("r42 route {want}: {:?}", started.elapsed());
    };
    run(
        &|| {
            value(
                mentis_ops::run(&Personas, &reader, ReadClass::Foreground, &request(()))
                    .unwrap()
                    .rows
                    .pop()
                    .unwrap(),
            )
        },
        "personas",
    );
    let cid = answer["conversation"].as_str().unwrap().to_owned();
    let turn = answer["turn"].as_str().unwrap().to_owned();
    let expectation = answer["expectation"].as_str().unwrap().to_owned();
    run(
        &|| {
            value(
                mentis_ops::run(
                    &ConversationFields,
                    &reader,
                    ReadClass::Foreground,
                    &request(ConversationFieldsArgs {
                        conversation: cid.clone(),
                        fields: vec![
                            "name".into(),
                            "about".into(),
                            "participants".into(),
                            "topics".into(),
                        ],
                    }),
                )
                .unwrap()
                .rows
                .pop()
                .unwrap(),
            )
        },
        "fields",
    );
    run(
        &|| {
            value(
                mentis_ops::run(
                    &IntakeView,
                    &reader,
                    ReadClass::Foreground,
                    &request(IntakeViewArgs {
                        overlay: live.clone(),
                    }),
                )
                .unwrap()
                .rows
                .pop()
                .unwrap(),
            )
        },
        "intake",
    );
    assert!(
        answer["intake_without_live"]["resumable"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id == &answer["intake_expectation"])
    );
    assert!(
        !answer["intake"]["resumable"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id == &answer["intake_expectation"])
    );
    run(
        &|| {
            value(
                mentis_ops::run(
                    &TurnView {
                        window: Some(&window(&brain)),
                    },
                    &reader,
                    ReadClass::Foreground,
                    &request(TurnViewArgs {
                        turn: turn.clone(),
                        overlay: live.clone(),
                    }),
                )
                .unwrap()
                .rows
                .pop()
                .unwrap(),
            )
        },
        "turn_view",
    );
    run(
        &|| {
            value(
                mentis_ops::run(
                    &TurnsView {
                        window: Some(&window(&brain)),
                    },
                    &reader,
                    ReadClass::Foreground,
                    &request(TurnsViewArgs {
                        turns: vec![turn.clone()],
                        overlay: live.clone(),
                    }),
                )
                .unwrap()
                .rows
                .pop()
                .unwrap(),
            )
        },
        "turns",
    );
    run(
        &|| {
            value(
                mentis_ops::run(
                    &ThreadView {
                        window: Some(&window(&brain)),
                    },
                    &reader,
                    ReadClass::Foreground,
                    &request(ThreadViewArgs {
                        conversation: cid.clone(),
                        root: turn.clone(),
                        overlay: live.clone(),
                    }),
                )
                .unwrap()
                .rows
                .pop()
                .unwrap(),
            )
        },
        "thread",
    );
    run(
        &|| {
            value(
                mentis_ops::run(
                    &ThreadView {
                        window: Some(&window(&brain)),
                    },
                    &reader,
                    ReadClass::Foreground,
                    &request(ThreadViewArgs {
                        conversation: cid.clone(),
                        root: answer["plain_thread_root"].as_str().unwrap().to_owned(),
                        overlay: live.clone(),
                    }),
                )
                .unwrap()
                .rows
                .pop()
                .unwrap(),
            )
        },
        "plain_thread",
    );
    run(
        &|| {
            value(
                mentis_ops::run(
                    &ThreadView {
                        window: Some(&window(&brain)),
                    },
                    &reader,
                    ReadClass::Foreground,
                    &request(ThreadViewArgs {
                        conversation: cid.clone(),
                        root: answer["long_thread_root"].as_str().unwrap().to_owned(),
                        overlay: live.clone(),
                    }),
                )
                .unwrap()
                .rows
                .pop()
                .unwrap(),
            )
        },
        "long_thread",
    );
    assert_eq!(answer["long_thread"]["replies_total"], 180);
    let mut decisions = value(
        mentis_ops::run(
            &DecisionsView {
                window: Some(&window(&brain)),
            },
            &reader,
            ReadClass::Foreground,
            &request(DecisionsViewArgs {
                post: None,
                ids: vec![expectation],
                overlay: live,
            }),
        )
        .unwrap()
        .rows
        .pop()
        .unwrap(),
    );
    decisions.as_object_mut().unwrap().insert(
        "cursor".into(),
        Value::String(format!(
            "f1.{}",
            mentis_ops::run(&Personas, &reader, ReadClass::Foreground, &request(()))
                .unwrap()
                .as_of
        )),
    );
    run(&|| decisions.clone(), "decisions");
    if let Some(form_expectation) = answer["form_expectation"].as_str() {
        let mut got = value(
            mentis_ops::run(
                &DecisionsView {
                    window: Some(&window(&brain)),
                },
                &reader,
                ReadClass::Foreground,
                &request(DecisionsViewArgs {
                    post: None,
                    ids: vec![form_expectation.to_owned()],
                    overlay: overlay(&answer),
                }),
            )
            .unwrap()
            .rows
            .pop()
            .unwrap(),
        );
        got.as_object_mut()
            .unwrap()
            .insert("cursor".into(), answer["form_decisions"]["cursor"].clone());
        assert_eq!(
            got, answer["form_decisions"],
            "decision form by expectation"
        );
    }

    // Every Turn of every Conversation, by each door that shows one: `turn-view`, the post form of
    // decisions, every thread, and a batch of every shape. Nothing here may forward.
    let looks = window(&brain);
    let shapes: std::collections::HashMap<&str, &str> = answer["shapes"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, id)| (id.as_str().unwrap(), name.as_str()))
        .collect();
    // The comparison is about something: Python's own answers show each shape.
    let of = |name: &str| -> &Value {
        let id = &answer["shapes"][name];
        &answer["every_turn"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| &case["id"] == id)
            .unwrap_or_else(|| panic!("no Turn {name}"))["answer"]
    };
    assert_eq!(of("edited")["revision"]["versions"], 3);
    assert_eq!(of("edited")["anchors"].as_array().unwrap().len(), 1);
    assert!(of("deleted")["deleted"].is_object() && of("both")["deleted"].is_object());
    assert_eq!(of("filed")["topics"].as_array().unwrap().len(), 1);
    assert_eq!(of("filed")["filings"].as_array().unwrap().len(), 4);
    assert!(of("unlinked")["filings"][0]["ended"].is_object());
    assert_eq!(of("decision")["expectations"][0]["continues_work"], true);
    assert_eq!(of("plain_back")["expectations"][0]["continues_work"], false);
    assert_eq!(of("done_ask")["expectations"][0]["continues_work"], false);
    assert!(of("answered")["expectations"][0]["answered_by"].is_object());
    assert_eq!(of("returned")["returned_with"].as_array().unwrap().len(), 3);
    assert_eq!(of("returned_gone")["returned_with"].as_array().unwrap().len(), 0);
    assert!(of("recovered")["recovered"].is_object());
    assert!(of("ending_only")["recovered"].is_null());
    assert_eq!(of("finding")["discovered_under"]["source"], "computed");
    assert_eq!(of("orphan")["discovered_under"]["source"], "unknown");
    assert!(of("later")["addressees"][0]["failed"].is_string());
    assert_eq!(of("later")["addressees"][1]["addressed_later"], true);
    let anchor = &of("anchored")["anchors"][0];
    assert!(!anchor["replies"].as_array().unwrap().is_empty());
    assert!(!anchor["deep_dives"].as_array().unwrap().is_empty());
    assert!(!anchor["reactions"].as_array().unwrap().is_empty());
    assert_eq!(of("files")["versions"]["versions"][0]["parts"][2]["artifact"]["state"], "held");
    assert_eq!(of("cycle_b")["inspector"]["root"], answer["shapes"]["cycle_a"]);

    let mut wrong = Vec::new();
    for case in answer["every_turn"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap().to_owned();
        let name = shapes.get(id.as_str()).copied().unwrap_or("fixture");
        match mentis_ops::run(
            &TurnView {
                window: Some(&looks),
            },
            &reader,
            ReadClass::Foreground,
            &request(TurnViewArgs {
                turn: id.clone(),
                overlay: overlay(&answer),
            }),
        ) {
            Ok(got) => {
                let row = got.rows.into_iter().next().unwrap();
                let bytes = row.0.dumps();
                compare(
                    &mut wrong,
                    &format!("turn {name} {id}"),
                    &value(row),
                    &case["answer"],
                );
                // Byte for byte: key order and number spelling too.
                if bytes != case["raw"].as_str().unwrap() {
                    wrong.push(format!("turn {name} {id}: bytes differ
{bytes}
{}", case["raw"]));
                }
            }
            Err(error) => wrong.push(format!("turn {name} {id}: {error}")),
        }
        match mentis_ops::run(
            &DecisionsView {
                window: Some(&looks),
            },
            &reader,
            ReadClass::Foreground,
            &request(DecisionsViewArgs {
                post: Some(id.clone()),
                ids: Vec::new(),
                overlay: overlay(&answer),
            }),
        ) {
            Ok(got) => {
                let mut row = value(got.rows.into_iter().next().unwrap());
                // The route adds the cursor.
                if let Some(cursor) = case["post"].get("cursor") {
                    row["cursor"] = cursor.clone();
                }
                compare(
                    &mut wrong,
                    &format!("post {name} {id}"),
                    &row,
                    &case["post"],
                );
            }
            Err(error) => wrong.push(format!("post {name} {id}: {error}")),
        }
    }
    for case in answer["every_thread"].as_array().unwrap() {
        let root = case["root"].as_str().unwrap().to_owned();
        let name = shapes.get(root.as_str()).copied().unwrap_or("fixture");
        match mentis_ops::run(
            &ThreadView {
                window: Some(&looks),
            },
            &reader,
            ReadClass::Foreground,
            &request(ThreadViewArgs {
                conversation: case["conversation"].as_str().unwrap().to_owned(),
                root: root.clone(),
                overlay: overlay(&answer),
            }),
        ) {
            Ok(got) => compare(
                &mut wrong,
                &format!("thread {name} {root}"),
                &value(got.rows.into_iter().next().unwrap()),
                &case["answer"],
            ),
            Err(error) => wrong.push(format!("thread {name} {root}: {error}")),
        }
    }
    for case in answer["every_linked"].as_array().unwrap() {
        let conversation = case["conversation"].as_str().unwrap().to_owned();
        match mentis_ops::run(
            &ConversationLinked {
                window: Some(&looks),
            },
            &reader,
            ReadClass::Foreground,
            &request(ConversationLinkedArgs {
                conversation: conversation.clone(),
                overlay: overlay(&answer),
            }),
        ) {
            Ok(got) => compare(
                &mut wrong,
                &format!("linked {conversation}"),
                &value(got.rows.into_iter().next().unwrap()),
                &case["linked"],
            ),
            Err(error) => wrong.push(format!("linked {conversation}: {error}")),
        }
        for (field, name) in [
            (ResponseField::Awaiting, "awaiting"),
            (ResponseField::Failures, "failures"),
        ] {
            match mentis_ops::run(
                &ConversationResponses,
                &reader,
                ReadClass::Foreground,
                &request(ConversationResponsesArgs {
                    conversation: conversation.clone(),
                    field,
                }),
            ) {
                Ok(got) => compare(
                    &mut wrong,
                    &format!("{name} {conversation}"),
                    &value(got.rows.into_iter().next().unwrap()),
                    &case[name],
                ),
                Err(error) => wrong.push(format!("{name} {conversation}: {error}")),
            }
        }
    }
    for case in answer["every_whole"].as_array().unwrap() {
        let conversation = case["conversation"].as_str().unwrap().to_owned();
        let sent = |name: &str| case["query"][name].as_str().map(str::to_owned);
        let what = format!("whole {conversation} {}", case["query"]);
        match mentis_ops::run(
            &ConversationWhole {
                window: Some(&looks),
            },
            &reader,
            ReadClass::Foreground,
            &request(ConversationWholeArgs {
                conversation,
                topic: sent("topic"),
                batch: sent("batch"),
                before: sent("before"),
                after: sent("after"),
                around: sent("around"),
                overlay: overlay(&answer),
            }),
        ) {
            Ok(got) => {
                let row = got.rows.into_iter().next().unwrap();
                let bytes = row.0.dumps();
                let found = wrong.len();
                compare(&mut wrong, &what, &value(row), &case["answer"]);
                if wrong.len() == found && bytes != case["raw"].as_str().unwrap() {
                    wrong.push(format!("{what}: bytes differ\n{bytes}\n{}", case["raw"]));
                }
            }
            Err(error) => wrong.push(format!("{what}: {error}")),
        }
    }
    let batch = mentis_ops::run(
        &TurnsView {
            window: Some(&looks),
        },
        &reader,
        ReadClass::Foreground,
        &request(TurnsViewArgs {
            turns: answer["batch_ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap().to_owned())
                .collect(),
            overlay: overlay(&answer),
        }),
    );
    match batch {
        Ok(batch) => compare(
            &mut wrong,
            "batch",
            &value(batch.rows.into_iter().next().unwrap()),
            &answer["batch"],
        ),
        Err(error) => wrong.push(format!("batch: {error}")),
    }
    assert!(
        wrong.is_empty(),
        "{} answers differ:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    eprintln!(
        "r42 fixture: {} Turns and {} threads exact",
        answer["every_turn"].as_array().unwrap().len(),
        answer["every_thread"].as_array().unwrap().len()
    );

    // A markerless overlay adds only the second reference.  The durable instance already makes
    // `_expectation_view` true, so this exact boolean route need not forward.
    let markerless = overlay_at(&answer, None);
    let got = mentis_ops::run(
        &TurnView {
            window: Some(&window(&brain)),
        },
        &reader,
        ReadClass::Foreground,
        &request(TurnViewArgs {
            turn: turn.clone(),
            overlay: markerless,
        }),
    )
    .unwrap();
    let got = value(got.rows.into_iter().next().unwrap());
    assert_eq!(got["expectations"][0]["live_execution"], Value::Bool(true));
    assert!(
        got["expectations"][0]["live_execution"]
            .as_array()
            .is_none()
    );

    // An absent active field cannot establish an overlay-only answer.
    let absent = Overlay::from_decoded_poll_for_server(
        None,
        Some(Arc::new(RunObservations::default())),
        Some(Position::default()),
    );
    let err = mentis_ops::run(
        &TurnView {
            window: Some(&window(&brain)),
        },
        &reader,
        ReadClass::Foreground,
        &request(TurnViewArgs {
            turn,
            overlay: absent,
        }),
    )
    .unwrap_err();
    assert!(matches!(err, mentis_ops::OpError::NotOwned { .. }));

    // A markerless overlay that changes intake's resumable answer cannot be combined with this
    // durable read.  This is the answer-changing counterpart to the no-change assertion above.
    let err = mentis_ops::run(
        &IntakeView,
        &reader,
        ReadClass::Foreground,
        &request(IntakeViewArgs {
            overlay: overlay_at(&answer, None),
        }),
    )
    .unwrap_err();
    assert!(matches!(err, mentis_ops::OpError::NotOwned { .. }));
}

#[test]
fn thread_cost_is_independent_of_tenfold_unrelated_history() {
    let (brain, answer) = world("thread-tenfold");
    let cid = answer["conversation"].as_str().unwrap().to_owned();
    let root = answer["plain_thread_root"].as_str().unwrap().to_owned();
    let live = overlay(&answer);
    let run = || {
        let reader = Brain::open(&brain).unwrap();
        let mut best = Duration::MAX;
        let mut body = None;
        for _ in 0..5 {
            let began = Instant::now();
            let got = mentis_ops::run(
                &ThreadView {
                    window: Some(&window(&brain)),
                },
                &reader,
                ReadClass::Foreground,
                &request(ThreadViewArgs {
                    conversation: cid.clone(),
                    root: root.clone(),
                    overlay: live.clone(),
                }),
            )
            .unwrap()
            .rows
            .pop()
            .unwrap();
            best = best.min(began.elapsed());
            body = Some(got.0.dumps());
        }
        (body.unwrap(), best)
    };
    // The Turn view of each shape: its versions, filings, anchors, returns, findings and asks.
    let shapes: Vec<(String, String)> = answer["shapes"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, id)| (name.clone(), id.as_str().unwrap().to_owned()))
        .collect();
    let turn_views = || {
        let reader = Brain::open(&brain).unwrap();
        shapes
            .iter()
            .map(|(name, turn)| {
                let mut best = Duration::MAX;
                let mut body = None;
                for _ in 0..5 {
                    let began = Instant::now();
                    let got = mentis_ops::run(
                        &TurnView {
                            window: Some(&window(&brain)),
                        },
                        &reader,
                        ReadClass::Foreground,
                        &request(TurnViewArgs {
                            turn: turn.clone(),
                            overlay: live.clone(),
                        }),
                    )
                    .unwrap_or_else(|error| panic!("{name}: {error}"))
                    .rows
                    .pop()
                    .unwrap();
                    best = best.min(began.elapsed());
                    body = Some(got.0.dumps());
                }
                (name.clone(), body.unwrap(), best)
            })
            .collect::<Vec<_>>()
    };
    // The whole read of the Conversation holding those shapes, as facts, a page and every Turn.
    let shaped = answer["shapes_conversation"].as_str().unwrap().to_owned();
    let whole_reads = || {
        let reader = Brain::open(&brain).unwrap();
        ["0", "3", "all"]
            .into_iter()
            .map(|batch| {
                let mut best = Duration::MAX;
                let mut body = None;
                for _ in 0..5 {
                    let began = Instant::now();
                    let got = mentis_ops::run(
                        &ConversationWhole {
                            window: Some(&window(&brain)),
                        },
                        &reader,
                        ReadClass::Foreground,
                        &request(ConversationWholeArgs {
                            conversation: shaped.clone(),
                            topic: None,
                            batch: Some(batch.to_owned()),
                            before: None,
                            after: None,
                            around: None,
                            overlay: live.clone(),
                        }),
                    )
                    .unwrap_or_else(|error| panic!("whole batch={batch}: {error}"))
                    .rows
                    .pop()
                    .unwrap();
                    best = best.min(began.elapsed());
                    body = Some(got.0.dumps());
                }
                (batch, body.unwrap(), best)
            })
            .collect::<Vec<_>>()
    };
    let whole_before = whole_reads();
    let views_before = turn_views();
    let (before, small) = run();
    let script =
        support::repo_root().join("crates/mentis-server/tests/support/object_reads_side.py");
    let grown = support::python()
        .arg(script)
        .arg("grow-unrelated")
        .arg(&brain)
        .arg("2000")
        .output()
        .unwrap();
    assert!(
        grown.status.success(),
        "{}",
        String::from_utf8_lossy(&grown.stderr)
    );
    let grown: Value = serde_json::from_slice(&grown.stdout).unwrap();
    assert_eq!(grown["turns"], 2000);
    let (after, large) = run();
    for ((batch, before, small), (_, after, large)) in whole_before.into_iter().zip(whole_reads()) {
        assert_eq!(after, before, "unrelated history changed the whole read, batch={batch}");
        eprintln!("whole read batch={batch}: {small:?} -> {large:?}");
        assert!(
            large <= small.saturating_mul(4).max(Duration::from_millis(50)),
            "tenfold unrelated-history guard, whole batch={batch}: {small:?} -> {large:?}"
        );
    }
    for ((name, before, small), (_, after, large)) in views_before.into_iter().zip(turn_views()) {
        assert_eq!(after, before, "unrelated history changed the {name} Turn view");
        eprintln!("turn view {name}: {small:?} -> {large:?}");
        assert!(
            large <= small.saturating_mul(4).max(Duration::from_millis(50)),
            "tenfold unrelated-history guard, {name}: {small:?} -> {large:?}"
        );
    }
    assert_eq!(after, before, "unrelated history changed the thread");
    eprintln!(
        "thread over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

/// Each Turn of a copied Brain: `ANSWERED`, or the words it forwards with. With a marker past
/// everything and nothing running. What `tools/r4_2/compare.py` reads ownership from.
#[test]
#[ignore = "takes MENTIS_R4_BRAIN, a copied Brain, and R42_WHY, where to write"]
fn on_a_brain_copy_why_each_turn_forwards() {
    let brain = std::env::var("MENTIS_R4_BRAIN").unwrap();
    let out = std::env::var("R42_WHY").unwrap();
    let reader = Brain::open(std::path::Path::new(&brain)).unwrap();
    let ids = rusqlite_ids(&brain);
    let live = overlay(&serde_json::json!({"active": []}));
    let mut lines = Vec::with_capacity(ids.len());
    for id in ids {
        let got = mentis_ops::run(
            &TurnView {
                window: Some(&window(std::path::Path::new(&brain))),
            },
            &reader,
            ReadClass::Foreground,
            &request(TurnViewArgs {
                turn: id.clone(),
                overlay: live.clone(),
            }),
        );
        let said = match got {
            Ok(_) => "ANSWERED".to_owned(),
            Err(mentis_ops::OpError::NotOwned { why }) => why,
            Err(other) => panic!("{id}: {other}"),
        };
        lines.push(format!("{id}\t{said}"));
    }
    std::fs::write(out, lines.join("\n")).unwrap();
}

/// The Turns, oldest first, read with Python so the test needs no driver of its own.
fn rusqlite_ids(brain: &str) -> Vec<String> {
    let script = "import sqlite3,sys;print('\\n'.join(r[0] for r in sqlite3.connect(\
        f'file:{sys.argv[1]}/corpus.db?mode=ro',uri=True).execute(\"select id from entry where \
        family='entry' and def_name='contribution' and link_relation is null order by seq\")))";
    let done = support::python()
        .args(["-c", script, brain])
        .output()
        .unwrap();
    assert!(done.status.success());
    String::from_utf8(done.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// What the whole read and each of its pieces cost on a copied, migrated Brain's largest
/// Conversations, for the record.
#[test]
#[ignore = "takes MENTIS_R4_BRAIN, a copied and migrated Brain"]
fn on_a_brain_copy_what_the_whole_read_costs() {
    let brain = std::env::var("MENTIS_R4_BRAIN").unwrap();
    let reader = Brain::open(std::path::Path::new(&brain)).unwrap();
    let script = "import sqlite3,sys;print(chr(10).join(r[0] for r in sqlite3.connect(\
        f'file:{sys.argv[1]}/corpus.db?mode=ro',uri=True).execute(\"select link_to from entry \
        where link_relation='in-conversation' group by link_to order by count(*) desc limit 4\")))";
    let done = support::python()
        .args(["-c", script, &brain])
        .output()
        .unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    let live = overlay(&serde_json::json!({"active": []}));
    let looks = window(std::path::Path::new(&brain));
    for conversation in String::from_utf8(done.stdout).unwrap().lines() {
        let timed = |what: &str, op: &dyn Fn() -> Result<usize, String>| {
            let began = Instant::now();
            let got = op();
            eprintln!("{conversation} {what}: {got:?} in {:?}", began.elapsed());
        };
        for batch in ["0", "30"] {
            timed(&format!("whole batch={batch}"), &|| {
                mentis_ops::run(
                    &ConversationWhole {
                        window: Some(&looks),
                    },
                    &reader,
                    ReadClass::Foreground,
                    &request(ConversationWholeArgs {
                        conversation: conversation.into(),
                        topic: None,
                        batch: Some(batch.into()),
                        before: None,
                        after: None,
                        around: None,
                        overlay: live.clone(),
                    }),
                )
                .map(|got| got.rows[0].0.dumps().len())
                .map_err(|error| error.to_string())
            });
        }
        for field in [ResponseField::Awaiting, ResponseField::Failures] {
            timed(&format!("{field:?}"), &|| {
                mentis_ops::run(
                    &ConversationResponses,
                    &reader,
                    ReadClass::Foreground,
                    &request(ConversationResponsesArgs {
                        conversation: conversation.into(),
                        field,
                    }),
                )
                .map(|got| got.rows[0].0.dumps().len())
                .map_err(|error| error.to_string())
            });
        }
        timed("linked", &|| {
            mentis_ops::run(
                &ConversationLinked {
                    window: Some(&looks),
                },
                &reader,
                ReadClass::Foreground,
                &request(ConversationLinkedArgs {
                    conversation: conversation.into(),
                    overlay: live.clone(),
                }),
            )
            .map(|got| got.rows[0].0.dumps().len())
            .map_err(|error| error.to_string())
        });
        timed("owed", &|| {
            mentis_ops::run(
                &mentis_ops::conversation_live::ConversationOwed,
                &reader,
                ReadClass::Foreground,
                &request(mentis_ops::conversation_live::ConversationOwedArgs {
                    conversation: conversation.into(),
                    overlay: live.clone(),
                }),
            )
            .map(|got| got.rows[0].0.dumps().len())
            .map_err(|error| error.to_string())
        });
    }
}

/// The seeded Brain of `views_caps_side.py`: Conversations past every Turn-count cap these reads
/// once forwarded at, with Python's answers to them.
fn world_past_the_caps() -> (PathBuf, Value) {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("views-{}-caps", std::process::id()));
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    let script = support::repo_root().join("crates/mentis-ops/tests/support/views_caps_side.py");
    let done = support::python().arg(script).arg(&root).output().unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    (root, serde_json::from_slice(&done.stdout).unwrap())
}

/// Every read that once forwarded at a Turn count (a batch or thread of more than 512 Turns, more
/// than 64 plain or 512 linked Turns) answers as Python does, byte for byte, inside one read
/// scope's time; and the whole read's statements do not grow with the Turns it shows.
#[test]
fn past_the_old_caps_views_match_python() {
    use mentis_ops::ReadOp;
    let (brain, answer) = world_past_the_caps();
    let reader = Brain::open(&brain).unwrap();
    let looks = window(&brain);
    let live = overlay(&serde_json::json!({"active": []}));
    let mut wrong = Vec::new();
    let mut costs: HashMap<String, (u32, usize)> = HashMap::new();
    for case in answer["whole"].as_array().unwrap() {
        let conversation = case["conversation"].as_str().unwrap().to_owned();
        let sent = |name: &str| case["query"][name].as_str().map(str::to_owned);
        let what = format!("whole {conversation} {}", case["query"]);
        let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
        let began = Instant::now();
        let got = ConversationWhole {
            window: Some(&looks),
        }
        .read(
            scope.as_mut(),
            &request(ConversationWholeArgs {
                conversation: conversation.clone(),
                topic: sent("topic"),
                batch: sent("batch"),
                before: sent("before"),
                after: sent("after"),
                around: sent("around"),
                overlay: live.clone(),
            }),
        );
        let statements = scope.statements();
        eprintln!("{what}: {statements} statements, {:?}", began.elapsed());
        match got {
            Ok(got) => {
                let row = got.rows.into_iter().next().unwrap();
                let bytes = row.0.dumps();
                let found = wrong.len();
                let got = value(row);
                let shown = got["turns"].as_array().map_or(0, Vec::len);
                compare(&mut wrong, &what, &got, &case["answer"]);
                if wrong.len() == found && bytes != case["raw"].as_str().unwrap() {
                    wrong.push(format!("{what}: bytes differ"));
                }
                if conversation == answer["big"].as_str().unwrap() {
                    costs.insert(case["query"].to_string(), (statements, shown));
                }
            }
            Err(error) => wrong.push(format!("{what}: {error}")),
        }
    }
    for case in answer["linked"].as_array().unwrap() {
        let conversation = case["conversation"].as_str().unwrap().to_owned();
        match mentis_ops::run(
            &ConversationLinked {
                window: Some(&looks),
            },
            &reader,
            ReadClass::Foreground,
            &request(ConversationLinkedArgs {
                conversation: conversation.clone(),
                overlay: live.clone(),
            }),
        ) {
            Ok(got) => compare(
                &mut wrong,
                &format!("linked {conversation}"),
                &value(got.rows.into_iter().next().unwrap()),
                &case["linked"],
            ),
            Err(error) => wrong.push(format!("linked {conversation}: {error}")),
        }
    }
    let big = answer["big"].as_str().unwrap().to_owned();
    let root = answer["long_root"].as_str().unwrap().to_owned();
    match mentis_ops::run(
        &ThreadView {
            window: Some(&looks),
        },
        &reader,
        ReadClass::Foreground,
        &request(ThreadViewArgs {
            conversation: big,
            root,
            overlay: live.clone(),
        }),
    ) {
        Ok(got) => {
            let row = got.rows.into_iter().next().unwrap();
            let bytes = row.0.dumps();
            let found = wrong.len();
            compare(&mut wrong, "thread", &value(row), &answer["thread"]);
            if wrong.len() == found && bytes != answer["thread_raw"].as_str().unwrap() {
                wrong.push("thread: bytes differ".to_owned());
            }
        }
        Err(error) => wrong.push(format!("thread: {error}")),
    }
    assert!(
        wrong.is_empty(),
        "{} answers differ:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    // A page of 30 and every unit: the Turns shown differ some thirtyfold, the statements by no
    // more than the few a Turn's rarer shapes add.
    let (page, page_shown) = costs[r#"{"batch":"30"}"#];
    let (all, all_shown) = costs[r#"{"batch":"all"}"#];
    assert!(all_shown > 512 && page_shown == 30, "{page_shown} / {all_shown} shown");
    assert!(
        all <= page + 40,
        "the whole read's statements grow with the Turns it shows: {page} for {page_shown}, \
         {all} for {all_shown}"
    );
}
