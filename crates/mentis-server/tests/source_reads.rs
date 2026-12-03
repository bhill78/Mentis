//! **Byte equality on the wire.** `sources` across its arguments answers the exact bytes of
//! Python's `json.dumps(_result(...), default=str)` on the same Brain, or is forwarded.
//! `support/source_reads_side.py` says what Python says, on a changed BRAIN-SEED holding declared
//! collections, sweeps and a scope revision.
//!
//! A read that always forwarded would pass silently, so each op is counted, the counts are printed
//! (`-- --nocapture`), and what must be answered is asserted to have been.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mentis_ops::window::Window;
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_ops::stored::Stored;
use mentis_server::source_reads::{
    DESCRIPTORS, Live, MOVED, OwnerRead, collection_list, collection_row, folds_as, owner,
    pinned_pdf_identity, read, search_within, sign_searches_with,
};
use mentis_server::worker_reads::{Read, read_with};
use mentis_server::front::{brain, snapshot::Snapshots};
use mentis_server::handlers::{self, Ask, Context, Reply};
use mentis_server::mars::runs::Runs;
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

fn side(arg: &str, brain: &Path) -> String {
    let script = support::repo_root()
        .join("crates")
        .join("mentis-server")
        .join("tests")
        .join("support")
        .join("source_reads_side.py");
    let done = support::python()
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

struct World {
    brain: PathBuf,
    window: Window,
    cases: Vec<Value>,
    /// Python's whole answer, for what is not a case.
    said: Value,
}

fn world(bad: bool) -> &'static World {
    static GOOD: OnceLock<World> = OnceLock::new();
    static BAD: OnceLock<World> = OnceLock::new();
    let cell = if bad { &BAD } else { &GOOD };
    cell.get_or_init(|| {
        let name = if bad {
            "source-reads-bad"
        } else {
            "source-reads"
        };
        let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), name);
        side(if bad { "change-bad" } else { "change" }, &brain);
        let answers = side(if bad { "wire-bad" } else { "wire" }, &brain);
        let dist = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-dist"));
        std::fs::create_dir_all(&dist).unwrap();
        let window = Window::new(&brain, &dist);
        let said = serde_json::from_str::<Value>(&answers).unwrap();
        let cases = said["cases"].as_array().unwrap().clone();
        World {
            brain,
            window,
            cases,
            said,
        }
    })
}

/// What the compared answers have to have held between them: each a behaviour.
const NEEDLES: &[&str] = &[
    "\"scope_revised\": true",
    "\"label\": \"An Entry Title\"",
    "\"objects_present\": ",
    "\"next_offset\": 2",
    "\"matched\": ",
    "caf\\u00e9",
    "names 2 collections; give its id (col-...)",
    "names 0 collections; give its id (col-...)",
    "is one of ['absent', 'present']",
    "acquired material as recorded",
    "not acquired \\u00b7 outside scope",
    "\"reason\": \"over the size bound\"",
    "\"reason\": \"unreadable\"",
    "not acquired \\u00b7 not observed",
    "\"target\": \"recorded absent\"",
    "outside collection",
    "same document",
    "\"projection\": \"capture-time\"",
    "capture-time reference must name this collection and key",
    "\"holds_now\": true",
    "derived when read",
    "\"same_content\": [{",
    "\"payload_type_note\": ",
    "a fixed Git-blob type",
    "the filename that selected this blob",
    "without reading their signature",
    "change evidence",
    "author's claim",
    "utf-8 (with BOM)",
    "\"bytes_b64\": ",
    "was purged; its bytes are no longer held",
    " are missing; nothing is served",
    " are corrupt; nothing is served",
    "there are no bytes for it",
    "is not a Bulk Source acquisition",
    "is not an Admission in this corpus",
    "has never been acquired in",
    "is past the end",
    "\"display\": \"pages 1",
    "pdf-page/1:p1:0-",
    "there is no text to read",
    "`extraction` is an extractor id",
    "is not registered here",
    "\"exhaustive\": true",
    "PARTIAL, not exhaustive",
    "complete: every one of the ",
    "\"over_excerpt\": 1",
    "\"unit\": \"codepoint\", \"offset\": ",
    "\"unreadable_files\": [{",
    "\"over_slice_files\": [{",
    "\"embeds_in_excerpt\": [{",
    "\"view\": \"image\"",
    "\"view\": \"other\"",
    "the record changed since this search began",
    "a scope revision in ",
    "new observations in ",
    "declared since: ",
    "belongs to a search for another phrase",
    "belongs to a search of every collection",
    "pass the `continuation` of the last answer",
    "a phrase is at most 500 characters",
    "search_sources needs `q`",
    "\\u00df",
    // `resolve` of an acquired observation (`reading.provenance`).
    "\"what\": \"an acquired observation\"",
    "\"connector_label\": \"Git repository\", \"live\": null",
    "\"connector_label\": \"no-such-connector\", \"live\": null",
    "\"live\": \"local-reveal\"",
    "\"live\": \"permalink\"",
    "\"collection_name\": null",
    "\"nature\": \"acquired file\"",
    "\"sweep\": {\"act\": \"opr-",
    "\"version\": {\"n\": 1, \"of\": 2}",
    "\"newer_exists\": true",
    "\"latest_state\": \"absent\"",
    "\"name\": \"pdf-text\", \"state\": \"ok\", \"status\": \"ok\", \"current\": true",
    "\"state\": \"empty\", \"status\": \"empty: no text layer\", \"current\": true",
    "\"state\": \"failed\", \"status\": \"failed: not a paper\", \"current\": false",
    "\"state\": \"purged\", \"purged_by\": ",
    "\"state\": \"held-but-missing\"",
    "\"state\": \"not-held\"",
    "\"what\": \"an Admission\", \"why_not\": ",
];

/// Every case of one world: Python's bytes, or a forward. Returns (answered, by_the_door, raised).
fn compare(world: &World, reader: &dyn RecordReader, label: &str) -> (u32, u32, u32) {
    let mut answered = 0;
    let mut forwarded = 0;
    let mut raised = 0;
    let mut failures: Vec<String> = Vec::new();
    let mut compared: Vec<String> = Vec::new();
    for case in &world.cases {
        let op = case["op"].as_str().unwrap();
        let args = case["args"].as_object().unwrap();
        let must_forward = case["forward"].as_bool().unwrap();
        let body = case.get("body").and_then(Value::as_str);
        let got = match case.get("budget").and_then(Value::as_u64) {
            Some(budget) => search_within(args, reader, &world.window, budget),
            None if op == "resolve" => {
                read_with(op, args, reader, 0.0, Some(&world.window))
            }
            None => read(op, args, reader, &world.window),
        };
        match got {
            Read::Body(got) => {
                let got = String::from_utf8(got).expect("an answer is UTF-8");
                if must_forward {
                    failures.push(format!("{op} {args:?}: must forward, answered {got}"));
                } else if case.get("raises").is_some() {
                    failures.push(format!(
                        "{op} {args:?}: Python raised {}, this answered {got}",
                        case["raises"]
                    ));
                } else if body == Some(got.as_str()) {
                    answered += 1;
                    compared.push(got);
                } else {
                    failures.push(format!(
                        "{op} {args:?}:\n  python {}\n  rust   {got}",
                        body.unwrap_or("?")
                    ));
                }
            }
            Read::NotOwned | Read::Unavailable => {
                if case.get("raises").is_some() {
                    raised += 1;
                } else {
                    forwarded += 1;
                }
            }
            other => failures.push(format!("{op} {args:?}: {other:?}")),
        }
    }
    println!(
        "{label}: {} cases, {answered} answered, {forwarded} forwarded, {raised} raised in Python and forwarded",
        world.cases.len()
    );
    let shown = failures.len().min(12);
    assert!(
        failures.is_empty(),
        "{} differ, first {shown}:\n{}",
        failures.len(),
        failures[..shown].join("\n")
    );
    let needles: &[&str] = if label == "clean seed" { NEEDLES } else { &[] };
    for needle in needles {
        assert!(
            compared.iter().any(|body| body.contains(needle)),
            "no answer compared held {needle}"
        );
    }
    (answered, forwarded, raised)
}

#[test]
fn sources_is_python_s_bytes_or_forwarded() {
    // Continuations are signed as the oracle signs them.
    let mut key = [0u8; 32];
    for (at, byte) in key.iter_mut().enumerate() {
        *byte = at as u8;
    }
    assert!(sign_searches_with(key), "nothing was signed before");
    let good = world(false);
    assert_eq!(
        good.said["pdf"].as_str(),
        Some(pinned_pdf_identity().as_str()),
        "the pinned pdf-text identity is the oracle's"
    );
    let reader = Brain::open(&good.brain).unwrap();
    let (answered, _, _) = compare(good, &reader, "clean seed");
    assert!(answered > 20, "too little answered: {answered}");
    // The owner's routes over the same Brain, after the agent door's cases, under the same key.
    owner_routes_are_python_s_bytes(good, &reader);

    // A record Python's own reads raise on: the door forwards every one, and answers nothing
    // Python raised.
    let bad = world(true);
    let bad_reader = Brain::open(&bad.brain).unwrap();
    let (bad_answered, _, bad_raised) = compare(bad, &bad_reader, "bad seed");
    assert_eq!(
        bad_answered, 1,
        "one collection of the bad seed reads cleanly"
    );
    assert!(
        bad_raised > 0,
        "the bad seed must hold cases Python raises on"
    );
}

/// Whether `find`'s record work alone forwards this `/api/references` query.
fn record_forwards(context: &Context, query: &str) -> bool {
    let parsed: Vec<(String, String)> = url_pairs(query);
    let first = |key: &str| parsed.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let ask = mentis_ops::find::FindAsk {
        q: first("q").unwrap_or_default(),
        limit: first("limit").map_or(12, |l| l.parse().unwrap()),
        here: None,
    };
    mentis_ops::find::record_rows_in(
        &*context.record,
        mentis_record::ReadClass::Foreground,
        &ask,
        Some(&context.window),
    )
    .is_err()
}

/// `parse_qs` of the simple queries these cases send.
fn url_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter_map(|field| field.split_once('='))
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| {
            let v = v.replace('+', " ");
            let mut bytes = Vec::new();
            let raw = v.as_bytes();
            let mut at = 0;
            while at < raw.len() {
                if raw[at] == b'%' && at + 2 < raw.len() {
                    bytes.push(u8::from_str_radix(&v[at + 1..at + 3], 16).unwrap());
                    at += 3;
                } else {
                    bytes.push(raw[at]);
                    at += 1;
                }
            }
            (k.to_owned(), String::from_utf8(bytes).unwrap())
        })
        .collect()
}

/// A handler's view of `brain`, as the front builds one.
fn handler_context(brain: &Path) -> Context {
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(brain).unwrap());
    let brain_key = brain::key(brain, record.as_ref());
    Context {
        dist: brain.to_path_buf(),
        brain: brain.to_path_buf(),
        record,
        brain_key,
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(Arc::new(
            Runs::new(),
        ))),
        window: Arc::new(Window::new(brain, &Path::new(env!("CARGO_TARGET_TMPDIR")).join("source-reads-dist"))),
        runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
    }
}

/// The owner's `GET /api/sources/...` reads (`web/sources.py`'s `routes`): every case Python
/// answers is answered with its exact bytes, and none it raised on is.
fn owner_routes_are_python_s_bytes(world: &World, reader: &dyn RecordReader) {
    let said = side("owner-wire", &world.brain);
    let said: Value = serde_json::from_str(&said).unwrap();
    let mut answered = 0u32;
    let mut forwarded: Vec<String> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let mut compared: Vec<String> = Vec::new();
    let mut references = 0u32;
    let mut overview = 0u32;
    let context = handler_context(&world.brain);
    for case in said["cases"].as_array().unwrap() {
        let route = case["route"].as_str().unwrap();
        let path = case["path"].as_str().unwrap();
        if route == "references" {
            let query = case["query"].as_str().unwrap();
            let asked = format!("references {query}");
            let route = handlers::find("references").unwrap();
            let ask = Ask {
                gone: Arc::new(AtomicBool::new(false)),
                method: "GET".to_owned(),
                path: path.to_owned(),
                query: query.to_owned(),
                headers: Vec::new(),
            };
            match ((route.answer)(&context, &ask), case.get("body").and_then(Value::as_str)) {
                (Reply::Answer { status: 200, body: got, .. }, Some(body)) => {
                    let got = String::from_utf8(got).unwrap();
                    if got == body {
                        answered += 1;
                        references += 1;
                        compared.push(got);
                    } else {
                        failures.push(format!("{asked}:\n  python {body}\n  rust   {got}"));
                    }
                }
                (Reply::NotOwned, None) => {}
                // `find`'s record side forwards this question with or without a Source: not the
                // acquired material's to answer.
                (Reply::NotOwned, Some(_)) if record_forwards(&context, query) => {}
                (Reply::NotOwned, Some(_)) => forwarded.push(asked),
                (other, _) => failures.push(format!("{asked}: {other:?} / {case}")),
            }
            continue;
        }
        if route == "list" || route == "row" {
            let asked = format!("{route} {path}");
            let corpus = reader.corpus_id().to_owned();
            // No run was started in either process.
            let run = |_: &str| Some(None);
            let live = Live {
                brain: &world.brain,
                corpus: &corpus,
                run: &run,
            };
            let got = if route == "list" {
                // The picker is the serving process's to judge (`picker.available(st, peer)`):
                // handed Python's, so what is compared is everything the record and this machine say.
                let said: Value =
                    serde_json::from_str(case["body"].as_str().expect("Python lists")).unwrap();
                collection_list(reader, &world.window, &live, Stored::of(&said["picker"]))
            } else {
                collection_row(
                    reader,
                    &world.window,
                    &live,
                    path.strip_prefix("/api/sources/").unwrap(),
                )
            };
            match (got, case.get("body").and_then(Value::as_str)) {
                (Read::Body(got), Some(body)) => {
                    let got = String::from_utf8(got).unwrap();
                    if got == body {
                        answered += 1;
                        overview += 1;
                        compared.push(got);
                    } else {
                        failures.push(format!("{asked}:\n  python {body}\n  rust   {got}"));
                    }
                }
                (Read::NotOwned, None) => {}
                (Read::NotOwned, Some(_)) => forwarded.push(asked),
                (other, _) => failures.push(format!("{asked}: {other:?} / {case}")),
            }
            continue;
        }
        let query = case["query"].as_object().unwrap();
        let collection = path
            .strip_prefix("/api/sources/")
            .and_then(|rest| rest.split_once('/'))
            .map(|(collection, _)| collection);
        let read = match route {
            "objects" => OwnerRead::Objects(collection.unwrap()),
            "history" => OwnerRead::History(collection.unwrap()),
            "links" => OwnerRead::Links(collection.unwrap()),
            "collection-page" => OwnerRead::CollectionPage(collection.unwrap()),
            "page" => OwnerRead::Page,
            "search" => OwnerRead::Search,
            "provenance" => OwnerRead::Provenance,
            "compare" => OwnerRead::Compare,
            "rendered" => OwnerRead::Rendered,
            "record" => OwnerRead::Record,
            "folders" => OwnerRead::Folders,
            "cite" => OwnerRead::Cite,
            other => panic!("no route {other}"),
        };
        let one = |key: &str| query.get(key).and_then(Value::as_str).map(str::to_owned);
        let asked = format!("{route} {path} {query:?}");
        match owner(read, &one, reader, &world.window) {
            Read::Body(got) => {
                let got = String::from_utf8(got).expect("an answer is UTF-8");
                match case.get("body").and_then(Value::as_str) {
                    Some(body) if body == got => {
                        answered += 1;
                        compared.push(got);
                    }
                    Some(body) => {
                        failures.push(format!("{asked}:\n  python {body}\n  rust   {got}"))
                    }
                    None => failures.push(format!(
                        "{asked}: Python raised {}, this answered {got}",
                        case["raises"]
                    )),
                }
            }
            Read::NotOwned if case.get("raises").is_some() => {}
            Read::NotOwned => forwarded.push(asked),
            other => failures.push(format!("{asked}: {other:?}")),
        }
    }
    println!(
        "owner routes: {answered} answered with Python's bytes, {} forwarded: {forwarded:#?}",
        forwarded.len()
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(forwarded.is_empty(), "forwarded what Python answers: {forwarded:#?}");
    assert!(answered > 100, "too little answered: {answered}");
    assert!(references >= 18, "too few references answered: {references}");
    assert!(overview >= 25, "too few overview rows answered: {overview}");
    let all = compared.join("\n");
    for needle in [
        "\"kind\": \"Refused\", \"refused\": true",
        "`limit` must be a whole number, not 'x'",
        "`offset` must be a whole number, not '1.5'",
        "\"prefix\": \"notes\", \"folders\": [",
        "\"prefix\": \"\", \"folders\": [{",
        "\"count\": ",
        "search needs a phrase",
        "None is not an Admission in this corpus",
        "\"what\": \"an acquired observation\"",
        "give an Admission ref, or a collection and a path",
        "\"known\": false",
        "\"observations\": [{",
        "\"next_offset\": 2",
        "\"matched\": \"name\"",
        "\"matched\": \"content\"",
        "\"connector_label\": \"Folder on this machine\"",
        "\"matches_in_file\": ",
        "\"not_searched\": {\"non_text\": ",
        "\"not_searched\": null",
        "nothing to search for",
        // The overview (`_rows_of`, `_row`).
        "\"collections\": [{",
        "\"descriptors\": [{\"id\": \"filesystem\"",
        "\"picker\": {\"available\": false",
        "\"state\": \"acquired \\u00b7 not refreshing\"",
        "\"state\": \"declared \\u00b7 nothing acquired yet\"",
        "\"state\": \"not bound on this machine\"",
        "\"binding\": \"bnd-000000000001\", \"state\": \"bound\", \"bound_at\": 1700000001.25}",
        "\"remote\": \"https://example.org/repo.git\"}",
        "\"bound_at\": 1700000003}",
        "\"binding\": \"net-public-web\"",
        "a web page collection is read from its declared addresses",
        "a feed collection is read from its declared addresses",
        "the Slack connector is not available yet",
        "'no-such-connector' is not a connector Mentis knows",
        "\"revisions\": [{",
        "\"scope\": {\"include\": [\"*.md\", \"bin/*\"]",
        "\"revision\": null, \"revised_by\": null",
        "\"kinds\": {",
        "\"held_bytes\": ",
        "\"last_sweep\": {\"act\": \"opr-",
        "\"last_sweep\": null",
        "\"run\": null",
        "\"sources_with_extractor\": 3",
        "\"by_state\": {",
        "\"sources_with_extractor\": 0, \"by_state\": {}",
        "names 2 collections; give its id (col-...)",
        // `/compare`.
        "these are observations of two different objects; compare compares one object's versions",
        "\"same_bytes\": false",
        "\"same_bytes\": true, \"differences\": {}",
        "\"differences\": {\"digest\": {\"a\": ",
        "\"pages\": {\"a\": {",
        "\"pages\": {\"a\": null, \"b\": null}",
        // `/rendered`.
        "is not text; there is nothing to render",
        "\"embeds\": [{\"syntax\": \"inline\", \"authored\": \"img/pin.png\"",
        "\"target\": \"acquired\", \"target_ref\": \"adm-",
        "\"state\": \"held\", \"view\": \"image\"}",
        "\"view\": \"pdf\"}",
        "\"view\": \"other\"}",
        "\"target\": \"not acquired \\u00b7 not observed\"",
        "embeds are resolved from the record, never fetched",
        // `/record`.
        "structured record view is for SQLite observations",
        "record exceeds the field-view page; use the exact byte reader",
        "lossless typed fields; omitted NULLs are described by the captured schema",
        // `/folders`.
        "\"path\": null, \"parent\": null, \"folders\": [{",
        "{\"name\": \"Home\", \"path\": ",
        "{\"name\": \"Alpha\", \"path\": ",
        "\"refused\": \"a link or junction; not followed\"}",
        "\"refused\": \"holds this Brain's record\"}",
        "\"refused\": \"this folder holds or lies inside this Brain's record\"}",
        "that is a link, junction or not a folder",
        "cannot open that folder (FileNotFoundError)",
        "choose a folder by its absolute path",
        // `/cite`.
        "\"form\": \"extracted\"",
        "\"form\": \"direct\"",
        "\"status\": \"verified\", \"text\": ",
        "\"status\": \"verified\", \"source_digest\": ",
        "\"display\": \"page 1\"",
        "\"status\": \"mismatch\", \"why\": \"the map locates [0:3] at pdf-page/1:",
        "a defect, never re-pointed",
        "is past the representation's ",
        "bytes)\"}",
        "\"status\": \"not reproducible here\", \"why\": ",
        "is not stored for this source and is not registered here\", \"shows\": {",
        "\"quote\": \"as quoted, caf\\u00e9\"}}",
        "records no held bytes",
        " was purged\"",
        "the source bytes are missing",
        "the source bytes are corrupt",
        "\"status\": \"malformed\", \"why\": \"a citation starts with the source's adm- reference\"",
        "a citation has no surrounding whitespace",
        "is empty or reversed",
        "after the adm- reference comes @",
        "after ~ comes the extractor id",
        "after the extractor id comes /",
        "an extracted citation gives [start:end] in code points",
        "the source location; it is missing",
        "a colon, and a token with no whitespace or braces",
        "a direct citation gives [start:end] in bytes",
        "a direct citation ends at its ]",
        "\"schema_key\": \"people/@schema\"",
        "\"payload\": {\"a\": 2, \"b\": ",
    ] {
        assert!(all.contains(needle), "no compared owner answer holds {needle}");
    }
}

/// What one collection's reads cost does not follow the record: Turns and another collection's
/// history leave the answers as they were and the time within bounds.
#[test]
fn a_collection_s_reads_are_independent_of_tenfold_unrelated_history() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "source-tenfold");
    side("change", &brain);
    let dist = Path::new(env!("CARGO_TARGET_TMPDIR")).join("source-tenfold-dist");
    std::fs::create_dir_all(&dist).unwrap();
    let window = Window::new(&brain, &dist);
    let asks = [
        ("sources", serde_json::json!({"collection": "col-docs"})),
        (
            "source_history",
            serde_json::json!({"collection": "col-docs", "path": "notes/a.md"}),
        ),
        (
            "source_links",
            serde_json::json!({"collection": "col-links", "path": "notes/index.md"}),
        ),
        (
            "read_source",
            serde_json::json!({"collection": "col-docs", "path": "notes/a.md"}),
        ),
    ];
    let run = || {
        let record = Brain::open(&brain).unwrap();
        asks.iter()
            .map(|(op, args)| {
                let mut best = Duration::MAX;
                let mut answer = None;
                for _ in 0..5 {
                    let started = Instant::now();
                    let got = read(op, args.as_object().unwrap(), &record, &window);
                    best = best.min(started.elapsed());
                    let Read::Body(body) = got else {
                        panic!("{op} {args}: {got:?}");
                    };
                    answer = Some(body);
                }
                (answer.unwrap(), best)
            })
            .collect::<Vec<_>>()
    };
    let before = run();
    let grown: Value = serde_json::from_str(&side("grow", &brain)).unwrap();
    assert_eq!(grown["turns"], 2000);
    let after = run();
    for (((op, _), (first, small)), (again, large)) in asks.iter().zip(&before).zip(&after) {
        assert_eq!(again, first, "unrelated history cannot change {op}");
        eprintln!("{op} over unrelated history: {small:?} -> {large:?}");
        assert!(
            *large <= small.saturating_mul(10).max(Duration::from_millis(50)),
            "tenfold unrelated-history guard, {op}: {small:?} -> {large:?}"
        );
    }
}

/// Every character the oracle's Unicode assigns folds to the same text, alone and after a
/// letter, and joins the one before it where the oracle says so.
#[test]
fn folding_is_the_oracle_s_over_every_assigned_character() {
    let table = &world(false).said["unicode"];
    let assigned: Vec<(u32, u32)> = serde_json::from_value(table["assigned"].clone()).unwrap();
    let (folded, joins) = folds_as(&assigned);
    let theirs: Vec<u32> = table["joins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_u64().unwrap() as u32)
        .collect();
    assert_eq!(joins, theirs);
    assert_eq!(Some(folded.as_str()), table["folded"].as_str());
}

/// With no capability host and no stored key, an extraction is "unavailable": said so by both
/// reads, never a failure, and nothing is written for it.
#[test]
fn without_the_optional_host_an_extraction_is_unavailable_not_a_failure() {
    assert!(
        std::env::var_os("MENTIS_CAPABILITY_HOST").is_none(),
        "this test is of a machine with no capability host"
    );
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "source-no-host");
    side("change", &brain);
    std::fs::remove_dir_all(brain.join("derived").join("extractions")).unwrap();
    let dist = Path::new(env!("CARGO_TARGET_TMPDIR")).join("source-no-host-dist");
    std::fs::create_dir_all(&dist).unwrap();
    let window = Window::new(&brain, &dist);
    let record = Brain::open(&brain).unwrap();
    let ask = |op: &str, args: Value| {
        let Read::Body(body) = read(op, args.as_object().unwrap(), &record, &window) else {
            panic!("{op} {args} was not answered");
        };
        serde_json::from_slice::<Value>(&body).unwrap()
    };
    let id = pinned_pdf_identity();
    let page = ask(
        "read_source",
        serde_json::json!({"collection": "col-pdf", "path": "two.pdf", "extraction": id}),
    );
    assert_eq!(page["refused"], true);
    let why = page["why_not"].as_str().unwrap();
    assert!(
        why.contains("is not reproducible here: the optional capability host is not configured"),
        "{why}"
    );
    let found = ask(
        "search_sources",
        serde_json::json!({"q": "page", "collection": "col-pdf"}),
    );
    assert_eq!(found["hits"], serde_json::json!([]));
    assert_eq!(
        found["not_searched"]["extraction"],
        serde_json::json!({"unavailable": {"application/pdf": 3}})
    );
    assert_eq!(found["coverage"]["complete"], true);
    assert_eq!(found["coverage"]["exhaustive"], false);
    assert!(!brain.join("derived").join("extractions").exists());
}

/// The overview's `descriptors` are the registry's own: Python's `json.dumps` of
/// `registry.descriptors()`, byte for byte, as this build carries them.
#[test]
fn the_descriptors_are_python_s_registry() {
    let brain = &world(false).brain;
    let said = side("descriptors", brain);
    assert_eq!(DESCRIPTORS.trim_end(), said.trim_end());
}

/// The door claims only what it answers.
#[test]
fn moved_is_what_this_door_answers() {
    assert_eq!(
        MOVED,
        [
            "sources",
            "source_history",
            "source_links",
            "read_source",
            "search_sources"
        ]
    );
}
