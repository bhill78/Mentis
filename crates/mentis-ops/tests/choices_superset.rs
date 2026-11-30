//! `render_report::could_hold_a_choice` against `mentis.conversation.choices.find` itself: the
//! native reading must be true of every text Python finds a choice in, because what it says
//! false of is answered without Python (`respond`, `check_rendering`). It may be true of more.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use mentis_ops::render_report::could_hold_a_choice;

const FIND: &str = r#"
import json, sys
from mentis.conversation import choices
texts = json.loads(sys.stdin.buffer.read().decode("utf-8"))
sys.stdout.write(json.dumps([len(choices.find(t)) for t in texts]))
"#;

fn python_finds(texts: &[String]) -> Vec<usize> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = support::python()
        .arg("-c")
        .arg(FIND)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(serde_json::to_string(texts).unwrap().as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    serde_json::from_slice(&done.stdout).unwrap()
}

/// Every combination of a lead-in, a gap, a list and what follows it.
fn texts() -> Vec<String> {
    let leads = [
        "", "Done:", "Here is what changed.", "Please choose:", "Pick one of these", "PICK ONE",
        "I picked these:", "Which one should it be?", "Which of these?", "Options:", "Option: both",
        "Would you like", "Would  you\trather", "Do you want one of", "do\u{a0}you\u{a0}want",
        "Let me know which", "let me know whether to", "Your call", "It is your  call:",
        "Should I do this or that?", "Should we proceed.", "Shall I", "shall we go on",
        "I need you to say", "Either this or that", "either way it works", "Decide:",
        "I decided on these", "We selected", "Select", "The preferred ones", "I prefer",
        "Wh\u{131}ch one?", "\u{212a}indly pic\u{212a} one", "\u{17f}hould I go on?",
        "WH\u{130}CH of these", "which", "  which would you take", "A question: which do you want?",
        "> Which one?", "**Which one?**", "- Which one?", "1. Pick one", "```", "```checklist",
    ];
    let gaps = ["\n", "\n\n", "\n\n\n", "\nsome words between\n", "\n\nwords\n\n"];
    let lists = [
        "- a\n- b", "* a\n* b\n* c", "+ a\n+ b", "1. a\n2. b", "1) a\n2) b", "10. a\n11. b",
        "- [ ] a\n- [x] b", "- A) first\n- B) second", "- (a) first\n- (b) second",
        "1. Option 1: this\n2. Option 2: that", "- **Option A** this\n- **Option B** that",
        "- __a.__ this\n- __b.__ that", "- a: this\n- b: that", "A) first\nB) second",
        "- a", "-a\n-b", "    - a\n    - b", "   - a\n   - b", "- a\n\n- b", "- a\nwords\n- b",
        "\u{663}. a\n\u{664}. b", "- H) eight\n- I) nine", "- h. eight\n- g. seven",
        "- option three\n- option 4", "- OPTION A\n- Option b", "- \u{130}) a\n- b) c",
        "```checklist title=\"Pick one\"\n- [ ] a\n- [ ] b\n```",
        "```checklist\n- [ ] a\n- [ ] b\n```", "```checklist title=Tasks\n- a\n- b\n```",
        "```\n- a\n- b\n```", "~~~text\nWhich one?\n- a\n- b\n~~~",
    ];
    let trails = [
        "", "\nWhich should I do?", "\n\nWhich?", "\n\n\nWhich one?", "\nwhich of these is right",
        "\nThat is all.", "\n\nLet me know which.", "\nWhich one?\nmore words", "\n\nWH\u{130}CH?",
        "\n- c\n\nWhich?", "\nPick one.", "\n```\nWhich?",
    ];
    let mut out = Vec::new();
    for lead in leads {
        for gap in gaps {
            for list in lists {
                for trail in trails {
                    out.push(format!("{lead}{gap}{list}{trail}"));
                }
            }
        }
    }
    // Two lists, the second asked for by what stands between them.
    for list in lists {
        out.push(format!("- done one\n- done two\n\nNow pick:\n\n{list}"));
        out.push(format!("{list}\n\nwords\n\n{list}\nWhich?"));
    }
    out
}

#[test]
fn what_python_finds_a_choice_in_the_native_reading_never_says_holds_none() {
    let texts = texts();
    let found = python_finds(&texts);
    assert_eq!(found.len(), texts.len());
    let (mut python, mut native) = (0, 0);
    for (text, found) in texts.iter().zip(&found) {
        let could = could_hold_a_choice(text);
        python += usize::from(*found > 0);
        native += usize::from(could);
        assert!(
            could || *found == 0,
            "Python finds a choice the native reading says is none: {text:?}"
        );
    }
    println!("{} texts: Python finds a choice in {python}, the native reading in {native}", texts.len());
    assert!(python > 1_000, "the texts hold choices to find: {python}");
    // It is still a reading worth having. These texts are built from the words that ask, so
    // most of them are Python's to read; what a run really writes is the next test's.
    let none = texts.len() - python;
    let cleared = texts.len() - native;
    assert!(cleared * 5 > none, "the native reading clears {cleared} of {none} texts with no choice");
}

const LEAVE: &str = r#"
import json, sys
from mentis.web import prose_decisions
texts = json.loads(sys.stdin.buffer.read().decode("utf-8"))
sys.stdout.write(json.dumps([int(prose_decisions.leave_asked(t) is not None) for t in texts]))
"#;

/// The question a reply ends on, asking leave: what Python finds, the native reading never
/// says is none.
#[test]
fn a_reply_python_reads_as_ending_on_a_question_of_leave_is_never_said_to_end_on_none() {
    use std::io::Write;
    use std::process::Stdio;
    let starts = [
        "Should I", "should  i", "SHOULD I", "Shall I", "Do you want me to", "Want me to",
        "want\tme to", "Would you like me to", "OK to", "Okay to", "ok to", "Is it OK if I",
        "is it okay to", "Is it ok  to", "\u{17f}hould I", "\u{17f}hall \u{131}", "O\u{212a} to",
        "WANT ME TO", "Should we", "Can I", "May I", "Is it fine to", "Which one do", "I will",
    ];
    let rests = [
        " merge it now?", " merge it now", " go?", " x?", " merge it now?  \n", " merge it? Yes.",
        " merge\nit now?", " merge it now?\n\n- a\n- b", " merge? Or wait?", "?",
        " do the thing that was asked and then also the other thing?",
    ];
    let befores = [
        "", "All set. ", "All set.\n", "All set.\n\n", "Done:\n\n- a\n- b\n\n", "One thing: ",
        "Ready! ", "Ready? ", "- ", "> ", "```\n", "| a |\n", "It is built and ",
    ];
    let mut texts = Vec::new();
    for before in befores {
        for start in starts {
            for rest in rests {
                texts.push(format!("{before}{start}{rest}"));
            }
        }
    }
    let mut child = support::python()
        .arg("-c")
        .arg(LEAVE)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(serde_json::to_string(&texts).unwrap().as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    let found: Vec<usize> = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(found.len(), texts.len());
    let mut python = 0;
    for (text, found) in texts.iter().zip(&found) {
        python += found;
        assert!(
            mentis_ops::render_report::could_end_asking_leave(text) || *found == 0,
            "Python reads a question of leave the native reading says is none: {text:?}"
        );
    }
    println!("{} texts: Python reads a question of leave in {python}", texts.len());
    assert!(python > 300, "the texts hold questions to find: {python}");
    for plain in ["Done.", "All built and pushed.\n\n- a\n- b", "Is this right?", "What next?"] {
        assert!(!mentis_ops::render_report::could_end_asking_leave(plain), "{plain:?}");
    }
}

/// Replies as runs write them, each a list and none a choice: answered without Python.
#[test]
fn a_reply_that_lists_what_was_done_holds_no_choice() {
    let replies = [
        "Done. Summary:\n\n- rebuilt the cache\n- ran the suite (212 passed)\n- pushed `main`\n\nNothing else is pending.",
        "## What changed\n\n1. The writer takes one job at a time.\n2. The key is stored with the answer.\n\n## Evidence\n\n- commit abc123\n- `cargo test` green",
        "Findings:\n* the index was cold\n* the build is slow on CI\n\nI fixed the first; the second is recorded as discovered work.",
        "Steps taken:\n\n1) read the brief\n2) wrote the patch\n3) verified it\n",
    ];
    let texts: Vec<String> = replies.iter().map(|r| (*r).to_owned()).collect();
    for (text, found) in texts.iter().zip(python_finds(&texts)) {
        assert_eq!(found, 0, "Python finds no choice in {text:?}");
        assert!(!could_hold_a_choice(text), "nor does the native reading: {text:?}");
    }
}
