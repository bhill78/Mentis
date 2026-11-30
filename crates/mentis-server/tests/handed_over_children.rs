//! What makes a start handed over to the native owner necessary child work while it drains
//! (`mars::drain::handed_over_children`), against `dispatch._necessary_while_draining` over one
//! seeded Brain: the owner's requests, agents' requests under them, and ids that are no request.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::write::{Writer, WriterConfig};
use serde_json::Value;

const ORACLE: &str = r#"
import json, sys, types
from mentis.api import brain, create_corpus
from mentis.web.dispatch import _necessary_while_draining
corpus = create_corpus(sys.argv[1])
cv = brain(corpus).conversations
owner = cv.create_participant("@Owner", about="the owner")
coach = cv.create_participant("@Coach")
builder = cv.create_participant("@Builder")
c = cv.open_conversation("Drain", attributed_to=owner)
def ask(by, words, under=None):
    turn = cv.say(c, by, [{"type": "text", "text": words}])
    return cv.expect(turn, of=coach, kind="result", by=by, caused_by=under)
root = ask(owner, "the work")
child = ask(coach, "a piece", root)
grandchild = ask(builder, "a piece of the piece", child)
asked_again = ask(owner, "the owner, close to running work", child)
below = ask(coach, "under that", asked_again)
alone = ask(coach, "an agent's own, under nothing")
st = types.SimpleNamespace(cv=cv)
ids = [root, child, grandchild, asked_again, below, alone, c, "opr-ffffffffffff"]
got = [[i, list(_necessary_while_draining(st, {"expectation": i})[0])] for i in ids]
corpus.close()
print(json.dumps(got))
"#;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

#[test]
fn a_handed_over_start_is_child_work_of_what_python_says() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("handed-over-children-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let python =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let done = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .args(["-c", ORACLE])
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let said: Vec<(String, Vec<String>)> =
        serde_json::from_slice::<Value>(&done.stdout)
            .and_then(serde_json::from_value)
            .unwrap();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    for (expectation, python) in &said {
        assert_eq!(
            &mentis_server::mars::drain::handed_over_children(&writer, expectation),
            python,
            "{expectation}"
        );
    }
    // The cases differ: an agent's grandchild names every request above it, the owner's only
    // itself.
    let lengths: Vec<usize> = said.iter().map(|(_, line)| line.len()).collect();
    assert_eq!(lengths, [1, 2, 3, 1, 4, 1, 1, 1]);
    drop(writer);
    task.join();
    let _ = std::fs::remove_dir_all(root);
}
