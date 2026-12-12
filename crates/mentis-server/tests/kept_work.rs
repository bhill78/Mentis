//! The kept current work's items (`mentis_ops::current_work` with `work_items::KeptItems`):
//! brought up from the record's tail after every transition work goes through, in a randomized
//! order, they are item for item, obligation for obligation and trunk for trunk what a fresh build
//! of the record then holds, with no rebuild; and at the end every item is byte for byte Python's
//! `work_overview.project`.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use mentis_ops::current_work::CurrentWork;
use mentis_record::{Brain, BrainOpener, ReadClass, ReadScope, RecordError, RecordReader};
use mentis_server::work_items::KeptItems;
use serde_json::Value as Json;

const TRANSITIONS: [&str; 31] = [
    "request",
    "reply",
    "run_started",
    "run_ended",
    "run_failed",
    "run_recovered",
    "claim",
    "claim_partly",
    "claim_not_met",
    "met",
    "withdrawn",
    "delegated",
    "delegated_back",
    "reassigned",
    "coordinated",
    "awaited",
    "decision",
    "answered",
    "form",
    "form_answered",
    "continued",
    "turn_edited",
    "turn_deleted",
    "conversation_renamed",
    "owner_followed",
    "returned_artifact",
    "attached",
    "claimed_results",
    "picked_up",
    "carried",
    "follow_up",
];

fn side(args: &[&str]) -> String {
    let script = support::repo_root()
        .join("crates")
        .join("mentis-ops")
        .join("tests")
        .join("support")
        .join("current_work_side.py");
    let done = support::python()
        .arg(script)
        .args(args)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn order(seed: u64, more: usize) -> Vec<&'static str> {
    let mut state = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize
    };
    let mut out: Vec<&str> = TRANSITIONS
        .iter()
        .chain(TRANSITIONS.iter())
        .copied()
        .collect();
    for i in (1..out.len()).rev() {
        out.swap(i, next() % (i + 1));
    }
    for _ in 0..more {
        out.push(TRANSITIONS[next() % TRANSITIONS.len()]);
    }
    out
}

/// A kept model of `dir`, projected with the run observation in `runtime` (a file the Python side
/// writes from the record's open runs) when given, with no live feed otherwise.
fn kept_model(
    dir: &std::path::Path,
    runtime: Option<&std::path::Path>,
) -> std::sync::Arc<CurrentWork> {
    let kept = CurrentWork::new();
    match runtime {
        None => kept.set_projector(KeptItems::new(dir.to_path_buf())),
        Some(path) => {
            let path = path.to_path_buf();
            let observe: mentis_server::work_items::Observer = std::sync::Arc::new(move || {
                let text = std::fs::read_to_string(&path).unwrap();
                mentis_server::work_items::observed_from_json(&serde_json::from_str(&text).unwrap())
            });
            kept.set_projector(KeptItems::observing(dir.to_path_buf(), observe));
        }
    }
    kept
}

/// `work_overview` at the door from the kept model, beside Python's `Surface.work_overview`,
/// Brain-wide and for every Conversation with work, at two limits. A scope holding an item with a
/// run no end names forwards (Python words it by what its server observes of runs); no other
/// forwards. Returns (whether an owner-replied item was shown, how many answers were compared,
/// whether an item with a recorded coordinator was shown).
fn op_is_pythons(
    dir: &std::path::Path,
    kept: &CurrentWork,
    runtime: Option<&std::path::Path>,
    why: &str,
) -> (bool, usize, bool) {
    use mentis_server::worker_reads::Read;
    let said: serde_json::Map<String, Json> =
        {
            let dir_text = dir.to_string_lossy().into_owned();
            let path_text = runtime.map(|p| p.to_string_lossy().into_owned());
            let mut asked = vec!["op", dir_text.as_str()];
            if let Some(path) = path_text.as_deref() {
                asked.extend(["--runtime", path]);
            }
            serde_json::from_str(&side(&asked)).unwrap()
        };
    assert!(said.len() > 2, "{why}: Conversations to ask about");
    let brain = Brain::open(dir).unwrap();
    let mut replied = false;
    let mut coordinated = false;
    let mut compared = 0;
    for (key, python) in said {
        let (cid_of, _) = key.split_once('|').unwrap();
        let moving = runtime.is_none() && kept.with(|m| {
            let m = m.unwrap();
            m.trunks.in_order().any(|t| {
                (cid_of.is_empty() || t.conversation.as_deref() == Some(cid_of))
                    && m.items.get(&t.id).is_some_and(|p| p.moves)
            })
        });
        if moving {
            assert!(
                matches!(
                    mentis_server::work_overview_op::read(
                        &{
                            let mut a = serde_json::Map::new();
                            if !cid_of.is_empty() {
                                a.insert("conversation".into(), Json::from(cid_of));
                            }
                            a
                        },
                        &brain,
                        kept,
                        dir
                    ),
                    Read::NotOwned
                ),
                "{why}: {key}: a scope with a run no end names forwards"
            );
            continue;
        }
        compared += 1;
        replied |= python.as_str().unwrap().contains("\"owner_replied\"");
        coordinated |= python.as_str().unwrap().contains("\"coordinator\"");
        let (cid, limit) = key.split_once('|').unwrap();
        // `cid|limit|offset` is a later page of a walk by `next_offset`.
        let (limit, offset) = limit.split_once('|').unwrap_or((limit, ""));
        let mut args = serde_json::Map::new();
        if !cid.is_empty() {
            args.insert("conversation".into(), Json::from(cid));
        }
        if !limit.is_empty() {
            args.insert("limit".into(), Json::from(limit.parse::<i64>().unwrap()));
        }
        if !offset.is_empty() {
            args.insert("offset".into(), Json::from(offset.parse::<i64>().unwrap()));
        }
        match mentis_server::work_overview_op::read(&args, &brain, kept, dir) {
            Read::Body(body) => assert_eq!(
                String::from_utf8(body).unwrap(),
                python.as_str().unwrap(),
                "{why}: {key}"
            ),
            _ => panic!("{why}: {key}: forwarded"),
        }
    }
    (replied, compared, coordinated)
}

/// `availability_checked_at` says when the answer was made: the same field, either side.
fn timeless(body: &str) -> String {
    let key = "\"availability_checked_at\": \"";
    let mut out = String::new();
    let mut rest = body;
    while let Some(at) = rest.find(key) {
        out.push_str(&rest[..at + key.len()]);
        rest = &rest[at + key.len()..];
        rest = &rest[rest.find('"').unwrap_or(0)..];
        out.push_str("WHEN");
    }
    out.push_str(rest);
    out
}

/// `GET /api/work` for the owner from the kept model, beside Python's route answer (`wo.overview`
/// then `result_destinations.overview`), for every query the side asks. Python's where a page cites
/// With no run observation, Python's where an item in scope has a run no end names. Returns
/// (answers compared, ones with results, ones citing records).
fn api_work_is_pythons(
    dir: &std::path::Path,
    kept: &CurrentWork,
    runtime: Option<&std::path::Path>,
    why: &str,
) -> (usize, usize, usize) {
    let dir_text = dir.to_string_lossy().into_owned();
    let path_text = runtime.map(|p| p.to_string_lossy().into_owned());
    let mut asked = vec!["work", dir_text.as_str()];
    if let Some(path) = path_text.as_deref() {
        asked.extend(["--runtime", path]);
    }
    let said: serde_json::Map<String, Json> = serde_json::from_str(&side(&asked)).unwrap();
    let brain = Brain::open(dir).unwrap();
    let (mut compared, mut with_results, mut with_records) = (0, 0, 0);
    for (query, python) in said {
        let python = python.as_str().unwrap();
        match mentis_server::handlers::work::work_json(&brain, kept, dir, &query) {
            Some(rust) => {
                assert_eq!(timeless(&rust), timeless(python), "{why}: /api/work?{query}");
                compared += 1;
                if python.contains("\"returned-by-run\"") || python.contains("\"attached-to-turn\"") {
                    with_results += 1;
                }
                if python.contains("\"inspection\"") {
                    with_records += 1;
                }
            }
            None => {
                let cid = query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("conversation="))
                    .unwrap_or("");
                let moving = runtime.is_none()
                    && kept.with(|m| {
                        let m = m.unwrap();
                        m.trunks.in_order().any(|t| {
                            (cid.is_empty() || t.conversation.as_deref() == Some(cid))
                                && m.items.get(&t.id).is_some_and(|p| p.moves)
                        })
                    });
                assert!(moving, "{why}: /api/work?{query} forwarded: {python:.300}");
            }
        }
    }
    println!("  {why}: /api/work {compared} answered, {with_records} citing records");
    (compared, with_results, with_records)
}

/// Returns whether an item with a recorded coordinator was compared.
fn run(seed: u64, observed: bool) -> bool {
    let dir = support::changed_seed(
        env!("CARGO_TARGET_TMPDIR").as_ref(),
        &format!("kept-work-{seed}-{observed}"),
    );
    let brain_dir = dir.to_string_lossy().into_owned();
    let state = dir.with_file_name("work.pickle");
    let state = state.to_string_lossy().into_owned();
    let seed_text = seed.to_string();
    assert_eq!(
        side(&["step", &brain_dir, &state, &seed_text, "init"]).trim(),
        "true"
    );
    let runtime_file = dir.with_file_name("runtime.json");
    let runtime = observed.then_some(runtime_file.as_path());
    let observe_now = || {
        if observed {
            side(&["runtime", &dir.to_string_lossy(), &runtime_file.to_string_lossy()]);
        }
    };
    observe_now();
    let kept = kept_model(&dir, runtime);
    {
        let brain = Brain::open(&dir).unwrap();
        kept.refresh(&brain).unwrap();
        assert!(kept.with(|m| m.unwrap().items.len()) > 3, "items kept");
    }
    let builds = kept.stats().builds;
    let mut done = Vec::new();
    let mut answered = 0;
    let mut saw_replied = false;
    let mut saw_coordinator = false;
    let (mut work_answers, mut work_results, mut work_records) = (0, 0, 0);
    for (n, name) in order(seed, 20).into_iter().enumerate() {
        if side(&["step", &brain_dir, &state, &seed_text, name]).trim() != "true" {
            continue;
        }
        done.push(name);
        let brain = Brain::open(&dir).unwrap();
        kept.refresh(&brain).unwrap();
        observe_now();
        kept.refresh(&brain).unwrap();
        let fresh = kept_model(&dir, runtime);
        fresh.refresh(&brain).unwrap();
        let differ = kept.with(|a| {
            fresh.with(|b| {
                let (a, b) = (a.unwrap(), b.unwrap());
                let mut d = a.obligations.differences(&b.obligations);
                if !a.trunks.same_as(&b.trunks) {
                    d.push("trunks".into());
                }
                d.extend(a.items.differences(&b.items));
                d
            })
        });
        assert!(differ.is_empty(), "step {n} {name}: {differ:?}");
        if n % 3 == 0 {
            let (replied, n, coordinated) =
                op_is_pythons(&dir, &kept, runtime, &format!("step {n} {name}"));
            answered += n;
            saw_replied |= replied;
            saw_coordinator |= coordinated;
            let (w, r, c) = api_work_is_pythons(&dir, &kept, runtime, &format!("step {n}"));
            work_answers += w;
            work_results += r;
            work_records += c;
        }
    }
    let (replied, last, coordinated) = op_is_pythons(&dir, &kept, runtime, "last");
    answered += last;
    saw_replied |= replied;
    saw_coordinator |= coordinated;
    let (w, r, c) = api_work_is_pythons(&dir, &kept, runtime, "last");
    work_answers += w;
    work_results += r;
    work_records += c;
    let (with_results, with_records) = (work_results, work_records);
    println!(
        "/api/work: {work_answers} answers compared, {with_results} with results, {with_records}          citing records"
    );
    assert!(work_answers > 10, "/api/work answers compared: {work_answers}");
    assert!(with_results > 0, "/api/work answers with results compared: {with_results}");
    assert!(with_records > 0, "/api/work answers citing records compared: {with_records}");
    assert!(answered > 10, "answers compared: {answered}");
    assert!(saw_replied, "an item the owner has since replied past was compared");
    assert_eq!(
        kept.stats().builds,
        builds,
        "{:?}",
        kept.stats().rebuilt_because
    );
    done.sort();
    done.dedup();
    assert!(done.len() >= TRANSITIONS.len() - 3, "{done:?}");

    // and every kept item is Python's own
    let runtime_text = runtime_file.to_string_lossy().into_owned();
    let mut asked = vec!["items", brain_dir.as_str()];
    if observed {
        asked.extend(["--runtime", runtime_text.as_str()]);
    }
    let said: Json = serde_json::from_str(&side(&asked)).unwrap();
    let brain = Brain::open(&dir).unwrap();
    let _ = brain.read_scope(ReadClass::Background).unwrap();
    let mut compared = 0;
    for (trunk, python) in said["items"].as_object().unwrap() {
        let rust = kept.with(|m| {
            m.unwrap()
                .items
                .get(trunk)
                .map(|p| p.item.clone().map(|py| py.dumps()))
        });
        match rust {
            Some(Ok(rust)) => {
                assert_eq!(rust, python.as_str().unwrap(), "{trunk}");
                compared += 1;
            }
            other => panic!("{trunk}: kept as {other:?}"),
        }
    }
    assert!(compared > 3);
    saw_coordinator
}

#[test]
fn kept_items_are_a_fresh_build_after_every_transition_and_pythons() {
    // Seed 6 shows an item with a recorded coordinator (`coordinated`), compared with Python's.
    assert!(run(6, false), "an item with a recorded coordinator was compared");
}

#[test]
fn a_cold_keeper_answers_the_small_fixture_within_the_request_budget() {
    let dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "kept-work-cold-budget");
    let brain_dir = dir.to_string_lossy().into_owned();
    let state = dir.with_file_name("cold-budget.pickle");
    assert_eq!(side(&["step", &brain_dir, &state.to_string_lossy(), "17", "init"]).trim(), "true");
    let kept = kept_model(&dir, None);
    let reader: std::sync::Arc<dyn RecordReader> = std::sync::Arc::new(Brain::open(&dir).unwrap());
    kept.start(reader.clone());
    let queries: serde_json::Map<String, Json> =
        serde_json::from_str(&side(&["work", &brain_dir])).unwrap();
    let query = queries.keys().next().expect("the fixture has a work query");
    let began = std::time::Instant::now();
    let answer = mentis_server::handlers::work::work_json_wait(
        reader.as_ref(), &kept, &dir, query, std::time::Duration::from_secs(5));
    let elapsed = began.elapsed();
    println!("cold small-fixture first answer: {elapsed:?}");
    assert!(answer.is_some(), "the first answer was forwarded after {elapsed:?}");
    assert!(elapsed < std::time::Duration::from_secs(5), "the first answer took {elapsed:?}");
}

#[test]
fn kept_items_follow_what_is_observed_of_runs_and_answer_as_python() {
    run(9, true);
}

/// The record with the keeper's reads failing, so a model built before stays as it stood.
struct Stuck(std::sync::Arc<dyn RecordReader>);

impl RecordReader for Stuck {
    fn read_scope(&self, class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
        match class {
            ReadClass::Maintenance => Err(RecordError::Sqlite {
                detail: "forced".into(),
            }),
            class => self.0.read_scope(class),
        }
    }

    fn corpus_id(&self) -> &str {
        self.0.corpus_id()
    }
}

/// A foreground position read refused because every reader is in use is native pressure. It must
/// not become a second, Python work projection on the compatibility path.
struct Saturated;

impl RecordReader for Saturated {
    fn read_scope(&self, _class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
        Err(RecordError::Busy { class: "foreground" })
    }

    fn corpus_id(&self) -> &str {
        "saturated"
    }
}

#[test]
fn work_overview_reader_saturation_is_busy_not_a_python_fallback() {
    assert_eq!(
        mentis_server::work_overview_op::read(
            &serde_json::Map::new(),
            &Saturated,
            &CurrentWork::new(),
            std::path::Path::new("unused"),
        ),
        mentis_server::worker_reads::Read::Busy,
    );
}

/// `"failed"`'s words are each side's own error text.
fn unworded(body: &str) -> String {
    let key = "\"failed\": \"";
    let Some(at) = body.find(key) else {
        return body.to_owned();
    };
    let rest = &body[at + key.len()..];
    format!("{}{key}WHY{}", &body[..at], &rest[rest.find('"').unwrap_or(0)..])
}

/// A model that failed and has fallen behind is answered as it stands, with `standing`, byte for
/// byte Python's: the request recorded since is named there and nowhere else.
#[test]
fn a_model_that_failed_and_fell_behind_is_answered_as_pythons_with_how_it_stands() {
    let dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "kept-work-standing");
    let brain_dir = dir.to_string_lossy().into_owned();
    let state = dir.with_file_name("work.pickle");
    let state = state.to_string_lossy().into_owned();
    assert_eq!(side(&["step", &brain_dir, &state, "5", "init"]).trim(), "true");
    let kept = kept_model(&dir, None);
    kept.refresh(&Brain::open(&dir).unwrap()).unwrap();
    let said: serde_json::Map<String, Json> =
        serde_json::from_str(&side(&["standing", &brain_dir])).unwrap();
    let brain = Stuck(std::sync::Arc::new(Brain::open(&dir).unwrap()));
    let mut named = 0;
    for (query, python) in &said {
        let python = python.as_str().unwrap();
        let rust = mentis_server::handlers::work::work_json(&brain, &kept, &dir, query)
            .unwrap_or_else(|| panic!("/api/work?{query} not answered: {python:.300}"));
        assert_eq!(unworded(&timeless(&rust)), unworded(&timeless(python)), "/api/work?{query}");
        assert!(rust.contains("\"behind\": true"), "{rust:.300}");
        let body: Json = serde_json::from_str(&rust).unwrap();
        named += body["standing"]["recorded_since"].as_array().unwrap().len();
    }
    assert!(said.len() >= 3 && named >= 2, "{} answers, {named} named", said.len());
}

/// How long the kept current work takes to build on R1's master Brain copy, and to answer
/// `/api/work` for its busiest Conversation -- in whatever profile it runs (`--release` for the
/// numbers that matter). Reads the copy `door_query_plans` leaves in `CARGO_TARGET_TMPDIR`.
#[test]
#[ignore = "timing: run door_query_plans first, then this with --release --ignored"]
fn the_kept_build_on_the_brain_copy_is_timed() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("door-plans-brain");
    let brain = Brain::open(&dir).expect("door_query_plans' Brain copy");
    let kept = CurrentWork::new();
    let observe: mentis_server::work_items::Observer = std::sync::Arc::new(|| {
        mentis_server::work_items::observed_from_json(
            &serde_json::json!({"runs": {}, "instances": {}, "why_not": null}),
        )
    });
    let items = KeptItems::observing(dir.clone(), observe);
    items.set_deployed((None, Some("an installed build, not a checkout".into())));
    kept.set_projector(items);
    let started = std::time::Instant::now();
    kept.refresh(&brain).unwrap();
    let built = started.elapsed();
    let (n, obligations) = kept.with(|m| {
        let m = m.unwrap();
        (m.items.len(), m.obligations.len())
    });
    let busiest = kept.with(|m| {
        let m = m.unwrap();
        let mut by: std::collections::BTreeMap<String, usize> = Default::default();
        for t in m.trunks.in_order() {
            if let Some(c) = &t.conversation {
                *by.entry(c.clone()).or_default() += 1;
            }
        }
        by.into_iter().max_by_key(|(_, n)| *n).map(|(c, _)| c).unwrap_or_default()
    });
    let asked = std::time::Instant::now();
    let got = mentis_server::handlers::work::work_json(&brain, &kept, &dir, &format!("conversation={busiest}"));
    let answered = asked.elapsed();
    let again = std::time::Instant::now();
    kept.refresh(&brain).unwrap();
    let idle = again.elapsed();
    println!(
        "kept build: {n} items + {obligations} obligations in {built:?}; /api/work?conversation= \
         ({}) in {answered:?}; an update with nothing new in {idle:?}",
        got.map_or("forwarded".into(), |b| format!("{} bytes", b.len()))
    );
}

/// The server's projector, with the record "too slow" for the first item of its first `fails`
/// projections: that item comes back as a scope that ran past its limit (or, `permanent`, as words
/// of the item's own).
struct Flaky {
    inner: std::sync::Arc<KeptItems>,
    fails: std::sync::Mutex<u32>,
    permanent: bool,
    failed: std::sync::Mutex<Vec<String>>,
    ended: std::sync::atomic::AtomicUsize,
}

impl mentis_ops::current_work::items::Projector for Flaky {
    fn project(
        &self,
        scope: &mut dyn ReadScope,
        trunks: &[std::sync::Arc<mentis_ops::acts::Act>],
        now: f64,
        relations: &std::sync::Arc<mentis_ops::current_work::relations::Relations>,
    ) -> Result<Vec<mentis_ops::current_work::items::Projected>, mentis_ops::OpError> {
        let mut got = self.inner.project(scope, trunks, now, relations)?;
        let mut fails = self.fails.lock().unwrap();
        if *fails > 0 && !got.is_empty() {
            *fails -= 1;
            got[0].item = Err(if self.permanent {
                "a shape this can't word".to_owned()
            } else {
                RecordError::ScopeExpired.to_string()
            });
            got[0].due = None;
            self.failed.lock().unwrap().push(got[0].id.clone());
        }
        Ok(got)
    }
    fn thread_above(&self, scope: &mut dyn ReadScope, turn: &str) -> Result<Vec<String>, mentis_ops::OpError> {
        self.inner.thread_above(scope, turn)
    }
    fn root_of(&self, scope: &mut dyn ReadScope, id: &str) -> Result<String, mentis_ops::OpError> {
        self.inner.root_of(scope, id)
    }
    fn git_moved(&self, asked: &[std::sync::Arc<mentis_ops::current_work::items::Projected>]) -> Vec<String> {
        self.inner.git_moved(asked)
    }
    fn pass_ended(&self) {
        self.ended.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.inner.pass_ended()
    }
}

/// Cold startup stays bounded a scope-sized batch at a time, but those batches are one logical
/// projection pass. The shared placed reads are released only after the final batch, not hundreds
/// of times while a large Brain warms.
#[test]
fn a_cold_warm_keeps_one_projection_pass_across_bounded_batches() {
    let dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "kept-work-one-pass");
    let brain_dir = dir.to_string_lossy().into_owned();
    let state = dir.with_file_name("one-pass.pickle");
    let state = state.to_string_lossy().into_owned();
    assert_eq!(side(&["step", &brain_dir, &state, "31", "init"]).trim(), "true");
    for _ in 0..20 {
        assert_eq!(side(&["step", &brain_dir, &state, "31", "request"]).trim(), "true");
    }
    let brain = Brain::open(&dir).unwrap();
    let kept = CurrentWork::new();
    let projector = std::sync::Arc::new(Flaky {
        inner: KeptItems::new(dir.clone()),
        fails: std::sync::Mutex::new(0),
        permanent: false,
        failed: Default::default(),
        ended: std::sync::atomic::AtomicUsize::new(0),
    });
    kept.set_projector(projector.clone());
    kept.refresh_bounded(&brain).unwrap();
    let mut batches = 0;
    while kept.is_warming() {
        kept.refresh_bounded(&brain).unwrap();
        batches += 1;
        if kept.is_warming() {
            assert_eq!(projector.ended.load(std::sync::atomic::Ordering::Relaxed), 0);
        }
    }
    assert!(batches >= 2, "the fixture warmed in only {batches} batch(es)");
    assert_eq!(projector.ended.load(std::sync::atomic::Ordering::Relaxed), 1);
}

/// perf-reads (2026-12-07): AN ITEM THE RECORD WAS TOO SLOW FOR IS PROJECTED AGAIN. On a loaded
/// machine one projection that ran past its scope's limit was held as "Python words it" until a
/// write happened to reach it: every Brain-wide `/api/work` forwarded and every Operations board
/// was busy for as long as the server ran (the first start beside a compile, "busy for over 20
/// minutes at low CPU"). Now it is due again after a backoff and the next pass projects it; an
/// item that failed for its own reasons is not retried.
#[test]
fn an_item_the_record_was_too_slow_for_is_projected_again_and_answered() {
    let dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "kept-work-transient");
    let brain_dir = dir.to_string_lossy().into_owned();
    let state = dir.with_file_name("transient.pickle");
    assert_eq!(side(&["step", &brain_dir, &state.to_string_lossy(), "5", "init"]).trim(), "true");
    let brain = Brain::open(&dir).unwrap();
    for permanent in [false, true] {
        let kept = CurrentWork::new();
        let flaky = std::sync::Arc::new(Flaky {
            inner: KeptItems::new(dir.clone()),
            // a batch's expiry is read again alone once (`project_each`): the record too slow for both
            fails: std::sync::Mutex::new(if permanent { 1 } else { 2 }),
            permanent,
            failed: Default::default(),
            ended: std::sync::atomic::AtomicUsize::new(0),
        });
        kept.set_projector(flaky.clone());
        kept.refresh(&brain).unwrap();
        let failed = flaky.failed.lock().unwrap().clone();
        assert!(!failed.is_empty() && failed.iter().all(|id| *id == failed[0]), "one item failed: {failed:?}");
        // while it is held failed, the Brain-wide page is not worded here
        assert!(
            mentis_server::handlers::work::work_json(&brain, &kept, &dir, "").is_none(),
            "an item held failed is Python's"
        );
        let stats = kept.stats();
        assert_eq!(stats.retrying, usize::from(!permanent), "permanent={permanent}: {stats:?}");
        assert_eq!(stats.transient_failures, u64::from(!permanent));
        // nothing was written: the next pass, once the retry is due, projects it again
        kept.retries_overdue();
        kept.refresh(&brain).unwrap();
        let answered = mentis_server::handlers::work::work_json(&brain, &kept, &dir, "");
        if permanent {
            assert!(answered.is_none(), "an item's own failure stays Python's until a write reaches it");
        } else {
            answered.expect("projected again, the page is worded here");
            assert_eq!(kept.stats().retrying, 0);
        }
    }
}

/// perf-reads (2026-12-07): A DRAWER IS NOT HANDED TO PYTHON FOR THE MODEL BEING BEHIND. While
/// agents ran, the kept model often lagged the record by more than the 2 s a drawer waited, and
/// every such `/api/work/<id>` was forwarded (TEST: 139 at 3.3 s each). Now, where the model is
/// not current, the drawer reads the record as it stands -- the trunk and the pick-ups and carried
/// completions a fresh build would hold -- as Python's `work_overview.detail` does: the same words
/// as from a current model.
#[test]
fn a_drawer_with_the_model_behind_is_read_from_the_record_and_answered_the_same() {
    let dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "kept-work-drawer-live");
    let brain_dir = dir.to_string_lossy().into_owned();
    let state = dir.with_file_name("drawer.pickle");
    assert_eq!(side(&["step", &brain_dir, &state.to_string_lossy(), "9", "init"]).trim(), "true");
    let runtime_file = dir.with_file_name("runtime.json");
    side(&["runtime", &brain_dir, &runtime_file.to_string_lossy()]);
    let kept = kept_model(&dir, Some(runtime_file.as_path()));
    let brain = Brain::open(&dir).unwrap();
    kept.refresh(&brain).unwrap();
    assert!(kept.observes());
    let ids: Vec<String> = kept.with(|m| m.unwrap().trunks.ids());
    let current: Vec<Option<String>> = ids
        .iter()
        .map(|id| mentis_server::handlers::work::detail_json(&brain, &kept, &dir, id, ""))
        .collect();
    assert!(current.iter().filter(|d| d.is_some()).count() > 3, "drawers worded from the model");
    // the keeper can no longer read: the model is not current for any read now
    let stuck = Stuck(std::sync::Arc::new(Brain::open(&dir).unwrap()));
    let mut compared = 0;
    for (id, from_model) in ids.iter().zip(&current) {
        let Some(from_model) = from_model else { continue };
        let live = mentis_server::handlers::work::detail_json(&stuck, &kept, &dir, id, "")
            .unwrap_or_else(|| panic!("{id}: with the model behind, the drawer was handed on"));
        assert_eq!(timeless(&live), timeless(from_model), "{id}");
        compared += 1;
    }
    assert!(compared > 3);
    assert!(kept.failed().is_some(), "the model was indeed not current");
    // not a trunk: still none, as Python's `detail` says None
    assert!(mentis_server::handlers::work::detail_json(&stuck, &kept, &dir, "opr-000000000000", "").is_none());
}
