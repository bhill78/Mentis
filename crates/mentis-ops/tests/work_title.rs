//! **Work titles are Python's.** `work_title` against `operational.work_overview`'s `_title` pieces:
//! the written shapes, and many strings drawn from the characters its patterns turn on.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::io::Write;
use std::process::Stdio;

use mentis_ops::work_title::title;
use serde_json::{Value, json};

const ORACLE: &str = r#"
import json, sys
from mentis.operational import work_overview as wo
out = []
for question, words, because in json.loads(sys.stdin.buffer.read().decode("utf-8")):
    line = (wo._plain_line(question) or wo._plain_line(wo._without_leading_mentions(words))
            or wo._plain_line(because))
    out.append(wo._clip(line, wo.TITLE_MAX))
print(json.dumps(out))
"#;

const WRITTEN: &[&str] = &[
    "",
    "   ",
    "plain words",
    "  several   spaces\tand a tab  ",
    "# A heading\nand more",
    "####### seven is no heading",
    "> quoted\n> more",
    "- [x] a ticked box",
    "- [ ] an open box",
    "12) numbered",
    "3. numbered too",
    "**bold** and __also__ and ~~struck~~",
    "*one* _two_ *three words here* snake_case_name a*b*c",
    "`code` ``two`` ```fence",
    "```\nfenced\n```",
    "![alt](a.png) [link](http://x) [[wiki]] [not a link]",
    "---\n***\nafter the rules",
    "@Caretaker I approve",
    "@Caretaker\nI approve",
    "@Caretaker, @Other: do it",
    "@Caretaker",
    "@Caretaker\n\n",
    "@ alone is words",
    "mail@example.com stays",
    "\r\nwindows\r\nlines",
    "an em\u{2014}dash and \u{201c}quotes\u{201d} \u{2026} *kept* \u{e9}",
    "\u{dc}n\u{ef}code *\u{e9}mphasis* here",
    "* a bullet that is long enough to be cut because it goes on and on past ninety characters, surely it does now",
    "exactly ninety characters long exactly ninety characters long exactly ninety characters 90",
    "ninety-one characters long exactly ninety characters long exactly ninety characters 91 xy",
    "a word then spaces up to the cut                                                        . then more words",
];

fn drawn() -> Vec<String> {
    const PIECES: &[&str] = &[
        " ", " ", " ", "a", "b", "word", "1", "9", ".", ")", "(", "[", "]", "!", "*", "*", "_",
        "_", "`", "`", "~", "~", "#", ">", "-", "+", ":", ",", "@", "x", "\n", "\r\n", "|", "=",
        "\u{e9}", "\u{2014}", "\u{2026}", "\u{201c}", "\u{a0}", "\u{2028}", "**", "__", "~~", "[[",
        "]]", "](", "- [ ] ",
    ];
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move |most: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % most as u64) as usize
    };
    (0..40_000)
        .map(|at| {
            let length = if at % 50 == 0 {
                60 + next(80)
            } else {
                next(24)
            };
            (0..length).map(|_| PIECES[next(PIECES.len())]).collect()
        })
        .collect()
}

#[test]
fn titles_are_python_s() {
    type Case = (Option<String>, String, Option<String>);
    let mut cases: Vec<Case> = Vec::new();
    for words in WRITTEN.iter().map(|w| (*w).to_owned()).chain(drawn()) {
        cases.push((None, words, None));
    }
    for words in WRITTEN {
        let said = Some((*words).to_owned());
        cases.push((said.clone(), "the post".into(), Some("why".into())));
        cases.push((None, "@only".into(), said.clone()));
        cases.push((Some("---".into()), "***".into(), said));
    }
    let asked: Vec<Value> = cases.iter().map(|(q, w, b)| json!([q, w, b])).collect();
    let mut child = support::python()
        .arg("-c")
        .arg(ORACLE)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Python starts");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(serde_json::to_string(&asked).unwrap().as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let said: Vec<Option<String>> = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(said.len(), cases.len());
    let mut left = 0;
    for ((question, words, because), expected) in cases.iter().zip(said) {
        match title(question.as_deref(), words, because.as_deref()) {
            Some(got) => assert_eq!(got, expected, "{question:?} {words:?} {because:?}"),
            None => left += 1,
        }
    }
    // Only a character this can't class beside a mark is Python's: none of these is.
    assert_eq!(left, 0, "of {}", cases.len());
}
