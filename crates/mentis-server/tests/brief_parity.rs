//! **`brief` byte for byte against Python, or forwarded.** `support/brief_side.py` seeds the
//! composer's Brain with work in every state, asks `Surface.brief` through the door's own reading
//! of the arguments and the grant, and the same asks are answered here by `brief_op` from the kept
//! current work. On the seeded Brain nothing may forward but the arguments Python would coerce.
//!
//! The second test asks a real Brain's busiest Conversations, read only (`MENTIS_PLAN_BRAIN`,
//! devbox only), and reports what it answered, forwarded and how long each took.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mentis_ops::current_work::CurrentWork;
use mentis_record::{
    Brain, BrainOpener, Flow, Param, Position, ReadClass, ReadScope, RecordError, RecordReader, Row,
    Value as Cell,
};
use mentis_server::brief_op::{self, Asker};
use mentis_server::work_items::{KeptItems, Observed};
use mentis_server::worker_reads::Read;
use serde_json::Value;

fn side(args: &[&str]) -> Value {
    let done = support::python()
        .arg(support::repo_root().join("crates/mentis-server/tests/support/brief_side.py"))
        .args(args)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "Python failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    let out = String::from_utf8(done.stdout).expect("Python's output is UTF-8");
    let last = out
        .lines()
        .rev()
        .find(|line| line.starts_with('{'))
        .expect("Python prints its asks");
    serde_json::from_str(last).unwrap()
}

/// The kept work as a server whose MARS holds nothing observes it.
fn kept(root: &Path) -> Arc<CurrentWork> {
    let kept = CurrentWork::new();
    kept.set_projector(KeptItems::observing(
        root.to_path_buf(),
        Arc::new(Observed::none),
    ));
    kept
}

fn asker(grant: &Value) -> Asker {
    let said = |field: &str| grant[field].as_str().map(str::to_owned);
    Asker {
        participant: said("participant"),
        conversation: said("conversation"),
        expectation: said("expectation"),
    }
}

/// Where two answers first differ, with what surrounds it.
fn differ(got: &str, expected: &str) -> String {
    let at = got
        .chars()
        .zip(expected.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let around = |text: &str| -> String {
        text.chars().skip(at.saturating_sub(120)).take(320).collect()
    };
    format!(
        "at character {at}:\n    rust:   {}\n    python: {}",
        around(got),
        around(expected)
    )
}

struct Outcome {
    answered: usize,
    forwarded: Vec<String>,
    failures: Vec<String>,
    slowest: Duration,
    /// Each ask's time, with the model brought up first as the keeper would hold it.
    took: Vec<(Duration, Duration, String)>,
}

fn compare(root: &Path, asks: &[Value]) -> Outcome {
    let record = Brain::open(root).unwrap();
    let kept = kept(root);
    // The first build is the keeper's, not a request's.
    kept.refresh(&record).unwrap();
    let mut out = Outcome {
        answered: 0,
        forwarded: Vec::new(),
        failures: Vec::new(),
        slowest: Duration::ZERO,
        took: Vec::new(),
    };
    for ask in asks {
        let args = ask["args"].as_object().unwrap();
        let asked = format!("{} as {}", ask["args"], ask["grant"]);
        let started = Instant::now();
        kept.refresh(&record).unwrap();
        let refreshed = started.elapsed();
        let started = Instant::now();
        let got = brief_op::read_brief(args, &record, &kept, root, &asker(&ask["grant"]));
        let took = started.elapsed();
        out.slowest = out.slowest.max(took);
        out.took.push((took, refreshed, asked.clone()));
        match (got, ask["answer"].as_str()) {
            (Read::Body(body), Some(expected)) => {
                out.answered += 1;
                let body = String::from_utf8(body).unwrap();
                if body != expected {
                    out.failures
                        .push(format!("{asked}\n  {}", differ(&body, expected)));
                }
            }
            (Read::Body(body), None) => out.failures.push(format!(
                "{asked}\n  Python raises {} and Rust answers {}",
                ask["raises"],
                String::from_utf8_lossy(&body)
                    .chars()
                    .take(300)
                    .collect::<String>()
            )),
            (other, _) => {
                let why = brief_op::answered(args, &record, &kept, root, &asker(&ask["grant"]))
                    .err()
                    .map_or_else(String::new, |why| why.to_string());
                out.forwarded.push(format!("{asked}: {other:?} {why}"));
            }
        }
    }
    out
}

fn report(what: &str, out: &Outcome) {
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for line in &out.forwarded {
        let why = line.rsplit(": ").next().unwrap_or("");
        *kinds.entry(why).or_default() += 1;
    }
    eprintln!(
        "{what}: {} answered, {} forwarded {kinds:?}, {} differ, slowest {:?}",
        out.answered,
        out.forwarded.len(),
        out.failures.len(),
        out.slowest
    );
    let mut took = out.took.clone();
    took.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (took, refreshed, asked) in took.iter().take(5) {
        eprintln!("  slow {took:?} (model brought up in {refreshed:?}): {asked}");
    }
    for line in out.forwarded.iter().take(40) {
        eprintln!("  forwarded {line}");
    }
    for failure in out.failures.iter().take(12) {
        eprintln!("DIFFERS {failure}");
    }
}

#[test]
fn every_brief_answers_as_python_answers_it() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("brief-parity");
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    let oracle = side(&["seed", root.to_str().unwrap()]);
    let asks = oracle["asks"].as_array().unwrap();
    assert!(asks.len() >= 180, "the oracle lost asks: {}", asks.len());
    let out = compare(&root, asks);
    report("seeded briefs", &out);
    assert!(out.failures.is_empty(), "{} differ", out.failures.len());
    // What may forward: arguments Python coerces, and the composer oracle's Conversation whose
    // placements declare a delivery that is not text (`condensed-odd`, delivery-fix F4): the brief
    // does not read that shape natively and forwards it whole, never answering it short.
    let coerced = |line: &String| {
        ["\"conversation\":5", "\"follow_up\":", "brief foundation has a non-text delivery"]
            .iter()
            .any(|odd| line.contains(odd))
    };
    let unexpected: Vec<&String> = out.forwarded.iter().filter(|line| !coerced(line)).collect();
    assert!(unexpected.is_empty(), "forwarded: {unexpected:#?}");
    // Among what compared equal, a brief whose Participants are those who take part by
    // `artifacts.participation`'s rule: the poster and the addressed, not a deleted post's two.
    fn listed(value: &Value, into: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, inner) in map {
                    if key == "participants"
                        && let Value::Array(rows) = inner
                    {
                        into.extend(
                            rows.iter()
                                .filter_map(|r| r["alias"].as_str().map(str::to_owned)),
                        );
                    }
                    listed(inner, into);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| listed(item, into)),
            _ => {}
        }
    }
    let taking = asks
        .iter()
        .filter_map(|ask| ask["answer"].as_str())
        .filter_map(|answer| serde_json::from_str::<Value>(answer).ok())
        .map(|answer| {
            let mut aliases = Vec::new();
            listed(&answer, &mut aliases);
            aliases
        })
        .find(|aliases| aliases.iter().any(|a| a == "@tp-poster"))
        .expect("no brief listed a Participant that only posted");
    assert!(taking.iter().any(|a| a == "@tp-named"), "{taking:?}");
    assert!(!taking.iter().any(|a| a == "@tp-gone" || a == "@tp-away"), "{taking:?}");
}

/// A scope that counts what one statement hands back.
struct Counted {
    inner: Box<dyn ReadScope>,
    runs: (u64, u64),
}

impl ReadScope for Counted {
    fn position(&self) -> Position {
        self.inner.position()
    }

    fn query(
        &mut self,
        sql: &'static str,
        params: &[Param<'_>],
        each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
    ) -> Result<(), RecordError> {
        let counts = sql.contains("'execution-started'");
        let runs = &mut self.runs;
        self.inner.query(sql, params, &mut |row| {
            if counts {
                runs.0 += 1;
                for column in 0..row.column_count() {
                    if let Cell::Text(held) = row.value(column)? {
                        runs.1 += held.len() as u64;
                    }
                }
            }
            each(row)
        })
    }

    fn statements(&self) -> u32 {
        self.inner.statements()
    }
}

/// The foundation asks each participant's latest run here and reads no other: what that read
/// hands back is the same after ten times the runs, each told 20 KB.
#[test]
fn the_participants_runs_cost_the_latest_of_each_however_many_there_were() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("brief-runs");
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    side(&["seed", root.to_str().unwrap()]);
    let read = |count: &str| {
        let home = side(&["more", root.to_str().unwrap(), count]);
        let record = Brain::open(&root).unwrap();
        let mut scope = Counted {
            inner: record.read_scope(ReadClass::Agent).unwrap(),
            runs: (0, 0),
        };
        mentis_ops::brief::foundation_in(&mut scope, home["conversation"].as_str().unwrap(), "brain")
            .unwrap();
        scope.runs
    };
    let few = read("4");
    let many = read("40");
    assert!(few.0 > 0 && few.1 > 20_000, "no run was read: {few:?}");
    assert_eq!(many, few, "rows and bytes grew with the runs");
}

#[test]
fn a_real_brains_briefs_answer_as_python_answers_them() {
    let Some(root) = std::env::var_os("MENTIS_PLAN_BRAIN").map(PathBuf::from) else {
        eprintln!("MENTIS_PLAN_BRAIN is not set: no real Brain to ask");
        return;
    };
    let oracle = side(&["real", root.to_str().unwrap(), "6"]);
    let asks = oracle["asks"].as_array().unwrap();
    assert!(!asks.is_empty(), "a real Brain with work");
    let out = compare(&root, asks);
    report("a real Brain's briefs", &out);
    assert!(out.failures.is_empty(), "{} differ", out.failures.len());
    assert!(out.answered > 0, "none answered");
}
