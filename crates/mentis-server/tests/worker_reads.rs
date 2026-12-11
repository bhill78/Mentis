//! **Byte equality on the wire.** Each moved read, across its arguments and every `resolve` kind
//! present, answers the exact bytes of Python's `json.dumps(_result(...), default=str)` on the same
//! Brain, or is forwarded. `support/worker_reads_side.py` says what Python says.
//!
//! A read that always forwarded would pass silently, so each is counted, per op and per kind, the
//! counts are printed (`-- --nocapture`), and what must be answered is asserted to have been.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mentis_ops::resolve::{Resolve, ResolveArgs};
use mentis_ops::{OpError, ReadClass, ReadRequest};
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_ops::window::Window;
use mentis_server::worker_reads::{MOVED, Read, python_text, read, read_with};
use serde_json::{Map, Value};

/// The UI build both sides check a fill with (`render-check.js`).
fn dist() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"))
        .join("py-b8e324c")
        .join("apps")
        .join("fluid-web")
        .join("dist")
}

fn side(arg: &str, brain: &Path) -> String {
    let script = support::repo_root()
        .join("crates")
        .join("mentis-server")
        .join("tests")
        .join("support")
        .join("worker_reads_side.py");
    let done = support::python()
        .env("MENTIS_FLUID_DIST", dist())
        .arg(script)
        .arg(arg)
        .arg(brain)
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
        let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "worker-reads");
        side("change", &brain);
        let answers = side("wire", &brain);
        (brain, serde_json::from_str(&answers).unwrap())
    })
}

#[derive(Default, Clone, Copy)]
struct Count {
    answered: u32,
    /// By the door's own rule, on arguments it won't carry.
    by_the_door: u32,
    /// With arguments it would carry: the op said `NotOwned`, or the words want a `repr` it can't say.
    by_the_op: u32,
}

/// A resolve Python answers and this forwards: why, by the op's own words.
fn why_forwarded(reader: &dyn RecordReader, args: &Map<String, Value>) -> String {
    let Some(reference) = args.get("ref").and_then(Value::as_str) else {
        return "the door: `ref` isn't text".to_owned();
    };
    let request = ReadRequest {
        args: ResolveArgs {
            reference: reference.to_owned(),
            ..Default::default()
        },
        cursor: None,
        limit: None,
        deadline: Instant::now() + Duration::from_secs(20),
    };
    match mentis_ops::run(&Resolve, reader, ReadClass::Agent, &request) {
        Err(OpError::NotOwned { why }) => why,
        Ok(_) => "the door: the op answered and the door forwarded".to_owned(),
        Err(other) => format!("{other}"),
    }
}

#[test]
fn every_moved_read_is_python_s_bytes_or_forwarded() {
    let (brain, world) = world();
    let reader = Brain::open(brain).unwrap();
    // A held file is asked of the Brain's own folder; a response set's fill check reads the bundle.
    let window = Window::new(brain, &dist());
    let at = world["at"].as_f64().unwrap();
    let cases = world["cases"].as_array().unwrap();

    let mut counts: BTreeMap<(String, String), Count> = BTreeMap::new();
    let mut reasons: BTreeMap<String, u32> = BTreeMap::new();
    let mut failures: Vec<String> = Vec::new();
    let mut other_forwards: Vec<String> = Vec::new();
    let mut compared: Vec<String> = Vec::new();
    let mut python_failed_and_forwarded = 0;
    for case in cases {
        let op = case["op"].as_str().unwrap();
        let args = case["args"].as_object().unwrap();
        let must_forward = case["forward"].as_bool().unwrap();
        let body = case.get("body").and_then(Value::as_str);
        let sort = case["sort"].as_str().unwrap();
        let got = read_with(op, args, &reader, at, Some(&window));
        let count = counts.entry((op.to_owned(), sort.to_owned())).or_default();
        match got {
            Read::Body(got) => {
                count.answered += 1;
                let got = String::from_utf8(got).expect("an answer is UTF-8");
                if must_forward {
                    failures.push(format!("{op} {args:?}: must forward, answered {got}"));
                } else if case.get("raises").is_some() {
                    failures.push(format!(
                        "{op} {args:?}: Python raised {}, this answered {got}",
                        case["raises"]
                    ));
                } else if body == Some(got.as_str()) {
                    compared.push(got);
                } else {
                    failures.push(format!(
                        "{op} {args:?}:\n  python {}\n  rust   {got}",
                        body.unwrap_or("?")
                    ));
                }
            }
            Read::NotOwned => {
                python_failed_and_forwarded += u32::from(case.get("raises").is_some());
                if must_forward {
                    count.by_the_door += 1;
                } else {
                    count.by_the_op += 1;
                    if op == "resolve" {
                        *reasons
                            .entry(format!("{sort}: {}", why_forwarded(&reader, args)))
                            .or_default() += 1;
                    } else {
                        other_forwards.push(format!("{op} {sort}: {}", case["args"]));
                    }
                }
            }
            other => failures.push(format!("{op} {args:?}: {other:?}")),
        }
    }

    println!("{} cases", cases.len());
    println!(
        "{:<18} {:<46} {:>8} {:>11} {:>10}",
        "op", "kind", "answered", "fwd by door", "fwd by op"
    );
    for ((op, sort), count) in &counts {
        println!(
            "{op:<18} {sort:<46} {:>8} {:>11} {:>10}",
            count.answered, count.by_the_door, count.by_the_op
        );
    }
    println!("other forwards, with arguments the door carries:");
    for one in &other_forwards {
        println!("  {one}");
    }
    println!("resolve, forwarded, why:");
    for (why, count) in &reasons {
        println!("  {count:>5}  {why}");
    }
    println!("Python itself failed and this forwarded: {python_failed_and_forwarded}");

    let shown = failures.len().min(12);
    assert!(
        failures.is_empty(),
        "{} differ, first {shown}:\n{}",
        failures.len(),
        failures[..shown].join("\n")
    );

    // What is hardest to get right in bytes, shown to have been among what compared equal.
    for needle in [
        "\"revision\": {\"versions\": ",
        "\"deleted\": {\"record\": ",
        "DELETED MATERIAL: this came in on a turn",
        "\"deleted_material\": \"adm-",
        "a decision form: each question",
        "an attributed occurrence",
        "\"standing\": \"governing: established",
        "\"standing\": \"ended: superseded by later material\"",
        "\"standing\": \"proposed: written down, established by nobody, and governing",
        "\"standing\": \"established: carried forward",
        "\"standing\": \"proposed: written down, established by nobody, and asserted",
        "more changes follow",
        "nothing after cursor yet",
        "\"decision_form\": true",
        "\"groups\": [\"proposed\", \"recorded\"",
        "\"hint\": \"ask /api/kinds",
        // The stored body and the act's detail, past Python's own `json`.
        "\"z\": {\"again\": true}, \"a\": [100.0, 1e+16, 1e-05, -0.0, 0, 12345678901234567890123]",
        "\"lone\": \"\\ud800\"",
        "\\u00e9 caf\\u00e9 \\u00fcber \\ud83d\\ude00",
        "\"f\": 1.5e+300",
        "\"small\": 1e-07",
        "\"whole\": 3.0",
        "\"n\": -0.0",
        "123456789012345678901234567890",
        "words\\nand \\\"quotes\\\" \\\\ too",
        // The paged listings (D5): a directory's kinds and its next page, the decisions' and the
        // register's.
        "\"kind\": \"cli_session\"",
        "\"kind\": \"owner\"",
        "\"kind\": \"agent\"",
        "\"omitted\": 0, \"next_offset\": null}",
        "\"next_offset\": 40}",
        "\"offset\": 2, \"next_offset\": 4}",
        "\"next_cursor\": \"g1.2\"",
        "\"next\": \"each group is cut at `limit`",
    ] {
        assert!(
            compared.iter().any(|body| body.contains(needle)),
            "no answer compared held {needle}"
        );
    }

    // A read that always forwards doesn't pass here.
    for op in MOVED {
        let answered: u32 = counts
            .iter()
            .filter(|((held, _), _)| held == op)
            .map(|(_, count)| count.answered)
            .sum();
        assert!(answered > 0, "{op} never answered");
    }
    let answered = |op: &str, sort: &str| {
        counts
            .get(&(op.to_owned(), sort.to_owned()))
            .map_or(0, |count| count.answered)
    };
    for what in [
        "a Turn",
        "a Conversation",
        "a Participant",
        "a Topic",
        "a Reaction",
        "a Link",
        "a held artifact",
        "an Anchor",
        "a response set",
        "not known",
    ] {
        assert!(answered("resolve", what) > 0, "no {what} answered");
    }
    assert!(
        counts
            .keys()
            .any(|(op, sort)| op == "resolve" && sort.starts_with("an entry of kind")),
        "no entry of another kind"
    );
    for (op, sort) in [
        ("history", "page"),
        ("history", "refused"),
        ("history", "set changes"),
        ("history", "posts"),
        ("owner_decisions", "page"),
        ("owner_decisions", "refused"),
        ("governed", "page"),
        ("governed", "refused"),
        ("participants", "page"),
        ("participants", "refused"),
    ] {
        assert!(answered(op, sort) > 0, "no {op} {sort} answered");
    }
    // `find` of an identity whose row needs what the door reads beside `resolve` is forwarded,
    // never answered without it.
    let mut asked = 0;
    for case in cases {
        let (Some("a held artifact" | "an Anchor"), Some(reference)) =
            (case["sort"].as_str(), case["args"]["ref"].as_str())
        else {
            continue;
        };
        let ask = mentis_ops::find::FindAsk {
            q: reference.to_owned(),
            limit: 12,
            here: None,
        };
        assert!(
            mentis_ops::find::record_hits(&reader, ReadClass::Agent, &ask).is_err(),
            "find of {reference} was answered"
        );
        asked += 1;
    }
    assert!(asked > 0, "no such identity was asked of find");

    // What is hardest to get right of a held artifact, shown to have been among what compared
    // equal: a picture and a PDF by their bytes, each state of possession, and deleted material.
    for needle in [
        "\"view\": \"image\"",
        "\"view\": \"pdf\"",
        "\"view\": \"other\"",
        "\"state\": \"held-but-missing\"",
        "\"state\": \"purged\"",
        "DELETED MATERIAL: this came in on a turn",
        // A Turn's fillable blocks with their response sets, and a deleted post's.
        "\"fillable\": {\"checked\": true, \"blocks\": [",
        "\"sets\": [{\"set\": ",
        "\"source_deleted\": true",
        // A Turn's first anchor part, routed back to its anchor.
        "\"anchored\": {\"from\": ",
    ] {
        assert!(
            compared.iter().any(|answer| answer.contains(needle)),
            "no held artifact answered with {needle}"
        );
    }
    // `participants(conversation=)` by `participation`'s rule, each way of taking part among what
    // compared equal; a Participant whose only post was deleted, and the one it addressed, absent.
    for needle in [
        "\"takes_part\": \"joined\"",
        "\"alias\": \"@r1-tp-poster\", \"about\": \"only posted\", \"kind\": \"agent\", \"default_runtime\": null, \"runtime_mode\": \"undeclared\", \"takes_part\": \"posted\"",
        "\"alias\": \"@r1-tp-named\", \"about\": \"only addressed\", \"kind\": \"agent\", \"default_runtime\": null, \"runtime_mode\": \"undeclared\", \"takes_part\": \"addressed\"",
    ] {
        assert!(
            compared.iter().any(|answer| answer.contains(needle)),
            "no participants answer compared with {needle}"
        );
    }
    for absent in ["@r1-tp-gone", "@r1-tp-away"] {
        assert!(
            !compared
                .iter()
                .any(|answer| answer.contains("\"takes_part\"") && answer.contains(absent)),
            "{absent} was listed as taking part"
        );
    }
}

/// `/fluid/api/participants` pages as `fluid.read.participants` does, every page to the end, and
/// a walk by `next_offset` reaches every Participant once, in both lists' order (D5).
#[test]
fn the_participant_lists_page_to_every_participant_as_python_s() {
    use mentis_ops::lists::{Participants, ParticipantsArgs};
    let (brain, world) = world();
    let reader = Brain::open(brain).unwrap();
    let window = Window::new(brain, &dist());
    let ask = |api: bool, runtimes: bool, q: Option<&str>, limit: u32, offset: usize| {
        let request = ReadRequest {
            args: ParticipantsArgs {
                q: q.map(str::to_owned),
                runtimes,
                api,
                offset,
            },
            cursor: None,
            limit: Some(limit),
            deadline: Instant::now() + Duration::from_secs(20),
        };
        let op = Participants {
            window: Some(&window),
        };
        let row = mentis_ops::run(&op, &reader, ReadClass::Foreground, &request)
            .unwrap()
            .rows
            .pop()
            .unwrap();
        serde_json::from_str::<Value>(&row.0.dumps()).unwrap()
    };
    let pages = world["fluid_participants"].as_array().unwrap();
    assert!(pages.len() > 10, "{}", pages.len());
    for page in pages {
        let got = ask(
            false,
            page["runtimes"].as_bool().unwrap(),
            page["q"].as_str(),
            page["limit"].as_u64().unwrap() as u32,
            page["offset"].as_u64().unwrap() as usize,
        );
        assert_eq!(got, page["answer"], "{page}");
    }
    // Both lists, walked by `next_offset`, are their whole list once.
    for (api, key) in [(false, "id"), (true, "participant")] {
        let whole = ask(api, true, None, 100_000, 0);
        assert!(whole.get("next_offset").is_none(), "{whole}");
        let every: Vec<Value> = whole["participants"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p[key].clone())
            .collect();
        assert!(every.len() > 40, "{}", every.len());
        let (mut seen, mut at) = (Vec::new(), Some(0usize));
        while let Some(offset) = at {
            let page = ask(api, true, None, 6, offset);
            seen.extend(page["participants"].as_array().unwrap().iter().map(|p| p[key].clone()));
            at = page.get("next_offset").and_then(Value::as_u64).map(|n| n as usize);
            if offset > 0 {
                assert_eq!(page["offset"], offset, "{page}");
            }
        }
        assert_eq!(seen, every, "api={api}");
    }
}

#[test]
fn the_renderer_says_what_python_s_json_says_of_a_stored_body() {
    let (_, world) = world();
    assert_eq!(
        python_text(world["odd_body"].as_str().unwrap()).as_deref(),
        world["odd_body_dumped"].as_str()
    );
}

/// `history`'s posts view reads one Conversation's Turns and nothing else of the record.
#[test]
fn the_posts_view_s_cost_is_independent_of_tenfold_unrelated_history() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "history-posts-tenfold");
    side("change", &brain);
    let conversation = side("posts-id", &brain).trim().to_owned();
    let args = serde_json::json!({"conversation": conversation});
    let run = || {
        let record = Brain::open(&brain).unwrap();
        let mut best = Duration::MAX;
        let mut answer = None;
        for _ in 0..5 {
            let started = Instant::now();
            let got = read("history", args.as_object().unwrap(), &record, 0.0);
            best = best.min(started.elapsed());
            let Read::Body(body) = got else {
                panic!("history: {got:?}");
            };
            answer = Some(body);
        }
        (String::from_utf8(answer.unwrap()).unwrap(), best)
    };
    let (first, small) = run();
    assert!(first.contains("\"view\": \"posts\"") && first.contains("of one moment"), "{first}");
    side("grow", &brain);
    let (again, large) = run();
    assert_eq!(again, first, "unrelated history cannot change a Conversation's posts");
    eprintln!("history posts over +2000 unrelated Turns: {small:?} -> {large:?}");
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}
