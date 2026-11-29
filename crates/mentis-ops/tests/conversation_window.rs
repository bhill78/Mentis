//! M5's Conversation window (`docs/rust/M5-conversation-window.md`): each light view is Python's
//! `_turn_view` + `_placed` for that Turn, key by key; the window pages through every root and every
//! reply exactly once; and a Conversation with ten times the history and the same newest content
//! costs the same statements and the same bytes. Ten times the folded roots among the same drawn
//! ones cost only their stubs, and ten times the history elsewhere in the Brain costs nothing. Parts
//! Python annotates (held, missing and corrupt files, anchors) are annotated here, so nothing of
//! the world is pending. A Topic in force pages by its Turns, as Python's focused read does, at a
//! cost that follows the Topic's window too.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mentis_ops::annotations::ConversationOrigin;
use mentis_ops::conversation_live::{
    ConversationInstructions, ConversationLinked, ConversationLinkedArgs, ConversationOwed,
    ConversationOwedArgs, ConversationResponses, ConversationResponsesArgs, ResponseField,
};
use mentis_ops::conversation_window::{ConversationWindow, ConversationWindowArgs, Mode};
use mentis_ops::overlay::Overlay;
use mentis_ops::pyjson::Py;
use mentis_ops::views::{ConversationFields, ConversationFieldsArgs};
use mentis_ops::window::{Window, classify};
use mentis_ops::{OpError, ReadOp, ReadRequest};
use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};
use serde_json::Value;

/// A's older Turns; B has ten times as many.
const H: usize = 300;
/// The window's size, and Python's `batch=` to compare it with.
const N: usize = 14;

const LIGHT: [&str; 18] = [
    "id",
    "number",
    "parts",
    "author",
    "author_alias",
    "written_by",
    "at",
    "topics",
    "answering",
    "replies",
    "agent_work",
    "revision",
    "deleted",
    "root",
    "answering_number",
    "parent_in_scope",
    "thread_replies",
    "thread_repliers",
];

/// The most a stub of a folded root adds to an answer: `{id, number, at, author, author_alias,
/// agent_work: {kind, why, to, to_name}, thread_replies}` and its separator, with room for a long
/// `why` and alias.
const STUB_BYTES: usize = 400;

fn side_script() -> PathBuf {
    support::repo_root().join("crates/mentis-ops/tests/support/conversation_window_side.py")
}

/// The front's window over the test Brain: what finishes an answer (hashes its held files).
static WINDOW: OnceLock<Window> = OnceLock::new();

fn world() -> (PathBuf, Value) {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("conversation-window-{}", std::process::id()));
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    let started = Instant::now();
    let done = support::python()
        .arg(side_script())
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
    assert!(WINDOW.set(Window::new(&root, &root)).is_ok());
    (root, serde_json::from_slice(&done.stdout).unwrap())
}

struct Asked {
    row: Py,
    json: Value,
    statements: u32,
    elapsed: Duration,
}

fn request<A>(args: A) -> ReadRequest<A> {
    ReadRequest {
        args,
        cursor: None,
        limit: None,
        deadline: Instant::now() + Duration::from_secs(60),
    }
}

fn origin(brain: &dyn RecordReader, conversation: &str) -> (Value, u32) {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let got = ConversationOrigin
        .read(scope.as_mut(), &request(conversation.to_owned()))
        .unwrap();
    let statements = scope.statements() - before;
    assert!(statements <= ConversationOrigin::BUDGET.statements);
    (
        serde_json::from_str(&got.rows[0].0.dumps()).unwrap(),
        statements,
    )
}

fn instructions(brain: &dyn RecordReader, conversation: &str) -> (Value, u32) {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let got = ConversationInstructions
        .read(scope.as_mut(), &request(conversation.to_owned()))
        .unwrap();
    let statements = scope.statements() - before;
    assert!(statements <= ConversationInstructions::BUDGET.statements);
    (
        serde_json::from_str(&got.rows[0].0.dumps()).unwrap(),
        statements,
    )
}

fn linked(brain: &dyn RecordReader, conversation: &str) -> (Value, u32) {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let got = ConversationLinked {
        window: WINDOW.get(),
    }
    .read(
        scope.as_mut(),
        &request(ConversationLinkedArgs {
            conversation: conversation.to_owned(),
            overlay: Overlay::default(),
        }),
    )
    .unwrap();
    let statements = scope.statements() - before;
    assert!(statements <= ConversationLinked::BUDGET.statements);
    (
        serde_json::from_str(&got.rows[0].0.dumps()).unwrap(),
        statements,
    )
}

fn responses(brain: &dyn RecordReader, conversation: &str, field: ResponseField) -> (Value, u32) {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let got = ConversationResponses
        .read(
            scope.as_mut(),
            &request(ConversationResponsesArgs {
                conversation: conversation.to_owned(),
                field,
            }),
        )
        .unwrap();
    let statements = scope.statements() - before;
    assert!(statements <= ConversationResponses::BUDGET.statements);
    (
        serde_json::from_str(&got.rows[0].0.dumps()).unwrap(),
        statements,
    )
}

fn owed(brain: &dyn RecordReader, conversation: &str) -> (Value, u32) {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let got = ConversationOwed
        .read(
            scope.as_mut(),
            &request(ConversationOwedArgs {
                conversation: conversation.to_owned(),
                overlay: Overlay::from_decoded_poll_for_server(
                    Some(std::sync::Arc::new(Vec::new())),
                    None,
                    None,
                ),
            }),
        )
        .unwrap();
    let statements = scope.statements() - before;
    assert!(statements <= ConversationOwed::BUDGET.statements);
    (
        serde_json::from_str(&got.rows[0].0.dumps()).unwrap(),
        statements,
    )
}

fn ask(
    brain: &dyn RecordReader,
    conversation: &str,
    mode: Mode,
    size: usize,
    replies: usize,
) -> Asked {
    focused(brain, conversation, None, mode, size, replies).unwrap_or_else(|e| panic!("{e}"))
}

/// The window, read and then finished with no scope held, as the front reads it.
fn focused(
    brain: &dyn RecordReader,
    conversation: &str,
    topic: Option<&str>,
    mode: Mode,
    size: usize,
    replies: usize,
) -> Result<Asked, OpError> {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let started = Instant::now();
    let mut read = ConversationWindow.read(
        scope.as_mut(),
        &request(ConversationWindowArgs {
            conversation: conversation.to_owned(),
            mode: mode.clone(),
            size,
            replies,
            topic: topic.map(str::to_owned),
        }),
    )?;
    let statements = scope.statements() - before;
    drop(scope);
    let row = read.rows.pop().unwrap().0.finish(WINDOW.get().unwrap());
    let elapsed = started.elapsed();
    assert!(
        statements <= ConversationWindow::BUDGET.statements,
        "{mode:?}: {statements} statements"
    );
    let json = serde_json::from_str(&row.dumps()).unwrap();
    Ok(Asked {
        row,
        json,
        statements,
        elapsed,
    })
}

/// Bytes of the answer's folded stubs, each as it is written into the answer.
fn stub_bytes(row: &Py) -> Vec<usize> {
    let Py::Dict(items) = row else {
        panic!("not an answer")
    };
    match items.iter().find(|(k, _)| k == "folded") {
        Some((_, Py::List(stubs))) => stubs.iter().map(|stub| stub.dumps().len()).collect(),
        _ => panic!("no folded list"),
    }
}

/// `turns` and `pending`, normalised as `normalised` does, with numbers left out: folded roots
/// between them move every number, and nothing else.
fn unnumbered(answer: &Value) -> Value {
    fn strip(v: &mut Value) {
        match v {
            Value::Array(items) => items.iter_mut().for_each(strip),
            Value::Object(members) => {
                for (k, v) in members.iter_mut() {
                    if matches!(k.as_str(), "number" | "answering_number") {
                        *v = Value::Null;
                    } else {
                        strip(v);
                    }
                }
            }
            _ => {}
        }
    }
    let both = Value::Array(vec![answer["turns"].clone(), answer["pending"].clone()]);
    let mut out = normalised(&both, 0, &mut HashMap::new(), "");
    strip(&mut out);
    out
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("not text: {v}"))
}

/// Each light view is Python's, key by key (as the focused read places it, with a Topic in force);
/// each stub is the root's own; nothing is shown twice; nothing is pending; and the Conversation's
/// fields are the fields form's, byte for byte. Answers the ids it showed, each kind apart.
fn check(brain: &dyn RecordReader, py: &Value, cid: &str, asked: &Asked, why: &str) -> Shown {
    let answer = &asked.json;
    let views = match answer["window"].get("topic") {
        None => &py["views"],
        Some(topic) => {
            assert_eq!(*topic, py["ids"][cid]["topic"], "{why}: the Topic");
            &py["topic"][cid]["views"]
        }
    };
    let mut shown = Shown::default();
    for turn in answer["turns"].as_array().unwrap() {
        let id = s(&turn["id"]);
        let theirs = &views[id];
        assert!(theirs.is_object(), "{why}: Python has no view of {id}");
        for key in LIGHT {
            assert_eq!(turn[key], theirs[key], "{why}: {id} {key}");
        }
        if let Some(page) = turn.get("reply_page") {
            assert_eq!(
                page["shown"].as_u64().unwrap() + page["more"].as_u64().unwrap(),
                turn["thread_replies"].as_u64().unwrap(),
                "{why}: {id}'s reply page"
            );
        }
        assert!(shown.all.insert(id.to_owned()), "{why}: {id} twice");
        shown.viewed.push(id.to_owned());
    }
    if let Some(id) = answer["pending"].as_array().unwrap().first() {
        panic!("{why}: {id} is pending");
    }
    for stub in answer["folded"].as_array().unwrap() {
        let id = s(&stub["id"]);
        let theirs = &views[id];
        for key in ["number", "at", "author", "author_alias", "thread_replies"] {
            assert_eq!(stub[key], theirs[key], "{why}: folded {id} {key}");
        }
        assert!(stub["agent_work"].is_object(), "{why}: {id} folded");
        assert_eq!(
            stub["agent_work"], theirs["agent_work"],
            "{why}: folded {id}"
        );
        assert_eq!(theirs["root"], stub["id"], "{why}: folded {id} is a root");
        assert!(shown.all.insert(id.to_owned()), "{why}: {id} twice");
        shown.folded.push(id.to_owned());
    }
    // `name about participants topics`, exactly the fields form's bytes, and Python's values.
    let mut fields = Vec::new();
    if let Py::Dict(items) = &asked.row {
        fields.extend(
            items
                .iter()
                .filter(|(k, _)| {
                    matches!(
                        k.as_str(),
                        "id" | "name" | "about" | "participants" | "topics"
                    )
                })
                .cloned(),
        );
    }
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let form = ConversationFields
        .read(
            scope.as_mut(),
            &request(ConversationFieldsArgs {
                conversation: cid.to_owned(),
                fields: ["name", "about", "participants", "topics"]
                    .map(str::to_owned)
                    .to_vec(),
            }),
        )
        .unwrap();
    assert_eq!(
        Py::Dict(fields).dumps(),
        form.rows[0].0.dumps(),
        "{why}: fields"
    );
    for key in ["name", "about", "participants", "topics"] {
        assert_eq!(answer[key], py["fields"][cid][key], "{why}: {key}");
    }
    assert_eq!(
        answer["window"]["turns_total"], py["batch"][cid]["turns_total"],
        "{why}"
    );
    shown
}

#[derive(Default)]
struct Shown {
    all: BTreeSet<String>,
    viewed: Vec<String>,
    folded: Vec<String>,
}

/// The same answer read past what history changes: ids by first appearance, times as nothing, and
/// a number as its distance from the newest Turn.
fn normalised(value: &Value, total: i64, ids: &mut HashMap<String, usize>, key: &str) -> Value {
    match value {
        Value::String(text)
            if text.starts_with("ent-")
                || text.starts_with("adm-")
                || text.starts_with("opr-")
                || (text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())) =>
        {
            let next = ids.len();
            Value::String(format!("id{}", ids.entry(text.clone()).or_insert(next)))
        }
        Value::String(text) if text.starts_with("/api/artifacts/") => {
            let next = ids.len();
            Value::String(format!("url{}", ids.entry(text.clone()).or_insert(next)))
        }
        Value::Number(n) if n.is_f64() => Value::Null,
        Value::Number(n)
            if matches!(
                key,
                "number" | "first" | "last" | "answering_number" | "older" | "turns_total"
            ) =>
        {
            Value::from(total - n.as_i64().unwrap())
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| normalised(item, total, ids, key))
                .collect(),
        ),
        Value::Object(members) => Value::Object(
            members
                .iter()
                .map(|(k, v)| (k.clone(), normalised(v, total, ids, k)))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[test]
fn the_window_is_pythons_view_of_each_turn_and_its_cost_follows_the_window() {
    let (root, py) = world();
    let brain = Brain::open(&root).unwrap();
    let a = s(&py["a"]).to_owned();
    let b = s(&py["b"]).to_owned();
    let ids = &py["ids"][&a];
    let roots: Vec<&str> = py["roots"][&a].as_array().unwrap().iter().map(s).collect();

    // The dedicated lineage read is Python's exact origin and reaches only the child, anchor,
    // anchored Turn and parent Conversation. Ten times the parent's unrelated history changes
    // neither its statement cost nor the normalised answer.
    let (plain_origin, plain_cost) = origin(&brain, &a);
    assert_eq!(plain_origin["origin"], py["origin"][&a]);
    let child_a = s(&ids["child"]);
    let child_b = s(&py["ids"][&b]["child"]);
    let (origin_a, cost_a) = origin(&brain, child_a);
    let (origin_b, cost_b) = origin(&brain, child_b);
    assert_eq!(origin_a["origin"], py["origin"][child_a]);
    assert_eq!(origin_b["origin"], py["origin"][child_b]);
    assert_eq!(
        cost_a, cost_b,
        "origin cost follows lineage, not parent history"
    );
    assert!(
        plain_cost < cost_a,
        "a Conversation with no origin stops at its link lookup"
    );
    assert_eq!(
        normalised(&origin_a["origin"], 0, &mut HashMap::new(), ""),
        normalised(&origin_b["origin"], 0, &mut HashMap::new(), ""),
    );

    // The active placements whose current Kind directs work: ordinary instruction text and a
    // Persona's behaviour. Ten times the Conversation history changes neither answer nor cost.
    let (instructions_a, instructions_cost_a) = instructions(&brain, &a);
    let (instructions_b, instructions_cost_b) = instructions(&brain, &b);
    assert_eq!(instructions_a["instructions"], py["instructions"][&a]);
    assert_eq!(instructions_b["instructions"], py["instructions"][&b]);
    assert_eq!(instructions_cost_a, instructions_cost_b);
    assert_eq!(
        normalised(&instructions_a["instructions"], 0, &mut HashMap::new(), "",),
        normalised(&instructions_b["instructions"], 0, &mut HashMap::new(), "",),
    );

    // Linked Turns are read as they stand in their own home, with the linker's identity and the
    // target Conversation added. Ten times the target's unrelated Turn history changes neither
    // the answer nor its statement cost.
    let (linked_a, linked_cost_a) = linked(&brain, &a);
    let (linked_b, linked_cost_b) = linked(&brain, &b);
    assert_eq!(linked_a, py["linked"][&a]);
    assert_eq!(linked_b, py["linked"][&b]);
    assert_eq!(linked_cost_a, linked_cost_b);
    assert_eq!(
        normalised(&linked_a, 0, &mut HashMap::new(), ""),
        normalised(&linked_b, 0, &mut HashMap::new(), ""),
    );

    for (field, key) in [
        (ResponseField::Awaiting, "awaiting"),
        (ResponseField::Failures, "failures"),
    ] {
        let (left, left_cost) = responses(&brain, &a, field);
        let (right, right_cost) = responses(&brain, &b, field);
        assert_eq!(left, py[key][&a]);
        assert_eq!(right, py[key][&b]);
        assert_eq!(left_cost, right_cost);
        assert_eq!(
            normalised(&left, 0, &mut HashMap::new(), ""),
            normalised(&right, 0, &mut HashMap::new(), ""),
        );
    }

    // Open obligations are selected by Conversation and shaped in one batch, including their
    // thread ancestry and aliases. Ten times the target's unrelated Turns changes neither bytes
    // nor statement cost.
    let (owed_a, owed_cost_a) = owed(&brain, &a);
    let (owed_b, owed_cost_b) = owed(&brain, &b);
    assert_eq!(owed_a, py["owed"][&a]);
    assert_eq!(owed_b, py["owed"][&b]);
    assert_eq!(owed_cost_a, owed_cost_b);
    assert_eq!(
        normalised(&owed_a, 0, &mut HashMap::new(), ""),
        normalised(&owed_b, 0, &mut HashMap::new(), ""),
    );

    // The newest window: Python's `batch=N` starts where it does, and it holds folded agent work.
    let recent = ask(&brain, &a, Mode::Recent, N, 5);
    let shown = check(&brain, &py, &a, &recent, "recent");
    let window = &recent.json["window"];
    assert_eq!(window["first"], py["batch"][&a]["first"], "recent's first");
    assert_eq!(window["last"], py["batch"][&a]["last"], "recent's last");
    assert_eq!(
        window["older"].as_i64().unwrap(),
        window["first"].as_i64().unwrap() - 1
    );
    assert!(shown.folded.len() >= 5, "{:?}", shown.folded);
    // Its parts are annotated as Python annotates them: what stands behind each file, read now.
    let held = recent.json["turns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == ids["held"])
        .expect("the attachments are in the window");
    let states: Vec<&str> = held["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["artifact"]["state"].as_str())
        .collect();
    assert_eq!(
        states,
        ["held", "held-but-missing", "held-but-corrupt", "held"],
        "{held}"
    );
    // And the anchored replies their anchors: a range of a version since edited, and a whole
    // version (in the thread of root one).
    let r1_thread = ask(
        &brain,
        &a,
        Mode::Thread {
            root: s(&ids["r1"]).to_owned(),
            skip: 0,
        },
        N,
        64,
    );
    check(&brain, &py, &a, &r1_thread, "root one's thread");
    let anchored: Vec<Value> = [&recent, &r1_thread]
        .iter()
        .flat_map(|asked| asked.json["turns"].as_array().unwrap())
        .flat_map(|t| t["parts"].as_array().unwrap())
        .filter_map(|p| p.get("anchor_view").cloned())
        .collect();
    for kind in ["text-range", "version"] {
        assert!(
            anchored.iter().any(|v| v["selector"]["type"] == kind),
            "{kind}: {anchored:?}"
        );
    }
    assert!(
        anchored
            .iter()
            .any(|v| v["likeness_in_current"]["occurrences"] == 0),
        "{anchored:?}"
    );
    // The agent chain under the drawn follow-up: each link classified as it is alone.
    let chain = ask(
        &brain,
        &a,
        Mode::Thread {
            root: s(&ids["chained"]).to_owned(),
            skip: 0,
        },
        N,
        64,
    );
    check(&brain, &py, &a, &chain, "chain");
    for (turn, key) in [(&ids["edited"], "revision"), (&ids["gone"], "deleted")] {
        let view = recent.json["turns"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == *turn)
            .unwrap_or_else(|| panic!("{key} Turn shown"));
        assert!(view[key].is_object(), "{key}: {view}");
    }

    // Back through every root, and forward through every root: each once, and every reply of a
    // drawn root on its page.
    for forward in [false, true] {
        let mut seen: Vec<String> = Vec::new();
        let mut at: Option<i64> = None;
        loop {
            let mode = match (forward, at) {
                (false, None) => Mode::Recent,
                (false, Some(first)) => Mode::Before(first as u64),
                (true, None) => Mode::After(0),
                (true, Some(last)) => Mode::After(last as u64),
            };
            let page = ask(&brain, &a, mode, 7, 64);
            let shown = check(&brain, &py, &a, &page, "paging");
            let window = &page.json["window"];
            let edge = if forward {
                &window["last"]
            } else {
                &window["first"]
            };
            let Some(edge) = edge.as_i64() else {
                break;
            };
            let mut here: Vec<String> = shown
                .viewed
                .iter()
                .chain(&shown.folded)
                .filter(|id| py["views"][id.as_str()]["root"] == Value::String((*id).clone()))
                .cloned()
                .collect();
            here.sort_by_key(|id| py["views"][id.as_str()]["number"].as_i64());
            seen.extend(here);
            at = Some(edge);
        }
        if !forward {
            seen.sort_by_key(|id| py["views"][id.as_str()]["number"].as_i64());
        }
        assert_eq!(seen, roots, "forward: {forward}");
    }

    // Around a reply three deep: its thread, with it and its ancestors in `turns`.
    let deep = s(&ids["deep"]);
    let number = py["views"][deep]["number"].as_u64().unwrap();
    let around = ask(&brain, &a, Mode::Around(number), 6, 0);
    let shown = check(&brain, &py, &a, &around, "around");
    for id in [s(&ids["r1"]), deep] {
        assert!(shown.viewed.iter().any(|v| v == id), "around shows {id}");
    }

    // A thread bigger than a page, paged through: every descendant, once, in order.
    let big = s(&ids["big"]);
    let mut paged = Vec::new();
    let mut skip = 0;
    loop {
        let page = ask(
            &brain,
            &a,
            Mode::Thread {
                root: big.to_owned(),
                skip,
            },
            N,
            7,
        );
        let shown = check(&brain, &py, &a, &page, "thread");
        paged.extend(shown.viewed);
        skip += 7;
        let more = page.json["window"]["more"].as_u64().unwrap();
        if more == 0 {
            break;
        }
        assert_eq!(
            more as usize,
            py["under"][big].as_array().unwrap().len() - skip
        );
    }
    let mut want = vec![big.to_owned()];
    want.extend(
        py["under"][big]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| s(v).to_owned()),
    );
    assert!(want.len() > 30);
    assert_eq!(paged, want);
    // The recent window's page of the big thread says exactly how much more there is.
    let page = recent.json["turns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == big)
        .expect("the big thread is drawn");
    assert_eq!(page["reply_page"]["shown"], 5);
    assert_eq!(
        page["reply_page"]["more"].as_u64().unwrap() as usize,
        want.len() - 1 - 5
    );

    // Named Turns, in the order asked; what isn't this Conversation's is left out.
    let named = ["edited", "gone", "held", "r1"].map(|k| s(&ids[k]).to_owned());
    let mut asked: Vec<String> = named.to_vec();
    asked.insert(2, s(&py["ids"][&b]["r1"]).to_owned());
    let by_id = ask(&brain, &a, Mode::Ids(asked), N, 0);
    let shown = check(&brain, &py, &a, &by_id, "ids");
    let listed: Vec<&str> = by_id.json["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| s(&t["id"]))
        .collect();
    assert_eq!(listed, named.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(shown.viewed.len(), 4);

    // A Topic in force: its Turns are the units, flat, and each is placed in the Topic's scope.
    let topic = s(&ids["topic"]).to_owned();
    let units: Vec<&str> = py["topic"][&a]["units"]
        .as_array()
        .unwrap()
        .iter()
        .map(s)
        .collect();
    let on = focused(&brain, &a, Some(&topic), Mode::Recent, N, 5).unwrap();
    let shown = check(&brain, &py, &a, &on, "topic");
    let window = &on.json["window"];
    for key in ["first", "last", "older", "newer", "units_total"] {
        assert_eq!(window[key], py["topic"][&a]["batch"][key], "topic's {key}");
    }
    assert!(
        !shown.folded.is_empty(),
        "a folded unit: {:?}",
        shown.folded
    );
    assert!(
        shown.viewed.iter().all(|id| units.contains(&id.as_str())),
        "only the Topic's"
    );
    assert!(
        on.json["turns"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t.get("reply_page").is_none()),
        "nothing under a unit"
    );
    let scoped: BTreeSet<String> = on.json["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["parent_in_scope"].to_string())
        .collect();
    assert_eq!(
        scoped.len(),
        3,
        "filed replies whose parents are and aren't filed: {scoped:?}"
    );
    for forward in [false, true] {
        let mut seen: Vec<String> = Vec::new();
        let mut at: Option<i64> = None;
        loop {
            let mode = match (forward, at) {
                (false, None) => Mode::Recent,
                (false, Some(first)) => Mode::Before(first as u64),
                (true, None) => Mode::After(0),
                (true, Some(last)) => Mode::After(last as u64),
            };
            let page = focused(&brain, &a, Some(&topic), mode, 2, 64).unwrap();
            let shown = check(&brain, &py, &a, &page, "topic paging");
            let window = &page.json["window"];
            let edge = if forward {
                &window["last"]
            } else {
                &window["first"]
            };
            let Some(edge) = edge.as_i64() else {
                break;
            };
            seen.extend(shown.viewed.iter().chain(&shown.folded).cloned());
            at = Some(edge);
        }
        seen.sort_by_key(|id| py["topic"][&a]["views"][id.as_str()]["number"].as_i64());
        assert_eq!(seen, units, "topic, forward: {forward}");
    }
    let deep_number = py["views"][deep]["number"].as_u64().unwrap();
    let around = focused(&brain, &a, Some(&topic), Mode::Around(deep_number), 3, 0).unwrap();
    let shown = check(&brain, &py, &a, &around, "topic around");
    assert!(
        shown.viewed.iter().any(|v| v == deep),
        "around shows {deep}"
    );
    let b1_number = py["views"][s(&ids["r1"])]["number"].as_u64().unwrap();
    for (mode, what) in [
        (Mode::Around(b1_number), "around a Turn the Topic hasn't"),
        (
            Mode::Thread {
                root: big.to_owned(),
                skip: 0,
            },
            "a thread under a Topic",
        ),
        (Mode::Ids(vec![deep.to_owned()]), "ids under a Topic"),
    ] {
        assert!(
            matches!(
                focused(&brain, &a, Some(&topic), mode, N, 5),
                Err(OpError::NotOwned { .. })
            ),
            "{what} goes on to Python"
        );
    }

    // Tenfold: the same newest content after ten times the history.
    let big_b = ask(&brain, &b, Mode::Recent, N, 5);
    check(&brain, &py, &b, &big_b, "tenfold");
    let (ta, tb) = (
        recent.json["window"]["turns_total"].as_i64().unwrap(),
        big_b.json["window"]["turns_total"].as_i64().unwrap(),
    );
    assert!(tb >= ta + 9 * H as i64);
    eprintln!(
        "recent window, {N} roots: A ({ta} Turns) {} statements, {} bytes, {:?}; \
         B ({tb} Turns) {} statements, {} bytes, {:?}",
        recent.statements,
        recent.row.dumps().len(),
        recent.elapsed,
        big_b.statements,
        big_b.row.dumps().len(),
        big_b.elapsed,
    );
    assert_eq!(recent.statements, big_b.statements, "statements");
    let (na, nb) = (
        normalised(&recent.json, ta, &mut HashMap::new(), ""),
        normalised(&big_b.json, tb, &mut HashMap::new(), ""),
    );
    assert_eq!(na, nb, "the same answer, past what history changes");
    // What is left is the digits of numbers and of times: a few bytes a Turn, never the history.
    let (la, lb) = (
        recent.row.dumps().len() as i64,
        big_b.row.dumps().len() as i64,
    );
    assert!((lb - la).abs() * 50 <= la, "bytes: {la} and {lb}");
    // And with the Topic in force: the same statements and the same answer.
    let topic_b = s(&py["ids"][&b]["topic"]).to_owned();
    let on_b = focused(&brain, &b, Some(&topic_b), Mode::Recent, N, 5).unwrap();
    check(&brain, &py, &b, &on_b, "tenfold topic");
    eprintln!(
        "topic window, {N} units: A {} statements, {} bytes, {:?}; B {} statements, {} bytes, {:?}",
        on.statements,
        on.row.dumps().len(),
        on.elapsed,
        on_b.statements,
        on_b.row.dumps().len(),
        on_b.elapsed,
    );
    assert_eq!(on.statements, on_b.statements, "topic statements");
    // `older` and `newer` count the Topic's Turns, not numbers: the same in both.
    let (mut ja, mut jb) = (on.json.clone(), on_b.json.clone());
    assert_eq!(ja["window"]["older"], jb["window"]["older"]);
    ja["window"]["older"] = Value::Null;
    jb["window"]["older"] = Value::Null;
    assert_eq!(
        normalised(&ja, ta, &mut HashMap::new(), ""),
        normalised(&jb, tb, &mut HashMap::new(), ""),
        "the same focused answer, past what history changes"
    );
    let (fa, fb) = (on.row.dumps().len() as i64, on_b.row.dumps().len() as i64);
    assert!((fb - fa).abs() * 50 <= fa, "topic bytes: {fa} and {fb}");

    // Fold density: C is A with ten times A's folded roots interleaved among its newest drawn
    // roots, as the newest window of a big Conversation is on TEST. The window draws the same roots
    // with the same views and the same reply pages; the folded roots are stubs and nothing else; the
    // bytes grow by the stubs alone; and the statements by at most the fold scan's further chunks
    // (`SCAN_CHUNKS` = 7 a side, so at most 6 more `classify` calls than A's), whatever the folded
    // count up to the 400-root scan bound.
    let c = s(&py["c"]).to_owned();
    let extra = py["extra"].as_u64().unwrap() as usize;
    let dense = ask(&brain, &c, Mode::Recent, N, 5);
    let shown_c = check(&brain, &py, &c, &dense, "fold-dense");
    let window = &dense.json["window"];
    assert_eq!(
        window["first"], py["batch"][&c]["first"],
        "fold-dense first"
    );
    assert_eq!(window["last"], py["batch"][&c]["last"], "fold-dense last");
    let folded_a = recent.json["folded"].as_array().unwrap().len();
    assert_eq!(shown_c.folded.len(), folded_a + extra, "C's folded stubs");
    assert_eq!(shown_c.folded.len(), 10 * folded_a, "ten times A's");
    assert_eq!(
        unnumbered(&dense.json),
        unnumbered(&recent.json),
        "C draws A's roots, with A's views and reply pages"
    );
    // Every folded root of C's span is a stub, and none is a view.
    let (first, last) = (
        window["first"].as_i64().unwrap(),
        window["last"].as_i64().unwrap(),
    );
    let folded_roots: BTreeSet<&str> = py["roots"][&c]
        .as_array()
        .unwrap()
        .iter()
        .map(s)
        .filter(|id| {
            let view = &py["views"][*id];
            let number = view["number"].as_i64().unwrap_or(0);
            view["agent_work"].is_object() && (first..=last).contains(&number)
        })
        .collect();
    assert_eq!(
        shown_c
            .folded
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        folded_roots,
        "C's folded roots, as stubs"
    );
    assert!(
        shown_c
            .viewed
            .iter()
            .all(|id| !folded_roots.contains(id.as_str())),
        "no folded root is viewed"
    );
    let (lc, stubs) = (dense.row.dumps().len() as i64, stub_bytes(&dense.row));
    let widest = stubs.iter().max().copied().unwrap_or(0);
    assert!(widest + 2 <= STUB_BYTES, "a stub of {widest} bytes");
    assert!(
        lc - la <= (extra * STUB_BYTES) as i64,
        "bytes: A {la}, C {lc}, {extra} more folded"
    );
    assert!(
        dense.statements <= recent.statements + 6 * classify::STATEMENTS,
        "statements: A {}, C {}",
        recent.statements,
        dense.statements
    );
    eprintln!(
        "fold-dense window, {N} roots: A ({folded_a} folded) {} statements, {la} bytes, {:?}; \
         C ({} folded, {} Turns) {} statements, {lc} bytes ({} a stub, widest {widest}), {:?}",
        recent.statements,
        recent.elapsed,
        shown_c.folded.len(),
        window["turns_total"],
        dense.statements,
        (lc - la) / extra as i64,
        dense.elapsed,
    );

    // Brain growth elsewhere: ten times A's history in ten other Conversations (Turns, replies,
    // acts, folded agent work). A's window is the same answer, byte for byte, at the same cost.
    drop(brain);
    let started = Instant::now();
    let done = support::python()
        .arg(side_script())
        .arg("grow")
        .arg(&root)
        .arg(H.to_string())
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let grown: Value = serde_json::from_slice(&done.stdout).unwrap();
    eprintln!(
        "Python grew the Brain by {grown} in {:?}",
        started.elapsed()
    );
    assert!(grown["turns"].as_i64().unwrap() >= 10 * ta);
    let brain = Brain::open(&root).unwrap();
    let again = ask(&brain, &a, Mode::Recent, N, 5);
    check(&brain, &py, &a, &again, "grown");
    eprintln!(
        "recent window of A in the grown Brain: {} statements, {} bytes, {:?} \
         (before: {} statements, {la} bytes, {:?})",
        again.statements,
        again.row.dumps().len(),
        again.elapsed,
        recent.statements,
        recent.elapsed,
    );
    assert_eq!(again.statements, recent.statements, "grown: statements");
    assert_eq!(
        again.row.dumps(),
        recent.row.dumps(),
        "grown: the same answer"
    );
}
