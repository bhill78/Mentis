//! The kept current work's items (`mentis_ops::current_work` with `work_items::KeptItems`):
//! brought up from the record's tail after every transition work goes through, in a randomized
//! order, they are item for item, obligation for obligation and trunk for trunk what a fresh build
//! of the record then holds, with no rebuild; and at the end every item is byte for byte Python's
//! `work_overview.project`.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use mentis_ops::current_work::CurrentWork;
use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};
use mentis_server::work_items::KeptItems;
use serde_json::Value as Json;

const TRANSITIONS: [&str; 30] = [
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
/// forwards. Returns (whether an owner-replied item was shown, how many answers were compared).
fn op_is_pythons(
    dir: &std::path::Path,
    kept: &CurrentWork,
    runtime: Option<&std::path::Path>,
    why: &str,
) -> (bool, usize) {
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
        let (cid, limit) = key.split_once('|').unwrap();
        let mut args = serde_json::Map::new();
        if !cid.is_empty() {
            args.insert("conversation".into(), Json::from(cid));
        }
        if !limit.is_empty() {
            args.insert("limit".into(), Json::from(limit.parse::<i64>().unwrap()));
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
    (replied, compared)
}

fn run(seed: u64, observed: bool) {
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
        if n % 5 == 0 {
            let (replied, n) = op_is_pythons(&dir, &kept, runtime, &format!("step {n} {name}"));
            answered += n;
            saw_replied |= replied;
        }
    }
    let (replied, last) = op_is_pythons(&dir, &kept, runtime, "last");
    answered += last;
    saw_replied |= replied;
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
}

#[test]
fn kept_items_are_a_fresh_build_after_every_transition_and_pythons() {
    run(5, false);
}

#[test]
fn kept_items_follow_what_is_observed_of_runs_and_answer_as_python() {
    run(9, true);
}
