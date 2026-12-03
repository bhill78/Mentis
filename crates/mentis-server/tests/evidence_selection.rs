//! **Bounded evidence and comparable recorded work, as Python answers them** (evidsel,
//! LEARNING-FROM-WORK recommendations 5 and 6 as the owner authorized them 2026-12-03).
//! `support/evidence_selection_side.py` seeds a Brain and says what `mentis.evidence` answers:
//! the paged/scoped report's bytes, the comparable-work profile and tallies a dispatch reads,
//! and `prefer` over 400 generated cases. Rust reads the same Brain and must say the same.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_ops::ReadClass;
use mentis_ops::evidence::{self, ModelEvidenceArgs, Tally};
use mentis_record::pyjson::Py;
use mentis_record::{Brain, BrainOpener, RecordReader};
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn side(args: &[&str]) -> Value {
    let python =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let made = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/evidence_selection_side.py"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    serde_json::from_slice(&made.stdout).unwrap()
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

fn tally_of(v: &Value) -> Tally {
    Tally {
        runtime: text(&v["runtime"]),
        model: text(&v["model"]),
        attempts: v["attempts"].as_u64().unwrap(),
        verified: v["verified"].as_u64().unwrap(),
        rejected: v["rejected"].as_u64().unwrap(),
        corrected: v["corrected"].as_u64().unwrap(),
        cost: v["cost"].as_f64().unwrap(),
        cost_reported: v["cost_reported"].as_u64().unwrap(),
        currency: text(&v["currency"]),
        evidence: v["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e.as_str().unwrap().to_owned())
            .collect(),
    }
}

fn json_of(py: &Py) -> Value {
    serde_json::from_str(&py.dumps()).unwrap()
}

#[test]
fn evidence_pages_and_comparable_work_read_as_python_reads_them() {
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let seed = tmp.join(format!("evidence-selection-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&seed);
    let said = side(&["seed", seed.to_str().unwrap()]);
    let record = Brain::open(&seed).unwrap();
    let mut scope = record.read_scope(ReadClass::Agent).unwrap();

    // The bounded, scoped report: Python's bytes, page for page.
    let reports = said["reports"].as_object().unwrap();
    assert!(reports.len() >= 10);
    for (query, want) in reports {
        let pairs: Vec<(&str, &str)> = query
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| p.split_once('=').unwrap())
            .collect();
        let one = |name: &str| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| *v);
        let paging = evidence::asked(
            one("limit"),
            one("cursor"),
            one("since"),
            one("until"),
            one("requires"),
        )
        .unwrap();
        let args = ModelEvidenceArgs {
            runtime: one("runtime").map(str::to_owned),
            model: one("model").map(str::to_owned),
            expectation: one("expectation").map(str::to_owned),
            persona: one("persona").map(str::to_owned),
            workflow: one("workflow").map(str::to_owned),
            discipline: one("discipline").map(str::to_owned),
            paging,
        };
        let got = evidence::report_scoped(scope.as_mut(), &args).unwrap().dumps();
        assert_eq!(&got, want.as_str().unwrap(), "report {query:?}");
    }

    // D4 natively: an independent review's block is the latest attempt's substantive failure.
    let blocked = said["blocked"].as_str().unwrap();
    let failed = evidence::substantive_failure(scope.as_mut(), blocked)
        .unwrap()
        .expect("a review block is a substantive failure");
    assert_eq!(failed.started.as_deref(), said["blocked_failure"].as_str());

    // What a dispatch of `mine` reads of comparable recorded work.
    let mine = said["mine"].as_str().unwrap();
    let profile = evidence::work_profile(scope.as_mut(), mine)
        .unwrap()
        .expect("a profile");
    assert_eq!(json_of(&profile.to_py()), said["profile"]);
    let tallies = evidence::comparable(scope.as_mut(), &profile, Some(mine)).unwrap();
    let want: Vec<Tally> = said["tallies"]
        .as_array()
        .unwrap()
        .iter()
        .map(tally_of)
        .collect();
    assert_eq!(tallies, want);
    assert_eq!(
        tallies.len(),
        3,
        "claude m-a, codex m-b and kimi m-c; the rest is not comparable"
    );

    // `prefer`, over generated cases: the same places kept, the same words.
    let cases = said["cases"].as_array().unwrap();
    let mut deferring = 0;
    for case in cases {
        let places: Vec<(String, String, Option<String>)> = case["places"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p[0].as_str().unwrap().to_owned(),
                    p[1].as_str().unwrap().to_owned(),
                    text(&p[2]),
                )
            })
            .collect();
        let ts: Vec<Tally> = case["tallies"]
            .as_array()
            .unwrap()
            .iter()
            .map(tally_of)
            .collect();
        let got = evidence::prefer(&places, &ts);
        let want = &case["said"];
        assert_eq!(json_of(&got.places_py()), want["places"], "places {case}");
        assert_eq!(json_of(&got.deferred_py()), want["deferred"], "deferred {case}");
        assert_eq!(got.said, want["said"].as_str().unwrap(), "said {case}");
        deferring += usize::from(!got.deferred.is_empty());
        assert!(got.deferred.len() < places.len().max(1), "never every place");
    }
    assert!(deferring > 0, "some generated case defers");
    let _ = std::fs::remove_dir_all(&seed);
}

#[test]
fn bad_asks_are_refused_in_python_s_words() {
    for (args, words) in [
        ((Some("0"), None, None, None), "limit is a whole number from 1 to 100"),
        ((Some("101"), None, None, None), "limit is a whole number from 1 to 100"),
        ((Some("x"), None, None, None), "limit is a whole number from 1 to 100"),
        ((None, Some("-1"), None, None), "cursor is not one this report gave"),
        ((None, Some("99999999999999999999"), None, None), "cursor is not one this report gave"),
        ((None, None, Some("1e9"), None), "since is seconds since the epoch"),
        ((None, None, None, Some("1.")), "until is seconds since the epoch"),
        ((None, None, None, Some(" 1")), "until is seconds since the epoch"),
    ] {
        let (limit, cursor, since, until) = args;
        assert_eq!(
            evidence::asked(limit, cursor, since, until, None),
            Err(words.to_owned())
        );
    }
    let got = evidence::asked(Some("7"), Some("12"), Some("1.5"), Some("3"), Some(" b,a,,b ")).unwrap();
    assert_eq!(got.limit, Some(7));
    assert_eq!(got.cursor, Some(12));
    assert_eq!(got.since, Some(1.5));
    assert_eq!(got.until, Some(3.0));
    assert_eq!(got.requires, Some(vec!["a".to_owned(), "b".to_owned()]));
}
