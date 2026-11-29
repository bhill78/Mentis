//! M5's Conversation window (`docs/rust/M5-conversation-window.md`): each light view is Python's
//! `_turn_view` + `_placed` for that Turn, key by key; the window pages through every root and every
//! reply exactly once; and a Conversation with ten times the history and the same newest content
//! costs the same statements and the same bytes.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use mentis_ops::conversation_window::{ConversationWindow, ConversationWindowArgs, Mode};
use mentis_ops::pyjson::Py;
use mentis_ops::views::{ConversationFields, ConversationFieldsArgs};
use mentis_ops::{ReadOp, ReadRequest};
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

fn world() -> (PathBuf, Value) {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("conversation-window-{}", std::process::id()));
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    let script =
        support::repo_root().join("crates/mentis-ops/tests/support/conversation_window_side.py");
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

fn ask(
    brain: &dyn RecordReader,
    conversation: &str,
    mode: Mode,
    size: usize,
    replies: usize,
) -> Asked {
    let mut scope = brain.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let started = Instant::now();
    let read = ConversationWindow
        .read(
            scope.as_mut(),
            &request(ConversationWindowArgs {
                conversation: conversation.to_owned(),
                mode: mode.clone(),
                size,
                replies,
            }),
        )
        .unwrap_or_else(|e| panic!("{mode:?}: {e}"));
    let elapsed = started.elapsed();
    let statements = scope.statements() - before;
    assert!(
        statements <= ConversationWindow::BUDGET.statements,
        "{mode:?}: {statements} statements"
    );
    let row = read.rows.into_iter().next().unwrap().0;
    let json = serde_json::from_str(&row.dumps()).unwrap();
    Asked {
        row,
        json,
        statements,
        elapsed,
    }
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("not text: {v}"))
}

/// Each light view is Python's, key by key; each stub is the root's own; nothing is shown twice;
/// what is pending is only what Python annotates; and the Conversation's fields are the fields
/// form's, byte for byte. Answers the ids it showed, each kind apart.
fn check(brain: &dyn RecordReader, py: &Value, cid: &str, asked: &Asked, why: &str) -> Shown {
    let views = &py["views"];
    let held: BTreeSet<&str> = py["ids"]
        .as_object()
        .unwrap()
        .values()
        .map(|ids| s(&ids["held"]))
        .collect();
    let answer = &asked.json;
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
    for id in answer["pending"].as_array().unwrap() {
        let id = s(id);
        assert!(held.contains(id), "{why}: {id} is pending");
        assert!(shown.all.insert(id.to_owned()), "{why}: {id} twice");
        shown.viewed.push(id.to_owned());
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
        Value::String(text) if text.starts_with("ent-") => {
            let next = ids.len();
            Value::String(format!("id{}", ids.entry(text.clone()).or_insert(next)))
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
    assert!(
        shown.viewed.iter().any(|id| id == s(&ids["held"])),
        "the attachment is in the window"
    );
    assert!(
        recent.json["pending"]
            .as_array()
            .unwrap()
            .contains(&ids["held"]),
        "and pending"
    );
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
    assert_eq!(
        listed,
        [&named[0], &named[1], &named[3]].map(String::as_str)
    );
    assert_eq!(shown.viewed.len(), 4);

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
}
