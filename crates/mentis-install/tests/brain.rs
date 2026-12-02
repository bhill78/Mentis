use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use mentis_install::{Configuration, Layout, Mode};
use mentis_record::{Brain, BrainOpener, RecordReader};

fn root() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let root = std::env::temp_dir().join(format!(
        "mentis-install-brain-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    // A process id repeats after a restart (WSL, containers): never inherit a folder an earlier
    // process left, and fail loudly when one cannot be cleared -- silently keeping a stale
    // folder makes a later test read what it did not write.
    if let Err(error) = std::fs::remove_dir_all(&root) {
        assert!(
            error.kind() == std::io::ErrorKind::NotFound,
            "cannot clear stale test folder {}: {error}",
            root.display()
        );
    }
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn installed_configuration_creates_a_brain_without_python() {
    let root = root();
    let config = Configuration::new(
        Mode::Standalone,
        Layout::new(
            root.join("app"),
            Some(root.join("config")),
            Some(root.join("data")),
            false,
        )
        .unwrap(),
        None,
        8760,
        None,
        None,
    )
    .unwrap();
    config.write().unwrap();
    let made = Command::new(env!("CARGO_BIN_EXE_mentis"))
        .args(["brain", "create", "--config"])
        .arg(config.layout.config_file())
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let reader = Brain::open(&config.brain().unwrap()).unwrap();
    let answer: serde_json::Value = serde_json::from_slice(&made.stdout).unwrap();
    assert_eq!(answer["corpus_id"], reader.corpus_id());
    assert!(answer["owner"].as_str().unwrap().starts_with("ent-"));
    assert!(answer["conversation"].as_str().unwrap().starts_with("ent-"));
    let mut scope = reader
        .read_scope(mentis_record::ReadClass::Foreground)
        .unwrap();
    let mut usable = None;
    scope
        .query(
            "SELECT COUNT(*) FROM entry WHERE (def_name = 'participant' OR def_name = 'conversation') AND family = 'entry'",
            &[],
            &mut |row| {
                usable = row.value(0)?.integer();
                Ok(mentis_record::Flow::Stop)
            },
        )
        .unwrap();
    assert_eq!(usable, Some(2));
    drop(scope);
    drop(reader);

    let backup = root.join("backup");
    let made = Command::new(env!("CARGO_BIN_EXE_mentis"))
        .args(["backup", "create", "--config"])
        .arg(config.layout.config_file())
        .args(["--dest"])
        .arg(&backup)
        .arg("--portable")
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let made: serde_json::Value = serde_json::from_slice(&made.stdout).unwrap();
    assert_eq!(made["kind"], "portable");
    let checked = Command::new(env!("CARGO_BIN_EXE_mentis"))
        .args(["backup", "verify", "--backup"])
        .arg(&backup)
        .output()
        .unwrap();
    assert!(checked.status.success());
    let checked: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(
        (checked["usable"].as_bool(), checked["intact"].as_bool()),
        (Some(true), Some(true))
    );

    let restored = root.join("restored-brain");
    let planned = Command::new(env!("CARGO_BIN_EXE_mentis"))
        .args(["backup", "restore-plan", "--backup"])
        .arg(&backup)
        .args(["--brain"])
        .arg(&restored)
        .output()
        .unwrap();
    assert!(planned.status.success());
    let planned: serde_json::Value = serde_json::from_slice(&planned.stdout).unwrap();
    let restored_answer = Command::new(env!("CARGO_BIN_EXE_mentis"))
        .args(["backup", "restore", "--backup"])
        .arg(&backup)
        .args(["--brain"])
        .arg(&restored)
        .args(["--confirm", planned["digest"].as_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        restored_answer.status.success(),
        "{}",
        String::from_utf8_lossy(&restored_answer.stderr)
    );
    assert_eq!(
        Brain::open(&restored).unwrap().corpus_id(),
        planned["corpus_id"].as_str().unwrap()
    );
}

/// Opens the Brain Rust created with the Python library, which must find nothing to define, then
/// does what m7offline2 finding 1 could not: adds an agent Participant and supersedes an entry.
const OPENED_BY_PYTHON: &str = r#"
import json, sqlite3, sys, tempfile
from pathlib import Path
from mentis import api

COLUMNS = ("SELECT family, def_name, def_version, body, attributed_to, written_by, origin, "
           "link_from, link_to, link_relation, link_relation_version FROM entry "
           "WHERE family = 'definition' ORDER BY seq")

def definitions(root):
    database = sqlite3.connect(Path(root) / "corpus.db")
    try:
        return database.execute(COLUMNS).fetchall()
    finally:
        database.close()

root = sys.argv[1]
made = definitions(root)
with tempfile.TemporaryDirectory() as scratch:
    theirs = str(Path(scratch) / "brain")
    corpus = api.create_corpus(theirs)
    api.conversations(corpus)
    corpus.close()
    assert made == definitions(theirs), "the definitions differ from the library's own"

corpus = api.open_corpus(root, access="write")
try:
    cv = api.conversations(corpus)
    assert definitions(root) == made, "opening it defined something"
    helper = cv.create_participant("@Helper", about="an agent")
    assert cv.find_participant("@Helper") == helper
    assert corpus.superseding_relation() == "supersedes"
    assert corpus.proposal_relation("supersedes") == "proposes-to-supersede"
    from mentis.conversation.owner import _owner
    assert _owner(cv) == sys.argv[2]
    assert corpus.verify_chain()["intact"] is True
finally:
    corpus.close()
print("ok")
"#;

#[test]
fn the_library_finds_a_rust_made_brain_complete() {
    let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        eprintln!("skipped: MENTIS_PARITY_PYTHON is not set");
        return;
    };
    let brain = root().join("brain");
    mentis_record::Brain::create(&brain).unwrap();
    let (owner, _) = mentis_install::initialize_new_brain(&brain).unwrap();
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let done = Command::new(python)
        .current_dir(&repo)
        .env("PYTHONPATH", &repo)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args(["-c", OPENED_BY_PYTHON])
        .arg(&brain)
        .arg(&owner)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
}
