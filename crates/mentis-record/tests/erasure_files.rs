//! RELEASE GATE (owner, 2026-11-30, release-blocking): the Rust writer's permanent deletion
//! removes content from the database FILES -- the main database, its log and shared memory, free
//! pages, FTS5's storage and vocabulary -- also when the process dies in the middle of it.
//! Python's erasure is `tests/test_erasure_files.py`; the two share one seeded Brain
//! (`tests/_erasure_world.py`).

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::write::Table;
use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, Writer, WriterConfig};
use rusqlite::Connection;
use support::{run_python, scratch_dir};

/// A fixture Brain with a trashed Conversation whose every kind of content says a seed, its
/// erase set as Python's inventory decides it, and the seeded words.
const SEEDED: &str = r#"
import json, sys
from tests import _erasure_world as w
from mentis.conversation import erasure as ER
root = sys.argv[1]
ids = w.build(root, extra_posts=150)
with w.World(root) as world:
    cid = ids["doomed"]["id"]
    w.trash(world, cid, ids["me"])
    targets, _files = ER._targets_of(ER.inventory(world.cv, cid))
gone = sorted(w.seeded_words() | set(ids["doomed"]["many"]))
print(json.dumps({"targets": targets, "me": ids["me"], "conversation": cid, "gone": gone}))
"#;

struct Seeded {
    root: PathBuf,
    targets: Vec<(Table, String)>,
    me: String,
    conversation: String,
    gone: Vec<String>,
}

fn seeded(name: &str) -> Seeded {
    let root = scratch_dir(name).join("brain");
    let said = run_python(SEEDED, &[root.to_str().unwrap()]);
    let doc: serde_json::Value = serde_json::from_str(said.lines().last().unwrap()).unwrap();
    let text = |v: &serde_json::Value| v.as_str().unwrap().to_string();
    Seeded {
        root,
        targets: doc["targets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pair| {
                let table = match pair[0].as_str().unwrap() {
                    "entry" => Table::Entry,
                    "operational" => Table::Operational,
                    "delivery" => Table::Delivery,
                    other => panic!("no table {other}"),
                };
                (table, text(&pair[1]))
            })
            .collect(),
        me: text(&doc["me"]),
        conversation: text(&doc["conversation"]),
        gone: doc["gone"].as_array().unwrap().iter().map(text).collect(),
    }
}

fn deletion(s: &Seeded) -> ActRecord {
    ActRecord {
        id: "opr-00000000de1e".into(),
        at: 1795000000.5,
        actor: s.me.clone(),
        act: "conversation-deleted".into(),
        conversation: Some(s.conversation.clone()),
        about: Some(Py::List(vec![Py::str(s.conversation.clone())])),
        detail: Some(Py::Dict(Vec::new())),
        ..ActRecord::default()
    }
}

fn erase(s: &Seeded, then_die: bool) {
    let (writer, task) = Writer::open(&s.root, WriterConfig::default()).unwrap();
    let (record, targets) = (deletion(s), s.targets.clone());
    let done = writer
        .run(move |tx| {
            let done = tx.erase(&record, &targets)?;
            if then_die {
                // a crash with the erasure made and not committed
                std::process::abort();
            }
            Ok(done.rows)
        })
        .unwrap();
    assert_eq!(done, s.targets.len());
    drop(writer);
    task.join(); // the writer's close truncates the log
}

/// The seeded words any file of the Brain (and any sibling) holds, case folded.
fn held(root: &Path, gone: &[String]) -> Vec<(PathBuf, String)> {
    fn walk(at: &Path, out: &mut Vec<PathBuf>) {
        if at.is_dir() {
            for entry in std::fs::read_dir(at).unwrap() {
                walk(&entry.unwrap().path(), out);
            }
        } else {
            out.push(at.to_path_buf());
        }
    }
    let mut files = Vec::new();
    walk(root.parent().unwrap(), &mut files);
    let mut found = Vec::new();
    for file in files {
        let Ok(bytes) = std::fs::read(&file) else {
            continue; // a lock another holder keeps
        };
        let text = bytes.to_ascii_lowercase();
        for word in gone {
            if text.windows(word.len()).any(|w| w == word.as_bytes()) {
                found.push((file.clone(), word.clone()));
            }
        }
    }
    found
}

fn vocabulary_holds(root: &Path, gone: &[String]) -> Vec<String> {
    let db = Connection::open(root.join("corpus.db")).unwrap();
    db.execute_batch("CREATE VIRTUAL TABLE temp.v USING fts5vocab('main', 'entry_fts', 'row')")
        .unwrap();
    let mut statement = db.prepare("SELECT term FROM temp.v").unwrap();
    statement
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .filter(|term| gone.iter().any(|word| term.contains(word.as_str())))
        .collect()
}

/// Migration 0008's gram index holds a row for no erased entry, and none for an entry the search
/// index holds no words of.
fn grams_hold(root: &Path) -> (i64, i64) {
    let db = Connection::open(root.join("corpus.db")).unwrap();
    let one = |sql: &str| db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    (
        one("SELECT COUNT(*) FROM entry_gram WHERE seq IN              (SELECT seq FROM entry WHERE json_extract(body, '$.erased') IS NOT NULL)"),
        one("SELECT COUNT(*) FROM entry_gram g JOIN entry_fts_trigram f ON f.rowid = g.seq              WHERE f.title = '' AND f.text = ''"),
    )
}

fn gone_everywhere(s: &Seeded) {
    assert_eq!(held(&s.root, &s.gone), Vec::new());
    assert_eq!(vocabulary_holds(&s.root, &s.gone), Vec::<String>::new());
    assert_eq!(grams_hold(&s.root), (0, 0), "the gram index holds an erased entry");
    let checked = run_python(
        "import sys; from mentis.spine.migrations import verify; r = verify(sys.argv[1]); \
         print(r['integrity_check'] == ['ok'] and r['chain']['intact'])",
        &[s.root.to_str().unwrap()],
    );
    assert_eq!(checked.trim(), "True");
}

#[test]
fn the_rust_writers_erasure_leaves_no_word_in_any_file() {
    let s = seeded("erasure-files");
    let before = held(&s.root, &s.gone);
    assert!(
        s.gone.iter().all(|w| before.iter().any(|(_, f)| f == w)),
        "every seed is in a file before"
    );
    erase(&s, false);
    gone_everywhere(&s);
}

#[test]
fn a_writer_that_dies_inside_the_erasure_changes_nothing_and_the_next_one_removes_it() {
    // the child this test starts: it erases and dies before the commit
    if let Ok(root) = std::env::var("MENTIS_ERASURE_DIE") {
        let said: serde_json::Value = serde_json::from_slice(
            &std::fs::read(Path::new(&root).with_extension("targets")).unwrap(),
        )
        .unwrap();
        let s = Seeded {
            root: PathBuf::from(root),
            targets: said["targets"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| {
                    let table = match p[0].as_str().unwrap() {
                        "entry" => Table::Entry,
                        "operational" => Table::Operational,
                        _ => Table::Delivery,
                    };
                    (table, p[1].as_str().unwrap().to_string())
                })
                .collect(),
            me: said["me"].as_str().unwrap().into(),
            conversation: said["conversation"].as_str().unwrap().into(),
            gone: Vec::new(),
        };
        erase(&s, true);
        unreachable!("the writer job ends the process");
    }
    let s = seeded("erasure-files-killed");
    let targets: Vec<(&str, &str)> = s
        .targets
        .iter()
        .map(|(t, id)| {
            let name = match t {
                Table::Entry => "entry",
                Table::Operational => "operational",
                _ => "delivery",
            };
            (name, id.as_str())
        })
        .collect();
    std::fs::write(
        s.root.with_extension("targets"),
        serde_json::to_vec(&serde_json::json!({
            "targets": targets, "me": s.me, "conversation": s.conversation
        }))
        .unwrap(),
    )
    .unwrap();
    let died = Command::new(std::env::current_exe().unwrap())
        .args([
            "a_writer_that_dies_inside_the_erasure_changes_nothing_and_the_next_one_removes_it",
            "--exact",
            "--nocapture",
        ])
        .env("MENTIS_ERASURE_DIE", &s.root)
        .output()
        .unwrap();
    assert!(!died.status.success(), "the child died inside the job");
    std::fs::remove_file(s.root.with_extension("targets")).unwrap();
    let db = Connection::open(s.root.join("corpus.db")).unwrap();
    let erased: i64 = db
        .query_row("SELECT COUNT(*) FROM erasure", [], |r| r.get(0))
        .unwrap();
    drop(db);
    assert_eq!(erased, 0, "an uncommitted erasure is not there at the next open");
    erase(&s, false);
    gone_everywhere(&s);
}

/// `erasure._verify_erased`: rows the deletion did not plan, found when it reads its own work
/// back, roll the whole deletion back.
#[test]
fn a_deletion_whose_rows_do_not_verify_deletes_nothing() {
    let s = seeded("erase-unverified");
    let count = |what: &str| -> i64 {
        Connection::open(s.root.join("corpus.db"))
            .unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {what}"), [], |r| r.get(0))
            .unwrap()
    };
    let other = "(SELECT id FROM entry WHERE id NOT IN (SELECT row_id FROM erasure) \
                 ORDER BY seq LIMIT 1)";
    // one more erasure row under this deletion, which nobody planned
    Connection::open(s.root.join("corpus.db"))
        .unwrap()
        .execute_batch(&format!(
            "CREATE TRIGGER unplanned AFTER INSERT ON erasure WHEN NEW.row_id = '{}' BEGIN \
             INSERT INTO erasure (deletion, tbl, row_id, row_hash, residual) \
             SELECT NEW.deletion, 'entry', id, COALESCE(hash, ''), 'unplanned' FROM entry \
             WHERE id = {other}; END;",
            s.targets[0].1
        ))
        .unwrap();
    let acts = count("operational");
    let (writer, task) = Writer::open(&s.root, WriterConfig::default()).unwrap();
    let (record, targets) = (deletion(&s), s.targets.clone());
    let refused = writer.run(move |tx| tx.erase(&record, &targets).map(|done| done.rows));
    assert!(
        matches!(&refused, Err(e) if e.to_string().contains("did not verify")),
        "{refused:?}"
    );
    drop(writer);
    task.join();
    assert_eq!(count("erasure"), 0);
    assert_eq!(count("operational"), acts);
}
