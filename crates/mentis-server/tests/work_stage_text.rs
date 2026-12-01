//! `work_stage::is_review` and `work_stage::verdict_of` against `operational/stage.py`'s own, on
//! generated text: every word and mark their patterns read, in every case, beside spaces, line ends,
//! punctuation, dashes and characters outside ASCII.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::io::Write;
use std::process::Stdio;

use mentis_server::work_stage::{is_review, verdict_of};
use serde_json::{Value as Json, json};

const SIDE: &str = r#"
import json, sys
from mentis.operational import stage
out = []
for brief, because, persona in json.loads(sys.stdin.read()):
    out.append([stage.is_review(brief, because, persona), stage.verdict_of(brief)])
print(json.dumps(out))
"#;

const PIECES: &[&str] = &[
    "review", "Review", "REVIEWER", "re-review", "Rereview", "independent", "independently",
    "check", "please", "Now", "then", "next", "do", "a", "an", "the", "code", "second", "final",
    "fresh", "full", "@Ada", "@Bo,", ":", ",", " ", "  ", "\t", "\n", "\r\n", "**", "_", "`", "#",
    ">", "verdict", "Verdict", "overall", "is", "-", "\u{2013}", "\u{2014}", "pass", "PASSED",
    "passing", "block", "blocked", "blocking", "fail", "fails", "failed", "incomplete",
    "could", "couldn't", "couldnt", "not", "n't", "run", "complete", "finish", "unable", "to",
    ".", "!", "x", "é", "1", "reviewed", "check.", "(", ")",
];

fn generated(n: usize) -> Vec<String> {
    let mut state: u64 = 0x2545f4914f6cdd1d;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize
    };
    (0..n)
        .map(|_| {
            let len = 1 + next() % 9;
            let mut s = String::new();
            for k in 0..len {
                if k > 0 && next() % 3 != 0 {
                    s.push(' ');
                }
                s.push_str(PIECES[next() % PIECES.len()]);
            }
            s
        })
        .collect()
}

#[test]
fn review_and_verdict_words_are_read_as_python_reads_them() {
    let mut cases: Vec<(Option<String>, Option<String>, Option<String>)> = Vec::new();
    let texts = generated(5000);
    for (i, t) in texts.iter().enumerate() {
        let because = if i % 4 == 0 { Some(texts[(i * 7) % texts.len()].clone()) } else { None };
        let persona = match i % 9 {
            0 => Some("Code Reviewer".to_owned()),
            1 => Some("Builder".to_owned()),
            _ => None,
        };
        cases.push((Some(t.clone()), because, persona));
    }
    for fixed in [
        "Review the change",
        "@Caretaker, please re-review PR 7",
        "Independent check of the deploy",
        "PASS",
        "Verdict: block - two problems",
        "**Final verdict is pass**",
        "could not run the tests",
        "Review incomplete: no access",
        "First line\nsecond\nthird\nVerdict - fail",
        "",
    ] {
        cases.push((Some(fixed.to_owned()), None, None));
    }
    cases.push((None, None, None));
    let mut child = support::python()
        .arg("-c")
        .arg(SIDE)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Python starts");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(serde_json::to_string(&cases).unwrap().as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    let python: Vec<Json> = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(python.len(), cases.len());
    let mut reviews = 0;
    let mut verdicts = 0;
    for ((brief, because, persona), said) in cases.iter().zip(python) {
        let rust = json!([
            is_review(brief.as_deref(), because.as_deref(), persona.as_deref()),
            verdict_of(brief.as_deref())
        ]);
        reviews += usize::from(rust[0] == json!(true));
        verdicts += usize::from(!rust[1].is_null());
        assert_eq!(rust, said, "{brief:?} / {because:?} / {persona:?}");
    }
    assert!(reviews > 200 && verdicts > 200, "{reviews} reviews, {verdicts} verdicts");
}
