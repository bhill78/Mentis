//! **Byte equality against Python, or forwarded.** R5.1's routes through their handlers and its two
//! agent reads through the door's read, on one changed BRAIN-SEED holding edited and deleted posts,
//! attachments, damaged files and object references. `support/object_reads_side.py` says what Python
//! says, and the real bundle reads the same dist on both sides.
//!
//! A read that always forwarded would pass, so each is counted by what it is, the counts are printed
//! (`-- --nocapture`), and what must be answered is asserted to have been. So is what must forward.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use mentis_ops::current_work::CurrentWork;
use mentis_ops::post_search::{self, SearchAsk};
use mentis_ops::pyjson::Py;
use mentis_ops::window::Window;
use mentis_ops::{OpError, ReadClass};
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_server::brief_op;
use mentis_server::front::snapshot::Snapshots;
use mentis_server::handlers::{self, Ask, Context, Reply};
use mentis_server::mars::runs::Runs;
use mentis_server::object_worker_reads;
use mentis_server::work_items::{KeptItems, Observed};
use mentis_server::worker_reads::Read;
use serde_json::{Map, Value, json};

const NO_IDENTITY: object_worker_reads::ReadIdentity =
    object_worker_reads::ReadIdentity { execution: None };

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
        .join("object_reads_side.py");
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

fn on_brain(arg: &str, brain: &Path) -> String {
    side(&[arg, brain.to_str().unwrap()])
}

fn world() -> &'static (PathBuf, Value) {
    static WORLD: OnceLock<(PathBuf, Value)> = OnceLock::new();
    WORLD.get_or_init(|| {
        let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "object-reads");
        on_brain("change", &brain);
        let answers = on_brain("wire", &brain);
        (brain, serde_json::from_str(&answers).unwrap())
    })
}

fn context(brain: &Path) -> Context {
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(brain).unwrap());
    Context {
        dist: dist(),
        brain: brain.to_path_buf(),
        record,
        brain_key: Ok(None),
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(Arc::new(
            Runs::new(),
        ))),
        window: Arc::new(Window::new(brain, &dist())),
        runs: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
    current_work: mentis_ops::current_work::CurrentWork::new(),
    }
}

fn ask(path: &str, query: &str) -> Ask {
    Ask {
        gone: Arc::new(AtomicBool::new(false)),
        method: "GET".to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers: Vec::new(),
    }
}

/// `query` as a head holds it: anything past printable ASCII as Latin-1 text.
fn answered(name: &str, context: &Context, path: &str, query: &str) -> Reply {
    let route = handlers::find(name).expect("this build has the route");
    (route.answer)(context, &ask(path, query))
}

#[derive(Default, Clone, Copy)]
struct Count {
    answered: u32,
    forwarded: u32,
}

#[test]
fn every_read_is_python_s_bytes_or_forwarded() {
    let (brain, world) = world();
    let context = context(brain);
    let cases = world["cases"].as_array().unwrap();

    let mut counts: BTreeMap<(String, String), Count> = BTreeMap::new();
    let mut failures: Vec<String> = Vec::new();
    let mut compared: Vec<(String, String)> = Vec::new();
    let mut forwarded: Vec<String> = Vec::new();
    for case in cases {
        let sort = case["sort"].as_str().unwrap();
        let (name, shown, got) = if let Some(route) = case.get("route").and_then(Value::as_str) {
            let query = case["query"].as_str().unwrap();
            let path = case["path"].as_str().unwrap();
            let shown = format!("{route}?{query}");
            let got = match answered(route, &context, path, query) {
                Reply::Answer { status, body, .. } => {
                    Some((status, String::from_utf8(body).expect("an answer is UTF-8")))
                }
                Reply::NotOwned | Reply::Unavailable | Reply::Busy => None,
                Reply::Download { .. } => panic!("{shown}: an object read returned a download"),
            };
            (route.to_owned(), shown, got)
        } else {
            let op = case["op"].as_str().unwrap();
            let args: Map<String, Value> = case["args"].as_object().unwrap().clone();
            // A case's run, where it names one: Python's `with_choices` is told the same.
            let identity = object_worker_reads::ReadIdentity {
                execution: case
                    .get("execution")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            };
            // `brief` is composed for the grant's Participant; these grants name none.
            let got = if brief_op::MOVED.contains(&op) {
                brief_read(brain, &args, None)
            } else {
                object_worker_reads::read(op, &args, &*context.record, &context.window, &identity)
            };
            let got = match got {
                Read::Body(body) => {
                    Some((200, String::from_utf8(body).expect("an answer is UTF-8")))
                }
                Read::NotOwned | Read::Unavailable | Read::Busy => None,
            };
            (
                op.to_owned(),
                format!("{op} {}", cut(&case["args"].to_string())),
                got,
            )
        };
        let count = counts.entry((name.clone(), sort.to_owned())).or_default();
        match got {
            None => {
                count.forwarded += 1;
                forwarded.push(shown);
            }
            Some((status, body)) => {
                count.answered += 1;
                let want = case.get("body").and_then(Value::as_str);
                let want_status = case.get("status").and_then(Value::as_u64);
                if case.get("raises").is_some() {
                    failures.push(format!(
                        "{shown}: Python raised {}, this answered {status} {}",
                        case["raises"],
                        cut(&body)
                    ));
                } else if want != Some(body.as_str()) || want_status != Some(u64::from(status)) {
                    failures.push(format!(
                        "{shown}:\n  python {want_status:?} {}\n  rust   {status} {}",
                        cut(want.unwrap_or("?")),
                        cut(&body)
                    ));
                } else {
                    compared.push((sort.to_owned(), body));
                }
            }
        }
    }

    println!("{} cases", cases.len());
    println!(
        "{:<18} {:<20} {:>8} {:>9}",
        "read", "sort", "answered", "forwarded"
    );
    for ((name, sort), count) in &counts {
        println!(
            "{name:<18} {sort:<20} {:>8} {:>9}",
            count.answered, count.forwarded
        );
    }
    let shown = failures.len().min(12);
    assert!(
        failures.is_empty(),
        "{} differ, first {shown}:\n{}",
        failures.len(),
        failures[..shown].join("\n")
    );

    let answered = |name: &str, sort: &str| {
        counts
            .get(&(name.to_owned(), sort.to_owned()))
            .map_or(0, |count| count.answered)
    };
    let forwards = |name: &str, sort: &str| {
        counts
            .get(&(name.to_owned(), sort.to_owned()))
            .map_or(0, |count| count.forwarded)
    };
    // A read that always forwards doesn't pass here.
    for (name, sort) in [
        ("conversation-fields", "instructions"),
        ("conversation-fields", "linked"),
        ("conversation-fields", "owed"),
        ("turns", "fields"),
        ("document", "held"),
        ("document", "no bytes"),
        ("document", "refused"),
        ("object-refs", "post"),
        ("object-refs", "not a post"),
        ("object-refs", "one part"),
        ("object-refs", "refused"),
        ("post-search", "needle"),
        ("post-search", "paged"),
        ("post-search", "refused"),
        ("references", "resolve"),
        ("references", "find"),
        ("find", "find"),
        ("recall", "refused before composition"),
        ("recall", "empty composition"),
        ("recall", "whole brain"),
        ("brief", "refused before composition"),
        ("check_rendering", "checked"),
        ("check_rendering", "too long"),
        ("check_rendering", "nothing given"),
        ("check_rendering", "a list that asks nothing"),
        ("check_rendering", "a list that asks"),
        ("check_rendering", "a run that asked"),
        ("check_rendering", "syntax"),
    ] {
        assert!(answered(name, sort) > 0, "no {name} {sort} answered");
    }
    // What this package has said it forwards, shown to, and never answered.
    for (name, sort) in [
        ("post-search", "other letters"),
        ("post-search", "garbled"),
        ("references", "odd limit"),
        ("find", "odd arguments"),
        ("recall", "composition forwarded"),
        ("check_rendering", "forward: odd"),
        ("check_rendering", "forward: a NUL"),
    ] {
        assert!(forwards(name, sort) > 0, "no {name} {sort} forwarded");
        assert_eq!(answered(name, sort), 0, "{name} {sort} answered");
    }

    // What is hardest to get right, shown to have been among what compared equal.
    for needle in [
        "\"cut\": true",
        "\"cut\": false",
        "\\ufffd",
        "no bytes to read: the artifact is held-but-missing",
        "no bytes to read: the artifact is held-but-corrupt",
        "no bytes to read: the artifact is purged",
        "no bytes to read: the artifact is unknown",
        "no bytes to read: the artifact is not-an-artifact",
        "\"resolves\": true",
        "\"resolves\": false",
        "\"exact_resolves\": true",
        "\"exact_resolves\": false",
        "\"exact_why\": ",
        "no longer resolves: the current version",
        "the post was deleted; its objects are not served",
        "the reference names no post and key",
        "not an object address",
        "\"snippet\": \"...",
        "...\", \"at\": ",
        "\"more\": true",
        "\"exact\": \"identity\"",
        "\"exact\": \"coordinate\"",
        "\"ambiguous\": true",
        "\"what\": \"participant\"",
        "\"what\": \"conversation\"",
        "\"what\": \"topic\"",
        "\"what\": \"link\"",
        "\"what\": \"turn\"",
        "\"not_searched\": null",
        "\"not_searched\": {\"non_text\": 0",
        "nothing to search for",
        "a dry run: nothing was written. No problems",
        "error(s) and",
        "\"built_from\": ",
        "shown as unresolved",
        "it is a ",
        "Mentis holds no entry with that id",
        "Its Markdown was NOT checked for rendering",
        "give `text` to check",
    ] {
        assert!(
            compared.iter().any(|(_, body)| body.contains(needle)),
            "no answer compared held {needle}"
        );
    }
    // A long list of forwards is a report's number. Printed so it is looked at.
    println!("forwarded: {}", forwarded.len());
}

#[test]
fn find_cost_is_independent_of_tenfold_unrelated_history() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "find-tenfold");
    on_brain("change", &brain);
    // `qz` is two characters: asked of migration 0008's gram index, not the trigram index.
    let asks: Vec<mentis_ops::find::FindAsk> = ["needle", "qz"]
        .into_iter()
        .map(|q| mentis_ops::find::FindAsk {
            q: q.to_owned(),
            limit: 40,
            here: None,
        })
        .collect();

    let run = |brain: &Path| {
        let record = Brain::open(brain).unwrap();
        let mut best = vec![Duration::MAX; asks.len()];
        let mut answers = vec![String::new(); asks.len()];
        for (at, ask) in asks.iter().enumerate() {
            for _ in 0..5 {
                let started = Instant::now();
                let got = mentis_ops::find::record_hits(&record, ReadClass::Agent, ask)
                    .unwrap()
                    .dumps();
                best[at] = best[at].min(started.elapsed());
                answers[at] = got;
            }
        }
        (answers, best)
    };

    let (before, small) = run(&brain);
    let grown: Value =
        serde_json::from_str(&side(&["grow-unrelated", brain.to_str().unwrap(), "2000"])).unwrap();
    assert_eq!(grown["turns"], 2000);
    let (after, large) = run(&brain);
    assert_eq!(
        after, before,
        "unrelated history cannot change find's answer"
    );
    eprintln!(
        "find over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    for at in 0..asks.len() {
        assert!(
            large[at] <= small[at].saturating_mul(10).max(Duration::from_millis(50)),
            "tenfold unrelated-history guard for {:?}: {:?} -> {:?}",
            asks[at].q,
            small[at],
            large[at]
        );
    }
}

#[test]
fn recall_cost_is_independent_of_tenfold_unrelated_history() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "recall-tenfold");
    on_brain("change", &brain);
    let world: Value =
        serde_json::from_slice(&std::fs::read(brain.join("r5-1-world.json")).unwrap()).unwrap();
    let conversation = world["owed_home"].as_str().unwrap();
    let asks = [
        "quasarnomatchtoken",
        "quasarcluster",
        "quasarexperience",
        "quasarprovenance",
        "quasarneighbour",
        "quasarrequested",
        "quasardeclined",
    ]
    .map(|work| {
        Map::from_iter([
            ("work".to_owned(), json!(work)),
            ("conversation".to_owned(), json!(conversation)),
        ])
    });
    let small_root = brain.with_file_name("recall-small");
    let large_root = brain.with_file_name("recall-large");
    copy_dir(&brain, &small_root);
    copy_dir(&brain, &large_root);

    let run = |root: &Path, args: &Map<String, Value>| {
        let context = context(root);
        let mut best = Duration::MAX;
        let mut answer = None;
        for _ in 0..5 {
            let started = Instant::now();
            let got = object_worker_reads::read(
                "recall",
                args,
                &*context.record,
                &context.window,
                &NO_IDENTITY,
            );
            best = best.min(started.elapsed());
            answer = Some(match got {
                Read::Body(body) => body,
                other => panic!("recall not answered: {other:?}"),
            });
        }
        (answer.unwrap(), best)
    };
    let before: Vec<_> = asks.iter().map(|args| run(&small_root, args)).collect();
    let grown: Value = serde_json::from_str(&side(&[
        "grow-unrelated",
        large_root.to_str().unwrap(),
        "2000",
    ]))
    .unwrap();
    assert_eq!(grown["turns"], 2000);
    let after: Vec<_> = asks.iter().map(|args| run(&large_root, args)).collect();
    for ((work, (before, small)), (after, large)) in [
        "no match",
        "equivalent adopted ranking",
        "equivalent experience ranking",
        "recording provenance",
        "derived neighbourhood",
        "adoption requested",
        "adoption declined",
    ]
    .into_iter()
    .zip(before)
    .zip(after)
    {
        assert_eq!(after, before, "unrelated history cannot change recall");
        eprintln!(
            "recall ({work}) over +{} unrelated Turns: {:?} -> {:?}",
            grown["turns"], small, large
        );
        assert!(
            large <= small.saturating_mul(10).max(Duration::from_millis(50)),
            "tenfold unrelated-history guard ({work}): {small:?} -> {large:?}"
        );
    }
}

/// `brief` as the door asks it, for `participant` and no request, over the kept current work of
/// a server whose MARS holds nothing.
fn brief_read(root: &Path, args: &Map<String, Value>, participant: Option<&str>) -> Read {
    let record = Brain::open(root).unwrap();
    let kept = CurrentWork::new();
    kept.set_projector(KeptItems::observing(
        root.to_path_buf(),
        Arc::new(Observed::none),
    ));
    kept.refresh(&record).unwrap();
    brief_op::read_brief(
        args,
        &record,
        &kept,
        root,
        &brief_op::Asker {
            participant: participant.map(str::to_owned),
            ..Default::default()
        },
    )
}

/// The compact brief of `conversation` for `participant`, equal to Python's.
fn compact_brief_is_pythons(root: &Path, conversation: &str, participant: &str) {
    let expected = side(&[
        "compact-brief",
        root.to_str().unwrap(),
        conversation,
        participant,
    ]);
    let args = Map::from_iter([("conversation".to_owned(), json!(conversation))]);
    let got = brief_read(root, &args, Some(participant));
    let Read::Body(got) = got else {
        panic!("{got:?}: Python says {expected}")
    };
    assert_eq!(String::from_utf8(got).unwrap(), expected.trim());
}

/// A compact brief's cost on a copy of `root` grown by unrelated history: the same answer, in no
/// more than ten times the time.
fn brief_cost_holds(
    root: &Path,
    name: &str,
    args: &Map<String, Value>,
    participant: Option<&str>,
) {
    let small_root = root.with_file_name(format!("{name}-small"));
    let large_root = root.with_file_name(format!("{name}-large"));
    copy_dir(root, &small_root);
    copy_dir(root, &large_root);
    let grown: Value = serde_json::from_str(&side(&[
        "grow-unrelated",
        large_root.to_str().unwrap(),
        "2000",
    ]))
    .unwrap();
    assert_eq!(grown["turns"], 2000);
    let run = |root: &Path| {
        let record = Brain::open(root).unwrap();
        let kept = CurrentWork::new();
        kept.set_projector(KeptItems::observing(
            root.to_path_buf(),
            Arc::new(Observed::none),
        ));
        // The keeper's build, which no request waits for.
        kept.refresh(&record).unwrap();
        let asker = brief_op::Asker {
            participant: participant.map(str::to_owned),
            ..Default::default()
        };
        let mut best = Duration::MAX;
        let mut answer = None;
        for _ in 0..5 {
            let started = Instant::now();
            let got = brief_op::read_brief(args, &record, &kept, root, &asker);
            best = best.min(started.elapsed());
            answer = Some(match got {
                Read::Body(body) => body,
                other => panic!("{name} forwarded: {other:?}"),
            });
        }
        (answer.unwrap(), best)
    };
    let (before, small) = run(&small_root);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change the brief");
    eprintln!(
        "{name} over +{} unrelated Turns: {small:?} -> {large:?}",
        grown["turns"]
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard ({name}): {small:?} -> {large:?}"
    );
}

#[test]
fn brief_uses_only_the_checked_grant_identity() {
    let (brain, world) = world();
    let conversation = world["world"]["owed_home"].as_str().unwrap();
    let owner = world["world"]["owner"].as_str().unwrap();
    let args = Map::from_iter([
        ("conversation".to_owned(), json!(conversation)),
        // A caller-supplied Participant is never identity.
        ("participant".to_owned(), json!(owner)),
    ]);
    let Read::Body(missing) = brief_read(brain, &args, None) else {
        panic!("a missing identity is refused in Rust")
    };
    assert!(
        String::from_utf8(missing)
            .unwrap()
            .contains("grant names no Participant")
    );
    compact_brief_is_pythons(brain, conversation, owner);
}

#[test]
fn brief_durable_foundation_matches_python() {
    let (brain, world) = world();
    let conversation = world["world"]["owed_home"].as_str().unwrap();
    let expected = side(&["foundation", brain.to_str().unwrap(), conversation]);
    let record = Brain::open(brain).unwrap();
    let got = mentis_ops::brief::durable_foundation(
        &record,
        ReadClass::Agent,
        conversation,
        "brain",
    )
    .unwrap()
    .dumps();
    assert_eq!(got, expected.trim(), "the shared record-only brief foundation");
}

#[test]
fn brief_prepared_blocks_match_python() {
    let (brain, world) = world();
    let conversation = world["world"]["owed_home"].as_str().unwrap();
    let participant = world["world"]["owner"].as_str().unwrap();
    let expected: Value = serde_json::from_str(&side(&[
        "prepared",
        brain.to_str().unwrap(),
        conversation,
        participant,
    ]))
    .unwrap();
    let shared = mentis_ops::pyjson::loads(&expected["shared"].to_string()).unwrap();
    let mine = mentis_ops::pyjson::loads(&expected["mine"].to_string()).unwrap();
    let got = mentis_ops::brief::blocks(&shared, &mine).unwrap();
    let got: Value = serde_json::from_str(&mentis_ops::pyjson::Py::List(got).dumps()).unwrap();
    assert_eq!(got, expected["blocks"], "prepared prefix blocks");
    let ids: Value = serde_json::from_str(
        &mentis_ops::brief::identifiers(&shared, &mine)
            .unwrap()
            .dumps(),
    )
    .unwrap();
    assert_eq!(ids, expected["ids"], "prepared block references");
}

#[test]
fn brief_durable_agent_matches_python() {
    let (brain, world) = world();
    let participant = world["world"]["owner"].as_str().unwrap();
    // `known` holds ordinary placed governance; `owed_home` the richer evidence trailer too.
    for name in ["known", "owed_home"] {
        let conversation = world["world"][name].as_str().unwrap();
        let expected: Value = serde_json::from_str(&side(&[
            "prepared",
            brain.to_str().unwrap(),
            conversation,
            participant,
        ]))
        .unwrap();
        let record = Brain::open(brain).unwrap();
        let mut scope = record.read_scope(ReadClass::Agent).unwrap();
        let composition = mentis_ops::brief::composed(
            scope.as_mut(),
            brain,
            &mentis_ops::compose::Args {
                conversation,
                participant,
                ..Default::default()
            },
        )
        .unwrap();
        let got = mentis_ops::brief::delivered(
            scope.as_mut(),
            &composition,
            None,
            mentis_ops::compose::Repository::Unstated,
        )
        .unwrap();
        let said = |value: Py| -> Value { serde_json::from_str(&value.dumps()).unwrap() };
        assert_eq!(json!(got.delivered), expected["mine"]["delivered"], "{name}");
        assert_eq!(said(Py::List(got.levels)), expected["mine"]["levels"], "{name}");
        assert_eq!(
            said(Py::List(got.withheld)),
            expected["mine"]["withheld"],
            "{name}"
        );
    }
}

#[test]
fn orient_of_a_conversation_is_python_s_answer() {
    let (brain, world) = world();
    let record = Brain::open(brain).unwrap();
    let ask = |conversation: Value, grant: Option<&str>| {
        let args = Map::from_iter([("conversation".to_owned(), conversation)]);
        mentis_server::orient::read(&args, &record, grant)
    };
    let id = |key: &str| world["world"][key].as_str().unwrap().to_owned();
    let mut equal = 0;
    for (named, grant) in [
        (id("owed_home"), None),
        (id("owed_home"), Some(id("owed_home"))),
        (id("known"), Some(id("second"))),
        (format!("  {}
", id("second")), None),
        (id("owner"), None),
        ("ent-ffffffffffff".to_owned(), Some(id("known"))),
        (" ent-ffffffffffff ".to_owned(), None),
        ("   ".to_owned(), None),
    ] {
        let expected = side(&[
            "orient",
            brain.to_str().unwrap(),
            &named,
            grant.as_deref().unwrap_or(""),
        ]);
        let Read::Body(got) = ask(json!(named), grant.as_deref()) else {
            panic!("orient({named:?}) is native: Python says {expected}")
        };
        assert_eq!(String::from_utf8(got).unwrap(), expected.trim(), "{named:?} {grant:?}");
        equal += 1;
    }
    assert_eq!(equal, 8);
    // The whole-Brain orientation, and an argument only Python's truth decides, forward.
    for forwarded in [Value::Null, json!(""), json!(false), json!(7), json!([])] {
        assert_eq!(ask(forwarded.clone(), None), Read::NotOwned, "{forwarded}");
    }
    assert_eq!(
        mentis_server::orient::read(&Map::new(), &record, None),
        Read::NotOwned
    );
}

#[test]
fn recent_context_reads_edited_and_deleted_turns_as_python_does() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "brief-recent");
    let made: Value =
        serde_json::from_str(&side(&["brief-recent", brain.to_str().unwrap()])).unwrap();
    let conversation = made["conversation"].as_str().unwrap();
    let record = Brain::open(&brain).unwrap();
    let args = Map::from_iter([("conversation".to_owned(), json!(conversation))]);
    let Read::Body(got) = mentis_server::orient::read(&args, &record, None) else {
        panic!("orient of edited and deleted recent Turns is native")
    };
    let expected = side(&["orient", brain.to_str().unwrap(), conversation, ""]);
    assert_eq!(String::from_utf8(got).unwrap(), expected.trim());
    let got: Value = serde_json::from_str(expected.trim()).unwrap();
    let said = got.to_string();
    for now in ["the second wording of the edited post", "an untouched post"] {
        assert!(said.contains(now), "{said}");
    }
    for gone in ["first wording", "words that were deleted"] {
        assert!(!said.contains(gone), "{said}");
    }
}

#[test]
fn compact_brief_heads_work_as_python_does() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "brief-titles");
    on_brain("change", &brain);
    let made: Value =
        serde_json::from_str(&side(&["brief-titles", brain.to_str().unwrap()])).unwrap();
    compact_brief_is_pythons(
        &brain,
        made["conversation"].as_str().unwrap(),
        made["owner"].as_str().unwrap(),
    );
}

#[test]
fn compact_brief_without_recorded_work_matches_python() {
    let (brain, world) = world();
    // `second` has posts and participants but has never recorded an expectation.
    compact_brief_is_pythons(
        brain,
        world["world"]["second"].as_str().unwrap(),
        world["world"]["owner"].as_str().unwrap(),
    );
}

#[test]
fn compact_brief_projects_ordinary_pending_and_met_work() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "brief-work");
    on_brain("change", &brain);
    let made: Value =
        serde_json::from_str(&side(&["brief-work", brain.to_str().unwrap()])).unwrap();
    compact_brief_is_pythons(
        &brain,
        made["conversation"].as_str().unwrap(),
        made["owner"].as_str().unwrap(),
    );
}

#[test]
fn compact_brief_with_a_durable_open_run_matches_python() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "brief-open-run");
    on_brain("change", &brain);
    let made: Value =
        serde_json::from_str(&side(&["brief-open-run", brain.to_str().unwrap()])).unwrap();
    compact_brief_is_pythons(
        &brain,
        made["conversation"].as_str().unwrap(),
        made["owner"].as_str().unwrap(),
    );
}

#[test]
fn compact_brief_ordinary_work_is_independent_of_tenfold_unrelated_history() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "brief-work-cost");
    on_brain("change", &brain);
    let made: Value = serde_json::from_str(&side(&["brief-work", brain.to_str().unwrap()])).unwrap();
    let args = Map::from_iter([("conversation".to_owned(), made["conversation"].clone())]);
    brief_cost_holds(&brain, "brief-work", &args, made["owner"].as_str());
}

#[test]
fn compact_brief_empty_work_is_independent_of_tenfold_unrelated_history() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "brief-empty-work");
    on_brain("change", &brain);
    let world: Value =
        serde_json::from_slice(&std::fs::read(brain.join("r5-1-world.json")).unwrap()).unwrap();
    let args = Map::from_iter([("conversation".to_owned(), world["second"].clone())]);
    brief_cost_holds(&brain, "brief-empty-work", &args, world["owner"].as_str());
}

#[test]
fn brief_durable_agent_is_independent_of_tenfold_unrelated_history() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "brief-agent");
    on_brain("change", &brain);
    let world: Value =
        serde_json::from_slice(&std::fs::read(brain.join("r5-1-world.json")).unwrap()).unwrap();
    // The caller's composition alone: `known` holds a request with no Turn, whose state is the
    // shared projection's to word, so its whole brief is not what this measures.
    let conversation = world["known"].as_str().unwrap();
    let participant = world["owner"].as_str().unwrap();
    let small_root = brain.with_file_name("brief-agent-small");
    let large_root = brain.with_file_name("brief-agent-large");
    copy_dir(&brain, &small_root);
    copy_dir(&brain, &large_root);
    let grown: Value = serde_json::from_str(&side(&[
        "grow-unrelated",
        large_root.to_str().unwrap(),
        "2000",
    ]))
    .unwrap();
    assert_eq!(grown["turns"], 2000);
    let run = |root: &Path| {
        let record = Brain::open(root).unwrap();
        let mut best = Duration::MAX;
        let mut answer = None;
        for _ in 0..5 {
            let started = Instant::now();
            let mut scope = record.read_scope(ReadClass::Agent).unwrap();
            let composition = mentis_ops::brief::composed(
                scope.as_mut(),
                root,
                &mentis_ops::compose::Args {
                    conversation,
                    participant,
                    question: Some("the release notes"),
                    ..Default::default()
                },
            )
            .unwrap();
            let got = mentis_ops::brief::delivered(
                scope.as_mut(),
                &composition,
                Some("the release notes"),
                mentis_ops::compose::Repository::Unstated,
            )
            .unwrap();
            best = best.min(started.elapsed());
            answer = Some(got);
        }
        (answer.unwrap(), best)
    };
    let (before, small) = run(&small_root);
    let (after, large) = run(&large_root);
    assert_eq!(
        after, before,
        "unrelated history cannot change the caller-specific brief"
    );
    eprintln!(
        "brief caller composition over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn brief_durable_foundation_is_independent_of_tenfold_unrelated_history() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "brief-foundation");
    on_brain("change", &brain);
    let world: Value =
        serde_json::from_slice(&std::fs::read(brain.join("r5-1-world.json")).unwrap()).unwrap();
    let conversation = world["owed_home"].as_str().unwrap();
    let small_root = brain.with_file_name("brief-foundation-small");
    let large_root = brain.with_file_name("brief-foundation-large");
    copy_dir(&brain, &small_root);
    copy_dir(&brain, &large_root);

    let run = |root: &Path| {
        let record = Brain::open(root).unwrap();
        let mut best = Duration::MAX;
        let mut answer = None;
        for _ in 0..5 {
            let started = Instant::now();
            let got = mentis_ops::brief::durable_foundation(
                &record,
                ReadClass::Agent,
                conversation,
                "brain",
            )
            .unwrap()
            .dumps();
            best = best.min(started.elapsed());
            answer = Some(got);
        }
        (answer.unwrap(), best)
    };
    let (before, small) = run(&small_root);
    let grown: Value = serde_json::from_str(&side(&[
        "grow-unrelated",
        large_root.to_str().unwrap(),
        "2000",
    ]))
    .unwrap();
    assert_eq!(grown["turns"], 2000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change the foundation");
    eprintln!(
        "brief foundation over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn brief_refusal_cost_is_independent_of_tenfold_unrelated_history() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "brief-tenfold");
    on_brain("change", &brain);
    let world: Value =
        serde_json::from_slice(&std::fs::read(brain.join("r5-1-world.json")).unwrap()).unwrap();
    let args = Map::from_iter([("conversation".to_owned(), world["owed_home"].clone())]);
    brief_cost_holds(&brain, "brief-refusal", &args, None);
}

#[test]
fn turn_fields_cost_is_independent_of_unrelated_history() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "turn-fields-tenfold");
    on_brain("change", &brain);
    let world: Value =
        serde_json::from_slice(&std::fs::read(brain.join("r5-1-world.json")).unwrap()).unwrap();
    let turn = world["plain_post"].as_str().unwrap();
    let query = format!("ids={turn}&fields=returned_with,addressees,expectations");
    let small_root = brain.with_file_name("turn-fields-small");
    let large_root = brain.with_file_name("turn-fields-large");
    copy_dir(&brain, &small_root);
    copy_dir(&brain, &large_root);

    let run = |root: &Path| {
        let context = context(root);
        let mut best = Duration::MAX;
        let mut answer = None;
        for _ in 0..5 {
            let started = Instant::now();
            let got = answered("turns", &context, "/api/turns", &query);
            best = best.min(started.elapsed());
            answer = Some(match got {
                Reply::Answer {
                    status: 200, body, ..
                } => body,
                other => panic!("turn fields not answered: {other:?}"),
            });
        }
        (answer.unwrap(), best)
    };
    let (before, small) = run(&small_root);
    let grown: Value = serde_json::from_str(&side(&[
        "grow-unrelated",
        large_root.to_str().unwrap(),
        "2000",
    ]))
    .unwrap();
    assert_eq!(grown["turns"], 2000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change Turn fields");
    eprintln!(
        "Turn fields over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn model_evidence_cost_is_independent_of_unrelated_history() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "evidence-tenfold");
    on_brain("change", &brain);
    let world: Value =
        serde_json::from_slice(&std::fs::read(brain.join("r5-1-world.json")).unwrap()).unwrap();
    let exp = world["evidence_exp"].as_str().unwrap();
    let query = format!("expectation={exp}");
    let small_root = brain.with_file_name("evidence-small");
    let large_root = brain.with_file_name("evidence-large");
    copy_dir(&brain, &small_root);
    copy_dir(&brain, &large_root);

    let run = |root: &Path| {
        let context = context(root);
        let mut best = Duration::MAX;
        let mut answer = None;
        for _ in 0..5 {
            let started = Instant::now();
            let got = answered("model-evidence", &context, "/api/evidence/models", &query);
            best = best.min(started.elapsed());
            answer = Some(match got {
                Reply::Answer {
                    status: 200, body, ..
                } => body,
                other => panic!("model-evidence not answered: {other:?}"),
            });
        }
        (answer.unwrap(), best)
    };
    let (before, small) = run(&small_root);
    let grown: Value = serde_json::from_str(&side(&[
        "grow-unrelated",
        large_root.to_str().unwrap(),
        "2000",
    ]))
    .unwrap();
    assert_eq!(grown["turns"], 2000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change model evidence");
    eprintln!(
        "model evidence over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

fn cut(text: &str) -> String {
    let most = std::env::var("MENTIS_SHOW_CHARS").ok().and_then(|v| v.parse().ok()).unwrap_or(600);
    let mut out: String = text.chars().take(most).collect();
    if out.len() < text.len() {
        out.push_str("...");
    }
    out
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else if entry.file_name() != ".mentis.lock" {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Once a Source is declared, both `/api/references` and the agent door's `find` add acquired
/// material after the record's hits; their answers are Python's bytes.
#[test]
fn a_brain_with_a_source_declared_answers_references_with_python_s_bytes() {
    let (brain, world) = world();
    let copy = brain.parent().unwrap().join("declared");
    let _ = std::fs::remove_dir_all(&copy);
    copy_dir(brain, &copy);
    on_brain("declare", &copy);
    let said: Value = serde_json::from_str(&on_brain("declared-references", &copy)).unwrap();
    let context = self::context(&copy);
    let undeclared = self::context(brain);
    let known = world["world"]["known"].as_str().unwrap();
    let mut answered_here = 0;
    for q in ["needle", "1", "ent-000000000000", "r1", "zzz-no-such", "%20", "budget"] {
        let python = &said[q];
        let query = format!("q={q}");
        // What `find`'s record side forwards without a Source it forwards with one.
        if answered("references", &undeclared, "/api/references", &query) == Reply::NotOwned {
            assert_eq!(answered("references", &context, "/api/references", &query), Reply::NotOwned);
            continue;
        }
        answered_here += 1;
        match answered("references", &context, "/api/references", &query) {
            Reply::Answer { status: 200, body, .. } => assert_eq!(
                Some(String::from_utf8(body).unwrap().as_str()),
                python["http"]["body"].as_str(),
                "{q}"
            ),
            other => panic!("{q}: {other:?}, Python said {}", python["http"]),
        }
        let mut args = Map::new();
        // The HTTP oracle percent-decodes `%20`; give the agent door the same question.
        args.insert("q".to_owned(), json!(if q == "%20" { " " } else { q }));
        let Read::Body(got) = object_worker_reads::read(
            "find",
            &args,
            &*context.record,
            &context.window,
            &NO_IDENTITY,
        ) else {
            panic!("{q}: agent find must be native once the source content path is covered")
        };
        assert_eq!(
            Some(String::from_utf8(got).unwrap().as_str()),
            python["agent"]["body"].as_str(),
            "agent find {q}"
        );
    }
    assert!(answered_here >= 5, "too few answered: {answered_here}");
    assert!(matches!(
        answered(
            "references",
            &context,
            "/api/references",
            &format!("ref={known}")
        ),
        Reply::Answer { status: 200, .. }
    ));
}

/// A matching Turn with a fillable block is answered with its `block` hits, which the render engine
/// reads (`_fill_blocks`); they are Python's bytes in `every_read_is_python_s_bytes_or_forwarded`.
/// Without a Window there is no engine, and the same question is Python's.
#[test]
fn a_matching_turn_with_a_fillable_block_is_answered_with_its_block_hits() {
    let (brain, _) = world();
    let context = self::context(brain);
    for q in ["fencedword", "budget", "kelvin"] {
        assert!(
            matches!(
                answered("references", &context, "/api/references", &format!("q={q}")),
                Reply::Answer { status: 200, .. }
            ),
            "{q}"
        );
    }
    let Reply::Answer { body, .. } = answered("references", &context, "/api/references", "q=budget")
    else {
        unreachable!()
    };
    let got: Value = serde_json::from_slice(&body).unwrap();
    let blocks = got["found"].as_array().unwrap().iter().filter(|h| h["what"] == "block").count();
    assert!(blocks > 0, "block hits: {got}");
    let ask = mentis_ops::find::FindAsk { q: "budget".into(), limit: 12, here: None };
    assert!(
        matches!(
            mentis_ops::find::record_hits(&*context.record, ReadClass::Agent, &ask),
            Err(OpError::NotOwned { .. })
        ),
        "without a Window a fillable block is Python's"
    );
}

/// An engine failure's words hold Python's own exception, and a bundle that isn't there holds its path.
#[test]
fn a_missing_bundle_forwards_what_needs_it_and_answers_what_does_not() {
    let (brain, world) = world();
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(brain).unwrap());
    let context = Context {
        dist: dist(),
        brain: brain.to_path_buf(),
        record,
        brain_key: Ok(None),
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(Arc::new(
            Runs::new(),
        ))),
        window: Arc::new(Window::new(brain, "no-such-dist".as_ref())),
        runs: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
    current_work: mentis_ops::current_work::CurrentWork::new(),
    };
    let mut args = Map::new();
    args.insert("text".to_owned(), json!("plain words"));
    assert_eq!(
        object_worker_reads::read(
            "check_rendering",
            &args,
            &*context.record,
            &context.window,
            &NO_IDENTITY,
        ),
        Read::NotOwned
    );
    let w = &world["world"];
    assert_eq!(
        answered(
            "object-refs",
            &context,
            "/fluid/api/object-refs",
            &format!("post={}", w["holder"].as_str().unwrap())
        ),
        Reply::NotOwned
    );
    // Neither of these has anything to extract.
    assert!(matches!(
        answered(
            "object-refs",
            &context,
            "/fluid/api/object-refs",
            &format!("post={}", w["plain_post"].as_str().unwrap())
        ),
        Reply::Answer { status: 200, .. }
    ));
    assert!(matches!(
        answered(
            "document",
            &context,
            "/fluid/api/document",
            &format!("ref={}", w["plain"].as_str().unwrap())
        ),
        Reply::Answer { status: 200, .. }
    ));
}

/// `re`'s own relation, for every printable ASCII needle and every code point: this is what makes an
/// ASCII needle Rust's to answer, and it fails if a new Python's tables move.
#[test]
fn an_ascii_needle_matches_what_re_matches() {
    let letters: Value = serde_json::from_str(&side(&["letters"])).unwrap();
    for (needle, matches) in letters.as_object().unwrap() {
        let needle = needle.chars().next().unwrap();
        let mut want: Vec<u32> = matches
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_u64().unwrap() as u32)
            .collect();
        want.sort_unstable();
        let got: Vec<u32> = (0..0x11_0000u32)
            .filter_map(char::from_u32)
            .filter(|c| post_search::matches_needle(needle, *c))
            .map(u32::from)
            .collect();
        assert_eq!(got, want, "{needle:?}");
    }
}

/// The same comparison on a copy of a real Brain, sampled: what each read answers there, how often it
/// forwards, and what it costs either side. `MENTIS_R5_BRAIN` names the copy, and nothing here is a line
/// it has to pass but equal bytes.
#[test]
#[ignore = "needs MENTIS_R5_BRAIN, a Brain copy made with the backup API"]
fn a_real_brain_copy_says_the_same() {
    let brain = PathBuf::from(std::env::var("MENTIS_R5_BRAIN").expect("MENTIS_R5_BRAIN"));
    let answers: Value = serde_json::from_str(&on_brain("sample", &brain)).unwrap();
    let context = self::context(&brain);
    println!(
        "declared sources {}; posts {}; holding object references {}; held artifacts {}; largest {}",
        answers["declared"],
        answers["posts"],
        answers["holding"],
        answers["held"],
        answers["sizes"]
    );
    struct Seen {
        answered: u32,
        forwarded: u32,
        rust_ms: Vec<f64>,
        python_ms: Vec<f64>,
    }
    let mut seen: BTreeMap<(String, String), Seen> = BTreeMap::new();
    let mut failures = Vec::new();
    let median = |values: &mut Vec<f64>| {
        values.sort_by(f64::total_cmp);
        values.get(values.len() / 2).copied().unwrap_or(0.0)
    };
    for case in answers["cases"].as_array().unwrap() {
        let sort = case["sort"].as_str().unwrap().to_owned();
        let started = Instant::now();
        let (name, shown, got) = if let Some(route) = case.get("route").and_then(Value::as_str) {
            let query = case["query"].as_str().unwrap();
            let got = match answered(route, &context, case["path"].as_str().unwrap(), query) {
                Reply::Answer { body, .. } => Some(String::from_utf8(body).unwrap()),
                Reply::NotOwned | Reply::Unavailable | Reply::Busy => None,
                Reply::Download { .. } => panic!("{route}: an object read returned a download"),
            };
            (route.to_owned(), format!("{route}?{query}"), got)
        } else if let Some(question) = case.get("record_hits").and_then(Value::as_str) {
            let asked = mentis_ops::find::FindAsk {
                q: question.to_owned(),
                limit: 40,
                here: None,
            };
            let got = mentis_ops::find::record_hits(&*context.record, ReadClass::Agent, &asked)
                .map(|value| value.dumps())
                .ok();
            (
                "find, record half".to_owned(),
                format!("find {question}"),
                got,
            )
        } else {
            let op = case["op"].as_str().unwrap();
            let args = case["args"].as_object().unwrap();
            let identity = object_worker_reads::ReadIdentity {
                execution: case
                    .get("execution")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            };
            let got = match object_worker_reads::read(
                op,
                args,
                &*context.record,
                &context.window,
                &identity,
            ) {
                Read::Body(body) => Some(String::from_utf8(body).unwrap()),
                Read::NotOwned | Read::Unavailable | Read::Busy => None,
            };
            (
                op.to_owned(),
                format!("{op} {}", cut(&case["args"].to_string())),
                got,
            )
        };
        let took = started.elapsed().as_secs_f64() * 1e3;
        let row = seen.entry((name, sort)).or_insert(Seen {
            answered: 0,
            forwarded: 0,
            rust_ms: Vec::new(),
            python_ms: Vec::new(),
        });
        match got {
            None => row.forwarded += 1,
            Some(body) => {
                row.answered += 1;
                row.rust_ms.push(took);
                row.python_ms.push(case["py_ms"].as_f64().unwrap_or(0.0));
                if case.get("body").and_then(Value::as_str) != Some(body.as_str()) {
                    failures.push(format!(
                        "{shown}:\n  python {}\n  rust   {}",
                        cut(case.get("body").and_then(Value::as_str).unwrap_or("?")),
                        cut(&body)
                    ));
                }
            }
        }
    }
    println!(
        "{:<20} {:<22} {:>8} {:>9} {:>12} {:>14}",
        "read", "sort", "answered", "forwarded", "rust med ms", "python med ms"
    );
    for ((name, sort), row) in &mut seen {
        println!(
            "{name:<20} {sort:<22} {:>8} {:>9} {:>12.2} {:>14.2}",
            row.answered,
            row.forwarded,
            median(&mut row.rust_ms),
            median(&mut row.python_ms)
        );
    }
    let shown = failures.len().min(8);
    assert!(
        failures.is_empty(),
        "{} differ, first {shown}:\n{}",
        failures.len(),
        failures[..shown].join("\n")
    );
}

/// What a search costs as a Conversation grows: printed for the report, with no line it has to pass.
/// `MENTIS_R5_SEARCH_SIZES` names the sizes.
#[test]
#[ignore = "an observation: run it to see the numbers"]
fn a_search_reports_its_cost_as_a_conversation_grows() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "search-cost");
    let sizes =
        std::env::var("MENTIS_R5_SEARCH_SIZES").unwrap_or_else(|_| "200,1000,4000".to_owned());
    let mut total = 0;
    println!("posts added, walk, pages, posts read, statements, Rust ms, Python ms");
    for size in sizes.split(',') {
        let size: usize = size.parse().unwrap();
        let add = size - total;
        let home: Value =
            serde_json::from_str(&side(&["grow", brain.to_str().unwrap(), &add.to_string()]))
                .unwrap();
        total = size;
        let reader = Brain::open(&brain).unwrap();
        for (walk, q) in [("matches at once", "ordinary"), ("no match", "zzz-no-such")] {
            let asked = SearchAsk {
                conversation: home["home"].as_str().unwrap().to_owned(),
                q: Some(q.to_owned()),
                before: None,
                limit: 30,
            };
            let mut best = Duration::MAX;
            let mut cost = None;
            for _ in 0..3 {
                let started = Instant::now();
                let (_, spent) = post_search::conversation(&reader, ReadClass::Foreground, &asked)
                    .unwrap_or_else(|why: OpError| panic!("{why}"));
                best = best.min(started.elapsed());
                cost = Some(spent);
            }
            let cost = cost.unwrap();
            let python: Value = serde_json::from_str(&side(&[
                "search-cost",
                brain.to_str().unwrap(),
                home["home"].as_str().unwrap(),
                q,
            ]))
            .unwrap();
            println!(
                "{size}, {walk}, {}, {}, {}, {:.2}, {:.2}",
                cost.pages,
                cost.posts,
                cost.statements,
                best.as_secs_f64() * 1e3,
                python["ms"].as_f64().unwrap()
            );
        }
    }
}

/// WHAT A RUN IS GIVEN OF THE OBJECTS ITS REQUEST REFERENCES (`objectref.for_request`), what is
/// offered through them (`available`'s `referenced-object`) and the note it is told
/// (`context_lines`), against Python's on the same changed seed: requests whose asking Turns carry
/// every kind of reference the seed holds (resolving, held, edited away, deleted, malformed), one
/// carrying none, an edited one that no longer carries any and a deleted one. Python reads each
/// object through its own engine; this reads it through the Window before any job.
#[test]
fn a_run_is_given_the_objects_its_request_references_as_python_gives_them() {
    use mentis_record::write::{Writer, WriterConfig};
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "object-asks");
    on_brain("change", &brain);
    let python: Vec<Value> = serde_json::from_str(&on_brain("asks", &brain)).unwrap();
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(&brain).unwrap());
    let window = Window::new(&brain, &dist());
    let engine = mentis_server::objectref::Engine {
        window: &window,
        record: &*record,
        class: ReadClass::Foreground,
    };
    let (writer, task) = Writer::open(&brain, WriterConfig::default()).unwrap();
    let (mut refs, mut offered_objects, mut told_lines) = (0, 0, 0);
    for row in &python {
        let request = row["request"].as_str().unwrap();
        let told = mentis_server::objectref::told(&writer, &engine, &brain, request)
            .unwrap_or_else(|why| panic!("{request}: {why}"));
        assert_eq!(Value::Array(told.refs.clone()), row["refs"], "{request}: what each reference reads as");
        assert_eq!(Value::Array(told.why.clone()), row["why"], "{request}: what is offered, and why");
        assert_eq!(told.lines, row["lines"].as_str().unwrap(), "{request}: what the run is told");
        refs += told.refs.len();
        offered_objects += told
            .why
            .iter()
            .filter(|w| w["because"] == "referenced-object")
            .count();
        told_lines += usize::from(!told.lines.is_empty());
    }
    drop(writer);
    task.join();
    println!(
        "for_request: {} requests, {refs} references, {offered_objects} offered through one, {told_lines} told",
        python.len()
    );
    assert!(refs >= 14, "the seed's references were read ({refs})");
    assert!(offered_objects >= 2, "a held object is offered through its reference");
    assert!(told_lines >= 4, "the runs that reference objects are told them");
    // Each way a reference reads was compared, not only the easy ones.
    let all: Vec<&Value> = python.iter().flat_map(|row| row["refs"].as_array().unwrap()).collect();
    let has = |what: &dyn Fn(&Value) -> bool| all.iter().any(|c| what(c));
    assert!(has(&|c| c["source"].is_string()), "a Markdown object's source is given");
    assert!(has(&|c| c["artifact"].is_string()), "a held object is named");
    assert!(has(&|c| c["live_resolves"] == false), "a live address that no longer resolves");
    assert!(has(&|c| c["resolves"] == false), "a reference that does not resolve");
}
