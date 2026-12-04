//! **Byte equality against Python, or forwarded.** The owner's governance routes through their
//! handlers, on one changed BRAIN-SEED holding Kinds with authoring declarations, governed material
//! on every ground and subjects written several ways. `support/governance_side.py` says what Python
//! says.
//!
//! A read that always forwarded would pass, so each is counted by what it is, the counts are printed
//! (`-- --nocapture`), and what must be answered is asserted to have been.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use mentis_ops::conversation_live::ConversationGoverns;
use mentis_ops::governance::record::{EntryArgs, EntryDetail};
use mentis_ops::window::Window;
use mentis_ops::{ReadOp, ReadRequest};
use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};
use mentis_server::front::snapshot::Snapshots;
use mentis_server::handlers::{self, Ask, Context, Reply};
use mentis_server::mars::runs::Runs;
use serde_json::Value;

fn dist() -> PathBuf {
    support::fixtures()
        .join("py-b8e324c")
        .join("apps")
        .join("fluid-web")
        .join("dist")
}

fn side(args: &[&str]) -> String {
    let script = support::repo_root()
        .join("crates")
        .join("mentis-server")
        .join("tests")
        .join("support")
        .join("governance_side.py");
    let done = support::python()
        .env("MENTIS_FLUID_DIST", dist())
        .arg(script)
        .args(args)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "Python failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).expect("Python's output is UTF-8")
}

fn world() -> &'static (PathBuf, Value) {
    static WORLD: OnceLock<(PathBuf, Value)> = OnceLock::new();
    WORLD.get_or_init(|| {
        let brain = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("governance-reads-{}", std::process::id()))
            .join("brain");
        support::seed(&brain);
        side(&["change", brain.to_str().unwrap()]);
        let answers = side(&["wire", brain.to_str().unwrap()]);
        (brain, serde_json::from_str(&answers).unwrap())
    })
}

fn context(brain: &Path) -> Context {
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(brain).unwrap());
    let brain_key = mentis_server::front::brain::key(brain, record.as_ref());
    Context {
        dist: dist(),
        brain: brain.to_path_buf(),
        record,
        brain_key,
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(Arc::new(
            Runs::new(),
        ))),
        window: Arc::new(Window::new(brain, &dist())),
        runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
    current_work: mentis_ops::current_work::CurrentWork::new(),
    }
}

/// `query` as a head holds it: anything past printable ASCII as Latin-1 text.
fn answered(name: &str, context: &Context, path: &str, query: &str) -> Reply {
    let route = handlers::find(name).expect("this build has the route");
    (route.answer)(context, &asked(path, query))
}

fn asked(path: &str, query: &str) -> Ask {
    Ask {
        gone: Arc::new(AtomicBool::new(false)),
        method: "GET".to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers: Vec::new(),
    }
}

fn cut(text: &str) -> String {
    if text.chars().count() <= 600 {
        return text.to_owned();
    }
    let head: String = text.chars().take(600).collect();
    format!("{head}...")
}

/// Where two answers first differ, with a little before it.
fn differ(want: &str, got: &str) -> String {
    let at = want
        .bytes()
        .zip(got.bytes())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| want.len().min(got.len()));
    let from = |text: &str| {
        let mut start = at.saturating_sub(200).min(text.len());
        while !text.is_char_boundary(start) {
            start -= 1;
        }
        cut(&text[start..])
    };
    format!(
        "at byte {at}\n  python {}\n  rust   {}",
        from(want),
        from(got)
    )
}

#[derive(Default, Clone, Copy)]
struct Count {
    answered: u32,
    forwarded: u32,
}

/// Every `(route, sort)` that must be answered at least once, so a read that always forwards fails.
const MUST_ANSWER: &[(&str, &str)] = &[
    ("kinds", "definitions"),
    ("record-provenance", "provenance"),
    ("record-neighborhood", "neighborhood"),
    ("record-who", "who"),
    ("record-who", "who runtimes"),
    ("record-entry-rest", "rest"),
    ("record-operational", "operational"),
    ("record-entry", "entry"),
    ("record-entry", "missing"),
    ("record-entry-activities", "activities"),
    ("record-entry-activities", "missing"),
    ("governed", "register"),
    ("governed", "refused"),
    ("fluid-governed", "register"),
    ("fluid-governed", "refused"),
    ("governance-authoring", "listing"),
    ("fluid-governance-authoring", "listing"),
    ("governance-subjects", "subjects"),
    ("conversation-governs", "governs"),
    ("ladder-item", "item"),
    ("ladder-item", "other entry"),
    ("ladder-item", "limit"),
    ("ladder-item", "missing"),
    ("ladder-browse", "browse"),
    ("ladder-browse", "refused"),
    ("ladder-browse", "needs you"),
    ("ladder-summaries-missing", "missing"),
    ("ladder-summaries-missing", "refused"),
    ("ladder-items", "list"),
    ("ladder-items", "refused"),
    ("ladder-adopted", "list"),
    ("ladder-adopted", "refused"),
    ("ladder-adoption", "cards"),
    ("ladder-resolve", "id"),
    ("ladder-resolve", "artifact"),
    ("ladder-resolve", "post"),
    ("ladder-resolve", "refused"),
    ("suitability", "suitability"),
    ("governance-history", "history"),
    ("governance-history", "refused"),
    ("governance-disputes", "disputes"),
    ("governance-standing", "standing"),
    ("governance-standing", "refused"),
    ("governance-applies", "applies"),
    ("governance-conditions", "conditions"),
    ("governance-conditions", "refused"),
    ("governance-execution", "execution"),
    ("governance-deliveries", "deliveries"),
    ("governance-deliveries", "refused"),
    ("governance-questions", "questions"),
    ("governance-questions", "refused"),
    ("governance-since", "since"),
];

#[test]
fn every_governance_read_is_python_s_bytes_or_forwarded() {
    let (brain, world) = world();
    compare(
        &context(brain),
        world["cases"].as_array().unwrap(),
        MUST_ANSWER,
    );
}

#[test]
fn permanently_erased_governing_content_never_re_materialises() {
    let brain = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("governs-erasure-{}", std::process::id()))
        .join("brain");
    support::seed(&brain);
    let seeded: Value =
        serde_json::from_str(&side(&["seed-erasure", brain.to_str().unwrap()])).unwrap();
    let case: Value = serde_json::from_str(&side(&[
        "wire-erasure",
        brain.to_str().unwrap(),
        seeded["conversation"].as_str().unwrap(),
        seeded["instruction"].as_str().unwrap(),
        seeded["owner"].as_str().unwrap(),
        seeded["post"].as_str().unwrap(),
        seeded["admission"].as_str().unwrap(),
        seeded["digest"].as_str().unwrap(),
    ]))
    .unwrap();
    let record = Brain::open(&brain).unwrap();
    let mut scope = record.read_scope(ReadClass::Foreground).unwrap();
    ConversationGoverns
        .read(
            scope.as_mut(),
            &ReadRequest {
                args: seeded["conversation"].as_str().unwrap().to_owned(),
                cursor: None,
                limit: None,
                deadline: Instant::now() + Duration::from_secs(60),
            },
        )
        .unwrap();
    let got = answered(
        "conversation-governs",
        &context(&brain),
        case["path"].as_str().unwrap(),
        "",
    );
    let Reply::Answer { status, body, .. } = got else {
        panic!("the erased Conversation read was not answered: {got:?}");
    };
    let body = String::from_utf8(body).unwrap();
    assert_eq!(status, case["status"].as_u64().unwrap() as u16);
    assert_eq!(body, case["body"].as_str().unwrap());
    assert!(!body.contains("ERASED-GOVERNS-SECRET"));

    let opened = Brain::open(&brain).unwrap();
    let mut scope = opened.read_scope(ReadClass::Foreground).unwrap();
    EntryDetail
        .read(
            scope.as_mut(),
            &ReadRequest {
                args: EntryArgs {
                    entry: seeded["instruction"].as_str().unwrap().to_owned(),
                },
                cursor: None,
                limit: None,
                deadline: Instant::now() + Duration::from_secs(60),
            },
        )
        .expect("native erased entry detail");
    for erased in case["erased"].as_array().unwrap() {
        let route = erased["route"].as_str().unwrap();
        let got = answered(
            route,
            &context(&brain),
            erased["path"].as_str().unwrap(),
            erased["query"].as_str().unwrap(),
        );
        let Reply::Answer { status, body, .. } = got else {
            panic!("the erased {route} read was not answered: {got:?}");
        };
        let body = String::from_utf8(body).unwrap();
        assert_eq!(status, erased["status"].as_u64().unwrap() as u16, "{route}");
        assert_eq!(body, erased["body"].as_str().unwrap(), "{route}");
        assert!(!body.contains("ERASED-GOVERNS-SECRET"), "{route}: {body}");
    }
}

fn compare(context: &Context, cases: &[Value], must_answer: &[(&str, &str)]) {

    let mut counts: BTreeMap<(String, String), Count> = BTreeMap::new();
    let mut failures: Vec<String> = Vec::new();
    let mut forwarded: Vec<String> = Vec::new();
    for case in cases {
        let sort = case["sort"].as_str().unwrap();
        let route = case["route"].as_str().unwrap();
        let query = case["query"].as_str().unwrap();
        let path = case["path"].as_str().unwrap();
        let shown = format!("{route} {path}?{query}");
        let count = counts
            .entry((route.to_owned(), sort.to_owned()))
            .or_default();
        // A case that names runtimes is a front holding MARS, which hands the handler its names.
        let replied = match case["runtimes"].as_array() {
            Some(names) => handlers::who_knowing(
                context,
                &asked(path, query),
                names.iter().map(|n| n.as_str().unwrap().to_owned()).collect(),
            ),
            None => answered(route, context, path, query),
        };
        match replied {
            Reply::Answer { status, body, .. } => {
                count.answered += 1;
                let body = String::from_utf8(body).expect("an answer is UTF-8");
                if route == "conversation-governs" {
                    assert!(
                        !body.contains("ERASED-GOVERNS-SECRET"),
                        "erased governing content re-materialised: {body}"
                    );
                }
                let want = case.get("body").and_then(Value::as_str);
                let want_status = case.get("status").and_then(Value::as_u64);
                if case.get("raises").is_some() {
                    failures.push(format!(
                        "{shown}: Python raised {}, this answered {status} {}",
                        case["raises"],
                        cut(&body)
                    ));
                } else if want_status != Some(u64::from(status)) || want != Some(body.as_str()) {
                    failures.push(format!(
                        "{shown}: python {want_status:?}, rust {status}\n  {}",
                        differ(want.unwrap_or("?"), &body)
                    ));
                }
            }
            Reply::NotOwned | Reply::Unavailable | Reply::Busy => {
                count.forwarded += 1;
                forwarded.push(shown);
            }
            Reply::Download { .. } => panic!("{shown}: a governance read returned a download"),
        }
    }

    println!("{} cases", cases.len());
    for ((name, sort), count) in &counts {
        println!(
            "{name:<30} {sort:<16} {:>5} answered {:>5} forwarded",
            count.answered, count.forwarded
        );
    }
    for shown in &forwarded {
        println!("forwarded: {shown}");
    }
    let shown = failures.len().min(8);
    assert!(
        failures.is_empty(),
        "{} differ, first {shown}:\n{}",
        failures.len(),
        failures[..shown].join("\n")
    );
    for (name, sort) in must_answer {
        let count = counts
            .get(&((*name).to_owned(), (*sort).to_owned()))
            .copied()
            .unwrap_or_default();
        assert!(count.answered > 0, "no {name} {sort} answered");
    }
}

/// Opt-in (`MENTIS_GOVERNANCE_BRAIN` names a large Brain, only read): what each list costs there,
/// the first time and again, and what it forwards.
#[test]
fn on_a_large_brain_each_list_answers_in_time() {
    let Some(root) = std::env::var_os("MENTIS_GOVERNANCE_BRAIN") else {
        return;
    };
    let context = context(Path::new(&root));
    let mut reads: Vec<(&str, String, &str)> = vec![
        ("ladder-browse", "/api/ladder/browse".into(), ""),
        (
            "ladder-browse",
            "/api/ladder/browse".into(),
            "view=needs-you&limit=1",
        ),
        ("ladder-browse", "/api/ladder/browse".into(), "limit=200&past=1&q=the"),
        ("ladder-items", "/api/ladder/items".into(), ""),
        ("ladder-items", "/api/ladder/items".into(), "limit=1000"),
        ("ladder-adopted", "/api/ladder/adopted".into(), ""),
        ("ladder-adopted", "/api/ladder/adopted".into(), "limit=1000"),
        ("ladder-adoption", "/api/ladder/adoption".into(), ""),
        ("governed", "/api/governed".into(), ""),
        ("governance-subjects", "/api/governance/subjects".into(), ""),
        ("governance-applies", "/api/governance/applies".into(), ""),
        ("governance-questions", "/api/governance/questions".into(), "question=used"),
        ("governance-questions", "/api/governance/questions".into(), "question=ended"),
        ("suitability", "/api/suitability".into(), ""),
    ];
    // The items the first browse page names: the details somebody opens.
    if let Reply::Answer { body, .. } = answered("ladder-browse", &context, "/api/ladder/browse", "")
    {
        let page: Value = serde_json::from_slice(&body).unwrap();
        for item in page["items"].as_array().into_iter().flatten().take(8) {
            let id = item["id"].as_str().unwrap();
            reads.push(("ladder-item", format!("/api/ladder/items/{id}"), ""));
            reads.push((
                "governance-history",
                "/api/governance/history".into(),
                Box::leak(format!("entry={id}").into_boxed_str()),
            ));
        }
    }
    for (name, path, query) in reads {
        let mut took = Vec::new();
        let mut said = String::new();
        for _ in 0..3 {
            let started = Instant::now();
            said = match answered(name, &context, &path, query) {
                Reply::Answer { status, body, .. } => format!("{status}, {} bytes", body.len()),
                other => format!("{other:?}"),
            };
            took.push(started.elapsed());
        }
        println!("{path}?{query}: {took:?} {said}");
        assert!(
            took[1..].iter().min().unwrap() < &Duration::from_secs(5),
            "{path}?{query} took {took:?}"
        );
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".lock") {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to.join(name));
        } else {
            std::fs::copy(entry.path(), to.join(name)).unwrap();
        }
    }
}

/// Opt-in (`MENTIS_GOVERNANCE_BRAIN`): the same byte comparison over a large Brain's own contents.
/// Neither side writes it.
#[test]
fn on_a_large_brain_every_read_is_python_s_bytes_or_forwarded() {
    let Some(root) = std::env::var_os("MENTIS_GOVERNANCE_BRAIN") else {
        return;
    };
    let root = PathBuf::from(root);
    let world: Value =
        serde_json::from_str(&side(&["real", root.to_str().unwrap()])).unwrap();
    compare(&context(&root), world["cases"].as_array().unwrap(), &[]);
}

/// The reads whose cost must not follow history that has nothing to do with them.
const UNRELATED: &[(&str, &str, &str)] = &[
    ("governed", "/api/governed", "limit=50"),
    ("governance-authoring", "/api/governance/authoring", ""),
    ("governance-subjects", "/api/governance/subjects", ""),
    ("ladder-browse", "/api/ladder/browse", "limit=50&past=1"),
    ("ladder-browse", "/api/ladder/browse", "view=needs-you"),
    ("ladder-items", "/api/ladder/items", "limit=50"),
    ("ladder-adopted", "/api/ladder/adopted", "limit=50"),
    ("ladder-adoption", "/api/ladder/adoption", ""),
    ("suitability", "/api/suitability", ""),
    (
        "governance-questions",
        "/api/governance/questions",
        "question=changed",
    ),
];

/// The answer without what counts the whole record: the register says how many entries each Kind it
/// doesn't walk holds, and unrelated Turns are entries.
fn steady(body: &[u8]) -> Value {
    let mut value: Value = serde_json::from_slice(body).unwrap();
    if let Some(kinds) = value.get_mut("kinds").and_then(Value::as_object_mut) {
        kinds.remove("standing_apt_unknown");
    }
    value
}

#[test]
fn unrelated_history_changes_neither_the_answer_nor_its_cost() {
    let (brain, world) = world();
    let small_root = brain.with_file_name("governance-small");
    let large_root = brain.with_file_name("governance-large");
    copy_dir(brain, &small_root);
    copy_dir(brain, &large_root);
    let grown: Value = serde_json::from_str(&side(&[
        "grow-unrelated",
        large_root.to_str().unwrap(),
        "2000",
    ]))
    .unwrap();
    assert_eq!(grown["turns"], 2000);

    let run = |context: &Context, name: &str, path: &str, query: &str| {
        let mut best = Duration::MAX;
        let mut answer = None;
        for _ in 0..5 {
            let started = Instant::now();
            let got = answered(name, context, path, query);
            best = best.min(started.elapsed());
            answer = Some(match got {
                Reply::Answer {
                    status: 200, body, ..
                } => body,
                other => panic!("{name} not answered: {other:?}"),
            });
        }
        (answer.unwrap(), best)
    };
    let small = context(&small_root);
    let large = context(&large_root);
    let mut reads = UNRELATED.to_vec();
    for name in ["record-entry", "record-entry-activities"] {
        let case = world["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["route"] == name && case["sort"] != "missing")
            .unwrap();
        reads.push((
            name,
            case["path"].as_str().unwrap(),
            case["query"].as_str().unwrap(),
        ));
    }
    for (name, path, query) in reads {
        let (before, quick) = run(&small, name, path, query);
        let (after, slow) = run(&large, name, path, query);
        assert_eq!(
            steady(&after),
            steady(&before),
            "unrelated history cannot change {name}"
        );
        eprintln!("{name} over +2000 unrelated Turns: {quick:?} -> {slow:?}");
        assert!(
            slow <= quick.saturating_mul(10).max(Duration::from_millis(50)),
            "tenfold unrelated-history guard for {name}: {quick:?} -> {slow:?}"
        );
    }
    let governs_path = world["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| {
            case["route"] == "conversation-governs"
                && case["path"] != "/api/conversations/ent-000000000000/governs"
        })
        .unwrap()["path"]
        .as_str()
        .unwrap();
    let (before, quick) = run(&small, "conversation-governs", governs_path, "");
    let (after, slow) = run(&large, "conversation-governs", governs_path, "");
    assert_eq!(after, before, "unrelated history cannot change conversation-governs");
    eprintln!("conversation-governs over +2000 unrelated Turns: {quick:?} -> {slow:?}");
    assert!(
        slow <= quick.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard for conversation-governs: {quick:?} -> {slow:?}"
    );
}
