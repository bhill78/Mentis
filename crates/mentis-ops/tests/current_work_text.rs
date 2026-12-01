//! `mentis_ops::current_work::text` against `operational/work_overview.py`'s own `_plain_line`,
//! `_sentences`, `_without_leading_mentions` and `_clip`, on generated Markdown-ish text: every
//! marker those patterns read, beside letters, digits, spaces, line ends of every kind and a few
//! characters outside ASCII (a word character, a space and a digit Python's tables decide).

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::io::Write;
use std::process::Stdio;

use mentis_ops::current_work::text::{clip, plain_line, sentences, without_leading_mentions};
use serde_json::{Value as Json, json};

const SIDE: &str = r#"
import json, sys
from mentis.operational import work_overview as wo
out = []
for s in json.loads(sys.stdin.read()):
    out.append([wo._plain_line(s), wo._sentences(s), wo._sentences(s, 160),
                wo._without_leading_mentions(s), wo._clip(s, 9),
                wo._plain_line(wo._without_leading_mentions(s))])
print(json.dumps(out))
"#;

const PIECES: &[&str] = &[
    "a", "b", "Fix", "the", "x", "_", "__", "*", "**", "***", "`", "``", "~", "~~", "[", "]", "(",
    ")", "!", "[[", "]]", "#", "##", "#######", ">", "-", "+", "1", "12", ".", ")", " ", "  ",
    "\t", "\n", "\r\n", "\r", "\u{b}", "\u{85}", "\u{2028}", "@", "@Care-taker", ",", ":", "?",
    ". ", "! ", "? ", "[ ]", "[x]", "é", "\u{3000}", "\u{663}", "=", "|", "snake_case", "http://e",
];

fn generated(n: usize) -> Vec<String> {
    let mut state: u64 = 0x9e3779b97f4a7c15;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize
    };
    (0..n)
        .map(|_| {
            let len = 1 + next() % 14;
            (0..len).map(|_| PIECES[next() % PIECES.len()]).collect()
        })
        .collect()
}

#[test]
fn every_title_and_summary_helper_says_what_pythons_says() {
    let mut cases = generated(4000);
    cases.extend(
        [
            "## **Fix** the `build` [now](http://x)",
            "@Caretaker\n\nPlease *do* this. Then that! And more?",
            "- [ ] _do_ it\n2) then ***that***",
            "![img](a.png) and [[Wiki page]] ~~gone~~",
            "````",
            "a_b_c *d* e*f*g",
            "",
        ]
        .map(String::from),
    );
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
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let python: Vec<Json> = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(python.len(), cases.len());
    for (case, said) in cases.iter().zip(python) {
        let mentions = without_leading_mentions(case);
        let rust = json!([
            plain_line(Some(case)),
            sentences(Some(case), 280),
            sentences(Some(case), 160),
            mentions,
            clip(Some(case), 9),
            plain_line(Some(&mentions)),
        ]);
        assert_eq!(rust, said, "{case:?}");
    }
}
