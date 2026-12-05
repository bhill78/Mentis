//! **No whole-Brain scans at the agent door** (owner requirement, 2026-11-28, `MIGRATION-PLAN.md`
//! "Scoped retrieval"). Every statement each op the Rust door answers runs, on a real Brain copy,
//! is traced (`mentis-record`'s `sql-trace`) and `EXPLAIN QUERY PLAN`ned through a read scope. A
//! plan that reads a chained table (`entry`, `operational`, `delivery`) by `SCAN` -- a full table
//! scan, or a full walk of one of its indexes -- fails, unless the statement is on `ALLOWED`, which
//! says why for each and names when it goes. A scan of `json_each`, a CTE or a subquery's result
//! is the statement's own working set and passes.
//!
//! The Brain is `MENTIS_PLAN_BRAIN`, else R1's `brain-copy-master`, copied first (SQLite's backup
//! API) so the fixture is left byte for byte as it was, and the copy migrated to this build's
//! schema by the migration runner, so the test runs anywhere the fixtures are.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mentis_ops::window::Window;
use mentis_record::{Brain, BrainOpener, Flow, Param, ReadClass, RecordReader};
use mentis_server::{object_worker_reads, source_reads, worker_reads};
use serde_json::{Map, Value, json};

const CHAINED: [&str; 3] = ["entry", "operational", "delivery"];

/// Statements known to scan, each with why, and the increment that removes it.
const ALLOWED: &[(&str, &str)] = &[
    (
        // Adopt/decline preserve Python's exact context fallback: the latest act of any kind
        // whose JSON `about` array names the material and which has a Conversation. SQLite has
        // no normalized operational-about index. Removal: normalize/index operational `about`,
        // then select the latest row for this entry through that index.
        "SELECT conversation FROM operational WHERE conversation IS NOT NULL AND EXISTS (SELECT 1 FROM json_each(about) WHERE value = ?1) ORDER BY seq DESC LIMIT 1",
        "entry governance, latest decision context for material",
    ),
    (
        // `_answered_asks` is Python's `asks_about`: every expectation whose JSON `material`
        // array names the entry is considered, then already-met ones are excluded. The act index
        // bounds this to expectations, and each already-met check is a caused-by point read. No
        // normalized material index exists. Removal: normalize and index expectation material,
        // then point-read the matching expectation ids.
        concat!(
            "SELECT e.id, e.actor, e.conversation, e.turn, json_extract(e.about, '$[0]') ",
            "FROM operational e WHERE e.act = 'expectation-recorded' AND EXISTS ",
            "(SELECT 1 FROM json_each(e.detail, '$.material') WHERE value = ?1) AND NOT EXISTS ",
            "(SELECT 1 FROM operational m INDEXED BY idx_operational_caused_by ",
            "WHERE m.caused_by = e.id AND m.act = 'expectation-met') ",
            "ORDER BY e.seq"
        ),
        "entry governance, open expectations naming material",
    ),
    (
        "SELECT COUNT(*),COALESCE(MAX(seq),0),(SELECT hash FROM entry ORDER BY seq DESC LIMIT 1) FROM entry",
        "export manifest, entry chain head and exact count",
    ),
    (
        "SELECT COUNT(*),COALESCE(MAX(seq),0),(SELECT hash FROM operational ORDER BY seq DESC LIMIT 1) FROM operational",
        "export manifest, operational chain head and exact count",
    ),
    (
        "SELECT COUNT(*),COALESCE(MAX(seq),0),(SELECT hash FROM delivery ORDER BY seq DESC LIMIT 1) FROM delivery",
        "export manifest, delivery chain head and exact count",
    ),
    (
        // `history` with no Conversation, Turn or participant: Python's answer counts every act
        // (`total`), so reading them all is its definition, not an accident. Removal: when
        // `history` gets the working-view cursor (M4/M5), or drops the unfiltered form.
        concat!(
            "SELECT id, act, at, actor, conversation, turn, execution, runtime, because, ",
            "caused_by, about, detail, json_valid(about) AND json_valid(detail) FROM operational ",
            "ORDER BY seq DESC"
        ),
        "history, unfiltered",
    ),
    (
        // `kinds` and the vocabulary answer how many entries each Kind and Relation holds: counting
        // them all is the answer. Removal: kept counts, if either ever matters to responsiveness.
        "SELECT def_name, COUNT(*) FROM entry WHERE family = 'entry' AND link_relation IS NULL",
        "kinds, entries per Kind",
    ),
    (
        "SELECT link_relation, COUNT(*) FROM entry WHERE family = 'entry' AND link_relation IS NOT NULL",
        "kinds, links per Relation",
    ),
    (
        mentis_ops::space::ALL_LINKS,
        "space, whole-Brain edges (3D Brain reads every standing link by definition)",
    ),
];

fn brain() -> PathBuf {
    let from = std::env::var_os("MENTIS_PLAN_BRAIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(
                std::env::var_os("MENTIS_R1_FIXTURES")
                    .expect("MENTIS_PLAN_BRAIN or MENTIS_R1_FIXTURES names a Brain"),
            )
            .join("brain-copy-master")
        });
    let to = Path::new(env!("CARGO_TARGET_TMPDIR")).join("door-plans-brain");
    let _ = std::fs::remove_dir_all(&to);
    std::fs::create_dir_all(&to).unwrap();
    // The record is copied through SQLite, as every Brain copy is (AGENTS.md): the backup API
    // from a read-only connection. The corpus file beside it is not the database.
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let done = std::process::Command::new(&exe)
        .arg("-c")
        .arg(
            "import sqlite3, sys, pathlib\n\
             src = sqlite3.connect(pathlib.Path(sys.argv[1]).as_uri() + '?mode=ro', uri=True)\n\
             dst = sqlite3.connect(sys.argv[2])\n\
             src.backup(dst)\n\
             dst.close(); src.close()",
        )
        .arg(from.join(mentis_record::CORPUS_DB))
        .arg(to.join(mentis_record::CORPUS_DB))
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let corpus = from.join("mentis-corpus.json");
    if corpus.is_file() {
        std::fs::copy(&corpus, to.join("mentis-corpus.json")).unwrap();
        let mut perms = std::fs::metadata(to.join("mentis-corpus.json"))
            .unwrap()
            .permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        std::fs::set_permissions(to.join("mentis-corpus.json"), perms).unwrap();
    }
    // The copy is brought to this build's schema by the migration runner, the one way a Brain is
    // migrated: R1's master copy is older (schema 1), and a `MENTIS_PLAN_BRAIN` already current
    // has nothing pending. Only the copy is migrated.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let done = std::process::Command::new(&exe)
        .arg("-c")
        .arg(
            "import sys\n\
             from mentis.spine import migrations\n\
             if migrations.plan(sys.argv[1]).get('migrations'):\n\
             \x20   migrations.apply(sys.argv[1], allow_breaking=True)",
        )
        .arg(&to)
        .current_dir(&root)
        .env("PYTHONPATH", &root)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "migrating the copy: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    to
}

fn one(reader: &dyn RecordReader, sql: &'static str) -> Vec<String> {
    let mut scope = reader.read_scope(ReadClass::Agent).unwrap();
    let mut out = Vec::new();
    scope
        .query(sql, &[], &mut |row| {
            if let Some(t) = row.value(0)?.text() {
                out.push(t.to_owned());
            }
            Ok(Flow::Continue)
        })
        .unwrap();
    out
}

fn args(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

/// `EXPLAIN QUERY PLAN` of `sql`, its parameters all NULL: the plan's detail lines.
fn plan(reader: &dyn RecordReader, sql: &str) -> Result<Vec<String>, String> {
    let explain: &'static str = Box::leak(format!("EXPLAIN QUERY PLAN {sql}").into_boxed_str());
    let numbered = highest_numbered(sql);
    let count = if numbered > 0 {
        numbered
    } else {
        sql.matches('?').count()
    };
    let params = vec![Param::Null; count];
    let mut scope = reader
        .read_scope(ReadClass::Agent)
        .map_err(|e| e.to_string())?;
    let mut lines = Vec::new();
    scope
        .query(explain, &params, &mut |row| {
            if let Some(t) = row.value(3)?.text() {
                lines.push(t.to_owned());
            }
            Ok(Flow::Continue)
        })
        .map_err(|e| e.to_string())?;
    Ok(lines)
}

fn highest_numbered(sql: &str) -> usize {
    let b = sql.as_bytes();
    let mut most = 0;
    for (i, c) in b.iter().enumerate() {
        if *c == b'?' {
            let digits: String = sql[i + 1..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            most = most.max(digits.parse().unwrap_or(0));
        }
    }
    most
}

/// The Conversation with the most Turns, asked of the copy by the oracle's `sqlite3`, so the
/// question is not in the trace.
fn largest_conversation(root: &Path) -> String {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let done = std::process::Command::new(exe)
        .arg("-c")
        .arg(
            "import sqlite3, sys, pathlib\n\
             db = sqlite3.connect(pathlib.Path(sys.argv[1]).as_uri() + '?mode=ro', uri=True)\n\
             print(db.execute(\"SELECT link_to FROM entry WHERE link_relation = 'in-conversation' \
             GROUP BY link_to ORDER BY COUNT(*) DESC LIMIT 1\").fetchone()[0])",
        )
        .arg(root.join(mentis_record::CORPUS_DB))
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// Every form of the window, on one Conversation: statements, bytes and time, printed.
fn window_on(reader: &dyn RecordReader, root: &Path, conversation: &str) {
    use mentis_ops::ReadOp;
    use mentis_ops::conversation_window::{ConversationWindow, ConversationWindowArgs, Mode};
    let window = mentis_ops::window::Window::new(root, root);
    let ask_in = |mode: Mode, size: usize, topic: Option<String>| {
        let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
        let before = scope.statements();
        let started = std::time::Instant::now();
        let got = ConversationWindow.read(
            scope.as_mut(),
            &mentis_ops::ReadRequest {
                args: ConversationWindowArgs {
                    conversation: conversation.to_owned(),
                    mode: mode.clone(),
                    size,
                    replies: 20,
                    topic,
                },
                cursor: None,
                limit: None,
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
            },
        );
        let elapsed = started.elapsed();
        let statements = scope.statements() - before;
        assert!(
            elapsed < mentis_record::READ_SCOPE_LIMIT,
            "a migrated Brain's {mode:?} Conversation window took {elapsed:?}, past the {:?} read-scope budget",
            mentis_record::READ_SCOPE_LIMIT,
        );
        match got {
            Ok(mut read) => {
                let row = read.rows.pop().unwrap().0.finish(&window);
                let json: Value = serde_json::from_str(&row.dumps()).unwrap();
                println!(
                    "window {mode:?} on {conversation} ({} Turns): {statements} statements, {} bytes, {} viewed, {} folded, {} pending, {elapsed:?}",
                    json["window"]["turns_total"],
                    row.dumps().len(),
                    json["turns"].as_array().unwrap().len(),
                    json["folded"].as_array().unwrap().len(),
                    json["pending"].as_array().unwrap().len(),
                );
                json
            }
            Err(e) => {
                panic!(
                    "a migrated Brain's {mode:?} Conversation window was not served in Rust: {e} after {statements} statements and {elapsed:?}"
                )
            }
        }
    };
    let ask = |mode: Mode, size: usize| ask_in(mode, size, None);
    let recent = ask(Mode::Recent, 30);
    // A Topic in force: its Turns, paged the same ways.
    if let Some(topic) = recent["topics"]
        .as_array()
        .and_then(|t| t.iter().max_by_key(|t| t["turns"].as_u64()))
        .and_then(|t| t["id"].as_str())
    {
        let focused = ask_in(Mode::Recent, 30, Some(topic.to_owned()));
        if let Some(first) = focused["window"]["first"].as_u64() {
            ask_in(Mode::Before(first), 30, Some(topic.to_owned()));
            ask_in(Mode::Around(first), 6, Some(topic.to_owned()));
        }
    }
    let first = recent["window"]["first"].as_u64().unwrap_or(1);
    ask(Mode::Before(first), 30);
    ask(Mode::After(1), 30);
    ask(Mode::Around(first.max(1)), 6);
    if let Some(root) = recent["turns"]
        .as_array()
        .and_then(|t| t.iter().max_by_key(|t| t["thread_replies"].as_u64()))
    {
        ask(
            Mode::Thread {
                root: root["id"].as_str().unwrap().to_owned(),
                skip: 0,
            },
            30,
        );
        ask(Mode::Ids(vec![root["id"].as_str().unwrap().to_owned()]), 30);
    }
}

/// M5's secondary read of the Conversation's newest 64 Turns: statements, bytes and time, printed.
fn secondary_on(reader: &dyn RecordReader, window: &Window, conversation: &str) {
    use mentis_ops::ReadOp;
    use mentis_ops::conversation_secondary::{ConversationSecondary, ConversationSecondaryArgs};
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut ids = Vec::new();
    scope
        .query(
            "SELECT link_from FROM entry WHERE link_to = ?1 AND link_relation = 'in-conversation'              ORDER BY seq DESC LIMIT 64",
            &[Param::Text(conversation)],
            &mut |row| {
                if let Some(t) = row.value(0)?.text() {
                    ids.push(t.to_owned());
                }
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    let before = scope.statements();
    let started = std::time::Instant::now();
    let got = ConversationSecondary {
        window: Some(window),
    }
    .read(
        scope.as_mut(),
        &mentis_ops::ReadRequest {
            args: ConversationSecondaryArgs {
                conversation: conversation.to_owned(),
                ids,
                overlay: mentis_ops::overlay::Overlay::default().tolerant(std::sync::Arc::new(
                    std::sync::atomic::AtomicBool::new(false),
                )),
            },
            cursor: None,
            limit: None,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
        },
    );
    let statements = scope.statements() - before;
    match got {
        Ok(read) => {
            let text = read.rows[0].0.dumps();
            let json: Value = serde_json::from_str(&text).unwrap();
            println!(
                "secondary on {conversation}: {statements} statements, {} bytes, {} answered, {} pending, {:?}",
                text.len(),
                json["secondary"].as_array().unwrap().len(),
                json["pending"].as_array().unwrap().len(),
                started.elapsed(),
            );
        }
        Err(e) => println!("secondary on {conversation}: forwarded ({e}), {statements} statements"),
    }
}

/// The Turn view and the thread read on one Turn of each shape this Brain holds: edited or
/// deleted, anchored, filed, a finding, a recovery, a run's answer, an ask and a reply.
fn turn_views_on(reader: &dyn RecordReader, window: &Window) {
    use mentis_ops::ReadOp;
    use mentis_ops::views::{ThreadView, ThreadViewArgs, TurnView, TurnViewArgs};
    const SHAPES: [&str; 8] = [
        "SELECT t.id FROM entry s CROSS JOIN entry t ON t.id = s.link_to WHERE s.link_relation = \n         'supersedes' AND +t.def_name = 'contribution' ORDER BY s.link_to DESC LIMIT 3",
        "SELECT link_to FROM entry WHERE link_to > '' AND +link_relation = 'anchors-in' ORDER BY link_to DESC LIMIT 3",
        "SELECT link_from FROM entry WHERE link_to > '' AND +link_relation = 'about-topic' ORDER BY link_to DESC LIMIT 3",
        "SELECT turn FROM operational WHERE act = 'work-discovered' ORDER BY seq DESC LIMIT 3",
        "SELECT turn FROM operational WHERE act = 'result-recovered' ORDER BY seq DESC LIMIT 3",
        "SELECT turn FROM operational WHERE act = 'result-returned' ORDER BY seq DESC LIMIT 3",
        "SELECT turn FROM operational WHERE act = 'expectation-recorded' ORDER BY seq DESC LIMIT 3",
        "SELECT link_from FROM entry WHERE link_to > '' AND +link_relation = 'replies-to' ORDER BY link_to DESC LIMIT 3",
    ];
    let mut answered = 0;
    let mut forwarded = Vec::new();
    for shape in SHAPES {
        for turn in one(reader, shape) {
            let overlay = mentis_ops::overlay::Overlay::default().tolerant(std::sync::Arc::new(
                std::sync::atomic::AtomicBool::new(false),
            ));
            let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
            let request = mentis_ops::ReadRequest {
                args: TurnViewArgs {
                    turn: turn.clone(),
                    overlay: overlay.clone(),
                },
                cursor: None,
                limit: None,
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
            };
            let view = TurnView {
                window: Some(window),
            };
            let home = match view.read(scope.as_mut(), &request) {
                Ok(read) => {
                    answered += 1;
                    let text = read.rows[0].0.dumps();
                    let json: Value = serde_json::from_str(&text).unwrap();
                    Some((
                        json["inspector"]["conversation"]
                            .as_str()
                            .unwrap()
                            .to_owned(),
                        json["inspector"]["root"].as_str().unwrap().to_owned(),
                    ))
                }
                Err(mentis_ops::OpError::NotOwned { why }) => {
                    forwarded.push(why);
                    None
                }
                // An id an act names that is no Turn.
                Err(error) => {
                    forwarded.push(error.to_string());
                    None
                }
            };
            drop(scope);
            let Some((conversation, root)) = home else {
                continue;
            };
            let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
            let thread = ThreadView {
                window: Some(window),
            }
            .read(
                scope.as_mut(),
                &mentis_ops::ReadRequest {
                    args: ThreadViewArgs {
                        conversation,
                        root,
                        overlay,
                    },
                    cursor: None,
                    limit: None,
                    deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
                },
            );
            if let Err(mentis_ops::OpError::NotOwned { why }) = thread {
                forwarded.push(why);
            }
        }
    }
    println!("turn views: {answered} answered, forwarded {forwarded:?}");
}

/// The whole read of the largest Conversation, as Fluid asks it: its facts, and a page.
fn whole_on(reader: &dyn RecordReader, window: &Window, conversation: &str) {
    use mentis_ops::ReadOp;
    use mentis_ops::conversation_whole::{ConversationWhole, ConversationWholeArgs};
    for batch in ["0", "30"] {
        let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
        let before = scope.statements();
        let started = std::time::Instant::now();
        let got = ConversationWhole {
            window: Some(window),
        }
        .read(
            scope.as_mut(),
            &mentis_ops::ReadRequest {
                args: ConversationWholeArgs {
                    conversation: conversation.to_owned(),
                    topic: None,
                    batch: Some(batch.to_owned()),
                    before: None,
                    after: None,
                    around: None,
                    overlay: mentis_ops::overlay::Overlay::default().tolerant(std::sync::Arc::new(
                        std::sync::atomic::AtomicBool::new(false),
                    )),
                },
                cursor: None,
                limit: None,
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
            },
        );
        let said = match &got {
            Ok(read) => format!("{} bytes", read.rows[0].0.dumps().len()),
            Err(error) => format!("forwarded ({error})"),
        };
        println!(
            "whole batch={batch} on {conversation}: {} statements, {said}, {:?}",
            scope.statements() - before,
            started.elapsed()
        );
        // Quiet Chat's one read of a Conversation: on the largest one it ends inside the read
        // scope's budget, and is never handed to Python for running out of time.
        assert!(
            !matches!(
                got,
                Err(mentis_ops::OpError::Record(
                    mentis_record::RecordError::ScopeExpired
                ))
            ),
            "the whole read of {conversation} (batch={batch}) ran out of time: {said}"
        );
    }
}

/// M5's dedicated instructions piece: active placements and current Kind declarations only.
fn instructions_on(reader: &dyn RecordReader, conversation: &str) {
    use mentis_ops::ReadOp;
    use mentis_ops::conversation_live::ConversationInstructions;
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let got = ConversationInstructions
        .read(
            scope.as_mut(),
            &mentis_ops::ReadRequest {
                args: conversation.to_owned(),
                cursor: None,
                limit: None,
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
            },
        )
        .unwrap();
    let statements = scope.statements() - before;
    println!(
        "instructions on {conversation}: {statements} statements, {} bytes",
        got.rows[0].0.dumps().len()
    );
}

/// M5's linked-Turn piece: current memberships, homes and Turn rendering only.
fn linked_on(reader: &dyn RecordReader, conversation: &str) {
    use mentis_ops::ReadOp;
    use mentis_ops::conversation_live::{ConversationLinked, ConversationLinkedArgs};
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let got = ConversationLinked { window: None }.read(
        scope.as_mut(),
        &mentis_ops::ReadRequest {
            args: ConversationLinkedArgs {
                conversation: conversation.to_owned(),
                overlay: mentis_ops::overlay::Overlay::default(),
            },
            cursor: None,
            limit: None,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
        },
    );
    let statements = scope.statements() - before;
    match got {
        Ok(read) => println!(
            "linked on {conversation}: {statements} statements, {} bytes",
            read.rows[0].0.dumps().len()
        ),
        Err(error) => {
            println!("linked on {conversation}: forwarded ({error}), {statements} statements")
        }
    }
}

fn responses_on(reader: &dyn RecordReader, conversation: &str) {
    use mentis_ops::ReadOp;
    use mentis_ops::conversation_live::{
        ConversationResponses, ConversationResponsesArgs, ResponseField,
    };
    for field in [ResponseField::Awaiting, ResponseField::Failures] {
        let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
        let before = scope.statements();
        let got = ConversationResponses.read(
            scope.as_mut(),
            &mentis_ops::ReadRequest {
                args: ConversationResponsesArgs {
                    conversation: conversation.to_owned(),
                    field,
                },
                cursor: None,
                limit: None,
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
            },
        );
        println!(
            "responses on {conversation}: {} statements, {}",
            scope.statements() - before,
            if got.is_ok() { "answered" } else { "forwarded" }
        );
    }
}

fn owed_on(reader: &dyn RecordReader, conversation: &str) {
    use mentis_ops::ReadOp;
    use mentis_ops::conversation_live::{ConversationOwed, ConversationOwedArgs};
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let got = ConversationOwed.read(
        scope.as_mut(),
        &mentis_ops::ReadRequest {
            args: ConversationOwedArgs {
                conversation: conversation.to_owned(),
                overlay: mentis_ops::overlay::Overlay::from_decoded_poll_for_server(
                    Some(std::sync::Arc::new(Vec::new())),
                    None,
                    None,
                ),
            },
            cursor: None,
            limit: None,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
        },
    );
    println!(
        "owed on {conversation}: {} statements, {}",
        scope.statements() - before,
        if got.is_ok() { "answered" } else { "forwarded" }
    );
}

/// The kept current work (`mentis_ops::current_work`): its build at a start, an update from the
/// record's tail, and `GET /api/owed`'s wording for one participant. What each cost is printed.
fn current_work_on(reader: &dyn RecordReader, root: &Path, participant: &str) {
    let kept = mentis_ops::current_work::CurrentWork::new();
    // observing an empty run feed, so no item is left to Python for a run no end names and every
    // read `/api/work` makes is traced
    let observe: mentis_server::work_items::Observer = std::sync::Arc::new(|| {
        mentis_server::work_items::observed_from_json(
            &serde_json::json!({"runs": {}, "instances": {}, "why_not": null}),
        )
    });
    let items = mentis_server::work_items::KeptItems::observing(root.to_path_buf(), observe);
    // what the server runs, as a server that is no checkout says it
    items.set_deployed((None, Some("an installed build, not a checkout".into())));
    kept.set_projector(items);
    let started = std::time::Instant::now();
    kept.refresh(reader)
        .expect("the kept current work builds on the Brain copy");
    let built = started.elapsed();
    let (items, by_python) = kept.with(|m| {
        let m = m.unwrap();
        let python = m
            .trunks
            .ids()
            .iter()
            .filter(|t| m.items.get(t).is_some_and(|p| p.item.is_err()))
            .count();
        (m.items.len(), python)
    });
    println!("current work: {items} items ({by_python} Python's) built with the obligations");
    let why: std::collections::BTreeMap<String, usize> = kept.with(|m| {
        let mut out = std::collections::BTreeMap::new();
        for t in m.unwrap().trunks.ids() {
            if let Some(Err(e)) = m.unwrap().items.get(&t).map(|p| &p.item) {
                *out.entry(e.clone()).or_insert(0) += 1;
            }
        }
        out
    });
    for (e, n) in &why {
        println!("  Python's: {n} x {e:.160}");
    }
    let op = mentis_server::work_overview_op::read(&serde_json::Map::new(), reader, &kept, root);
    println!(
        "work_overview over the whole Brain: {}",
        match op {
            worker_reads::Read::Body(body) => format!("answered, {} bytes", body.len()),
            _ => "forwarded".into(),
        }
    );
    // and a Conversation all of whose work is worded here, the one with the most of it
    let busiest: Option<String> = kept.with(|m| {
        let m = m.unwrap();
        let mut by: std::collections::BTreeMap<String, (usize, bool)> = Default::default();
        for t in m.trunks.in_order() {
            if let Some(c) = &t.conversation {
                let e = by.entry(c.clone()).or_default();
                e.0 += 1;
                e.1 |= m.items.get(&t.id).is_none_or(|p| p.item.is_err());
            }
        }
        by.into_iter()
            .filter(|(_, (_, odd))| !odd)
            .max_by_key(|(_, (n, _))| *n)
            .map(|(c, _)| c)
    });
    let scoped = busiest
        .map(|c| format!("conversation={c}"))
        .unwrap_or_default();
    let scoped_ledger = format!("{scoped}&active_since=2026-11-01T00:00:00Z");
    for query in [
        "",
        "limit=5",
        "active_since=2026-11-20T00:00:00Z",
        &scoped,
        &scoped_ledger,
    ] {
        let got = mentis_server::handlers::work::work_json(reader, &kept, root, query);
        println!(
            "/api/work?{query}: {}",
            match got {
                Some(body) => format!("answered, {} bytes", body.len()),
                None => "forwarded".into(),
            }
        );
    }
    // the owner's drawer (`GET /api/work/<id>`), for the newest trunks and a spread of older ones
    let ids: Vec<String> = kept.with(|m| m.unwrap().trunks.ids());
    let picked: Vec<&String> = ids
        .iter()
        .rev()
        .take(6)
        .chain(ids.iter().step_by(ids.len().max(8) / 8))
        .collect();
    let (mut answered, mut forwarded, mut bytes) = (0, 0, 0);
    let started = std::time::Instant::now();
    for id in &picked {
        match mentis_server::handlers::work::detail_json(reader, &kept, root, id, "") {
            Some(body) => {
                answered += 1;
                bytes += body.len();
            }
            None => forwarded += 1,
        }
    }
    println!(
        "/api/work/<id>: {answered} drawers answered ({bytes} bytes), {forwarded} forwarded, {:?} in all",
        started.elapsed()
    );
    kept.refresh(reader).expect("and is brought up to date");
    let rows = kept
        .with(|model| model.unwrap().obligations.owed(Some(participant), None))
        .unwrap_or_default();
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let got = mentis_ops::current_work::owed::owed_by(scope.as_mut(), participant, &rows, 10);
    println!(
        "current work: {} obligations built in {built:?}; owed by {participant}: {} rows, {} \
         statements, {}",
        kept.with(|model| model.map_or(0, |m| m.obligations.len())),
        rows.len(),
        scope.statements() - before,
        if got.is_ok() { "answered" } else { "forwarded" }
    );
}

fn scans_chained(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("SCAN ") else {
        return false;
    };
    let table = rest.split_whitespace().next().unwrap_or("");
    CHAINED.contains(&table)
}

/// A `SEARCH` that is a walk of history all the same. Three shapes have done it: the entries of the
/// whole record through `idx_entry_family` (an index on `family` alone, which SQLite prefers for
/// `ORDER BY seq`, even over an id list), every Turn or home link through the Kind index, and an
/// FTS5 table read by a column it can't address (anything but `MATCH` or `rowid`).
fn walks_history(sql: &str, line: &str) -> bool {
    if sql.contains("entry_fts")
        && line
            .split_once("VIRTUAL TABLE INDEX 0:")
            .is_some_and(|(_, rest)| rest.is_empty() || rest.starts_with(' '))
    {
        return true;
    }
    let alias = line.split_whitespace().nth(1).unwrap_or("");
    // Whether the statement binds `column = value` on the line's table, with no unary `+`.
    let binds = |column: &str, value: &str| {
        let prefix = if alias == "entry" {
            String::new()
        } else {
            format!("{alias}.")
        };
        [" = ", "="].iter().any(|eq| {
            let term = format!("{prefix}{column}{eq}{value}");
            sql.match_indices(&term).any(|(at, _)| {
                let before = sql[..at].chars().next_back().unwrap_or(' ');
                !(before == '+' || before == '.' || before == '_' || before.is_alphanumeric())
            })
        })
    };
    // Every act of a kind, walked for rows the statement already names by an indexed column.
    let named = |column: &str| {
        [" = ", "=", " IN "].iter().any(|eq| {
            let term = format!("{column}{eq}");
            sql.match_indices(&term).any(|(at, _)| {
                let before = sql[..at].chars().next_back().unwrap_or(' ');
                !(before == '+' || before == '_' || before.is_alphanumeric())
            })
        })
    };
    if line.contains("idx_operational_act (act=?)")
        && ["turn", "caused_by", "execution", "conversation"]
            .into_iter()
            .any(named)
    {
        return true;
    }
    // A delivery's words searched among everything one participant was ever sent.
    (line.contains("idx_delivery_participant")
        && (sql.contains("material LIKE") || sql.contains("instr(material")))
        || (line.contains("idx_entry_family")
            && (binds("family", "'entry'") || binds("family", "?")))
        || (line.contains("idx_entry_definition (def_name=?)")
            && (binds("def_name", "'contribution'") || binds("def_name", "'in-conversation'")))
}

#[test]
fn the_plan_guard_names_the_history_walks_it_was_taught() {
    let by_act = "SEARCH operational USING INDEX idx_operational_act (act=?)";
    assert!(walks_history(
        "SELECT turn FROM operational WHERE turn IN (SELECT 1) AND act = 'result-returned'",
        by_act
    ));
    assert!(!walks_history(
        "SELECT id FROM operational WHERE act = 'result-returned' ORDER BY seq",
        by_act
    ));
    let walk = "SEARCH entry USING INDEX idx_entry_family (family=?)";
    assert!(walks_history(
        "SELECT id FROM entry WHERE family = 'entry' AND def_name = ?1",
        walk
    ));
    assert!(!walks_history(
        "SELECT id FROM entry WHERE +family = 'entry' AND def_name = ?1",
        walk
    ));
    assert!(!walks_history(
        "SELECT id FROM entry WHERE family = 'definition'",
        walk
    ));
    assert!(walks_history(
        "SELECT e.id FROM entry e WHERE e.family='entry'",
        "SEARCH e USING INDEX idx_entry_family (family=?)"
    ));
    assert!(walks_history(
        "SELECT ref FROM entry_fts root WHERE root.ref = ?1",
        "SCAN root VIRTUAL TABLE INDEX 0:"
    ));
    assert!(!walks_history(
        "SELECT ref FROM entry_fts root WHERE root.rowid = ?1",
        "SCAN root VIRTUAL TABLE INDEX 0:= LEFT-JOIN"
    ));
}

#[test]
fn every_statement_the_rust_door_runs_is_scoped_by_an_index() {
    let root = brain();
    let trace = Path::new(env!("CARGO_TARGET_TMPDIR")).join("door-plans-trace");
    let _ = std::fs::remove_dir_all(&trace);
    std::fs::create_dir_all(&trace).unwrap();
    // SAFETY: set once, before any connection is opened in this test binary (its only test).
    unsafe {
        std::env::set_var("WORKLOAD_TRACE_DIR", &trace);
        std::env::set_var("WORKLOAD_TRACE_WHOLE", "1");
    }
    let reader = Brain::open(&root).expect("the Brain copy opens");

    // What to ask about, taken from the newest acts (the test's own reads, left out of the check).
    let pick = |sql: &'static str| one(&reader, sql).first().cloned().unwrap_or_default();
    let conversation = pick(
        "SELECT conversation FROM operational WHERE conversation IS NOT NULL ORDER BY seq DESC LIMIT 1",
    );
    let turn =
        pick("SELECT turn FROM operational WHERE turn IS NOT NULL ORDER BY seq DESC LIMIT 1");
    let participant =
        pick("SELECT actor FROM operational WHERE actor LIKE 'ent-%' ORDER BY seq DESC LIMIT 1");
    let act = pick("SELECT id FROM operational WHERE actor IS NOT NULL ORDER BY seq DESC LIMIT 1");
    for (what, id) in [
        ("conversation", &conversation),
        ("turn", &turn),
        ("participant", &participant),
    ] {
        assert!(!id.is_empty(), "the Brain copy has a {what} to ask about");
    }

    // Each moved op, with the arguments agents send it (`tools/load/mix.json`'s ops).
    let mut asked: Vec<(&str, Map<String, Value>)> = vec![
        ("kinds", args(json!({}))),
        ("capabilities", args(json!({}))),
        ("history", args(json!({"conversation": conversation}))),
        ("history", args(json!({"turn": turn}))),
        ("history", args(json!({"participant": participant}))),
        (
            "history",
            args(json!({"conversation": conversation, "limit": 5})),
        ),
        (
            "history",
            args(json!({"conversation": conversation, "view": "acts"})),
        ),
        (
            "history",
            args(json!({"conversation": conversation, "participant": participant})),
        ),
        ("history", args(json!({}))),
        (
            "owner_decisions",
            args(json!({"conversation": conversation})),
        ),
        ("governed", args(json!({}))),
        ("governed", args(json!({"kind": "rule", "q": "test"}))),
        ("sources", args(json!({}))),
        ("sources", args(json!({"q": "release", "limit": 5}))),
        (
            "source_history",
            args(json!({"collection": "col-none", "path": "a.md"})),
        ),
        (
            "source_links",
            args(json!({"collection": "col-none", "path": "a.md"})),
        ),
        ("read_source", args(json!({"ref": &act}))),
        (
            "read_source",
            args(json!({"collection": "col-none", "path": "a.md"})),
        ),
        ("search_sources", args(json!({"q": "release"}))),
        ("find", args(json!({"q": "release"}))),
        ("find", args(json!({"q": conversation}))),
        (
            "recall",
            args(json!({
                "work": "quasarnomatchtoken",
                "conversation": conversation
            })),
        ),
        // Every statement the knowledge channel, the Persona's name and the whole-Brain form read.
        (
            "recall",
            args(json!({
                "work": "the release record and its route",
                "conversation": conversation
            })),
        ),
        (
            "recall",
            args(json!({"work": "the release record and its route", "persona": "Builder"})),
        ),
        (
            "recall",
            args(json!({"work": "the release record and its route"})),
        ),
    ];
    for r in [&conversation, &turn, &participant, &act] {
        asked.push(("resolve", args(json!({"ref": r}))));
    }
    let dist = Path::new(env!("CARGO_TARGET_TMPDIR")).join("door-plans-dist");
    std::fs::create_dir_all(&dist).unwrap();
    let window = Window::new(&root, &dist);
    let mut answered = BTreeMap::<&str, (u32, u32)>::new();
    for (op, a) in &asked {
        let got = if object_worker_reads::MOVED.contains(op) {
            object_worker_reads::read(
                op,
                a,
                &reader,
                &window,
                &object_worker_reads::ReadIdentity::default(),
            )
        } else if source_reads::MOVED.contains(op) {
            source_reads::read(op, a, &reader, &window)
        } else {
            worker_reads::read(op, a, &reader, 1_764_340_000.0)
        };
        let e = answered.entry(op).or_default();
        match got {
            worker_reads::Read::Body(_) => e.0 += 1,
            worker_reads::Read::NotOwned
            | worker_reads::Read::Unavailable
            | worker_reads::Read::Busy => e.1 += 1,
        }
    }
    // A declared source makes the public `find` forward before its record half. Plan that half
    // directly as well: R5.2 owns acquired material, while this migration owns indexed entries.
    let _ = mentis_ops::find::record_hits(
        &reader,
        ReadClass::Agent,
        &mentis_ops::find::FindAsk {
            q: "release".to_owned(),
            limit: 40,
            here: None,
        },
    );

    // The one- and two-character form (migration 0008's gram index): a rare pair and a common letter.
    for q in ["qz", "e"] {
        let _ = mentis_ops::find::record_hits(
            &reader,
            ReadClass::Agent,
            &mentis_ops::find::FindAsk {
                q: q.to_owned(),
                limit: 40,
                here: None,
            },
        );
    }

    // M5's Conversation window, each of its forms, on the copy's largest Conversation: its
    // statements are in the trace, and what it costs there is printed for the record.
    let largest = largest_conversation(&root);
    window_on(&reader, &root, &largest);
    secondary_on(&reader, &window, &largest);
    turn_views_on(&reader, &window);
    whole_on(&reader, &window, &largest);
    let placed = pick(
        "SELECT l.link_to FROM entry l JOIN entry c ON c.id=l.link_to \
         WHERE l.link_relation='scoped-to' AND c.family='entry' \
           AND c.def_name='conversation' AND c.link_relation IS NULL \
           AND NOT EXISTS (SELECT 1 FROM entry s WHERE s.link_to=l.id \
                           AND s.link_relation='supersedes') \
         ORDER BY l.seq DESC LIMIT 1",
    );
    instructions_on(&reader, if placed.is_empty() { &largest } else { &placed });
    let linked = pick(
        "SELECT l.link_to FROM entry l JOIN entry c ON c.id=l.link_to \
         WHERE l.link_relation='linked-into' AND c.family='entry' \
           AND c.def_name='conversation' AND c.link_relation IS NULL \
           AND NOT EXISTS (SELECT 1 FROM entry s WHERE s.link_to=l.id \
                           AND s.link_relation='supersedes') \
         ORDER BY l.seq DESC LIMIT 1",
    );
    linked_on(&reader, if linked.is_empty() { &largest } else { &linked });
    responses_on(&reader, &largest);
    owed_on(&reader, &largest);
    current_work_on(&reader, &root, &participant);
    // The whole-Brain orientation: every Conversation and Kind is its answer, each read by index.
    let caller = mentis_server::orient::Caller {
        path: root.to_string_lossy().into_owned(),
        may: Vec::new(),
        session: false,
    };
    assert!(
        matches!(
            mentis_server::orient::read_whole(&reader, &caller, 1_764_340_000.0),
            worker_reads::Read::Body(_)
        ),
        "the whole-Brain orientation answers on the Brain copy"
    );

    let mut statements = BTreeMap::<String, u32>::new();
    for file in std::fs::read_dir(&trace).unwrap() {
        let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
        for line in text.lines() {
            let raw = line.splitn(3, '\t').nth(2).unwrap_or("");
            // The trace keeps 400 characters: one that long was cut, and is marked so.
            let cut = false;
            let sql = format!("{}{}", raw.trim(), if cut { " <cut>" } else { "" });
            let head = sql
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
            let own = sql.ends_with("ORDER BY seq DESC LIMIT 1")
                && sql.starts_with("SELECT ")
                && sql.contains(" FROM operational WHERE ")
                && !sql.contains('?');
            if (head == "SELECT" || head == "WITH") && !own {
                *statements.entry(sql).or_default() += 1;
            }
        }
    }
    assert!(
        statements.len() > 5,
        "the trace caught the door's statements: {statements:?}"
    );

    // The artifact ops' own statements run in the writer's transaction, which the read trace
    // doesn't see: each is planned as written (`artifacts::STATEMENTS`).
    for sql in mentis_server::artifacts::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And the Turn writers' (`turns::STATEMENTS`), which also read through `artifacts`' and run
    // `heads` for the render check's `about=` ids, as `check_rendering` does above.
    for sql in mentis_server::turns::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And the job scheduler's restart read (`jobs::STATEMENTS`).
    for sql in mentis_server::jobs::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // The lease writer's (`leases::STATEMENTS`): a run's end, a session's end, a newest run.
    for sql in mentis_server::leases::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // The owner's governance writes (`governance_writes::STATEMENTS`).
    for sql in mentis_server::governance_writes::STATEMENTS {
        statements.entry(sql.to_string()).or_default();
    }
    // The generic owner entry decisions (`entry_governance_writes::STATEMENTS`).
    for sql in mentis_server::entry_governance_writes::STATEMENTS {
        statements.entry(sql.to_string()).or_default();
    }
    // What a summary write reads of the record (`summary_writes::STATEMENTS`).
    for sql in mentis_server::summary_writes::STATEMENTS {
        statements.entry(sql.to_string()).or_default();
    }
    // The owner's governance reads (`governance::statements`).
    for sql in mentis_ops::governance::statements() {
        statements.entry(sql.to_owned()).or_default();
    }
    // The activity/Needs You reads added for the Python-free owner surface: exact requested
    // references through `ref_index`, and a run's acts through execution/caused-by indexes.
    for sql in mentis_server::INSPECT_STATEMENTS.iter().chain(&[
        mentis_ops::working::ACT_BY_ID,
        mentis_ops::working::ACTS_BY_EXECUTION,
        mentis_ops::working::ENDS_CAUSED_BY,
        mentis_ops::working_views::RUN_ACTS_SINCE,
    ]) {
        statements.entry((*sql).to_owned()).or_default();
    }
    // Whether the run a draft is checked for has asked a decision (`render_report::STATEMENTS`).
    for sql in mentis_ops::render_report::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And the choice `respond` asks from a reply (`mars::run_reply::STATEMENTS`).
    for sql in mentis_server::mars::run_reply::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And intake's resumption of everything (`resume_intake::STATEMENTS`).
    for sql in mentis_server::resume_intake::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And a managed request's acceptance (`message_context::STATEMENTS`).
    for sql in mentis_server::message_context::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And the session intake's (`session_work::STATEMENTS`).
    for sql in mentis_server::session_work::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And the session grant's (`session_grant::STATEMENTS`): every Participant, their versions,
    // and `bindable_problem`'s reasons, by actor, execution, act or definition.
    for sql in mentis_server::session_grant::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    for sql in mentis_server::turns::INPUT_STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And the fills' (`turns::FILL_STATEMENTS`): a block's sets and members, its post's line, and
    // every timer set for time spent (`def_name`-indexed).
    for sql in mentis_server::turns::FILL_STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And `record_outcome`'s (`turns::OUTCOME_STATEMENTS`): the record's challenges, the links
    // that close one, and whether a carrier was ever delivered anything.
    for sql in mentis_server::turns::OUTCOME_STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And the learning reading's (`learning::STATEMENTS`): the establishing Relations, and the
    // links of one, for the adopted material a claim's words could touch.
    for sql in mentis_server::learning::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And review evidence's completion reconciliation. Point and caused-by reads are already in
    // `artifacts::STATEMENTS`; these completion-specific reads are all act/relation indexed.
    for sql in mentis_server::turns::REVIEW_STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And thread placement's one read, scoped to the target's Conversation.
    for sql in mentis_server::turns::PLACEMENT_STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And the material ladder's challenge resolution and FTS-scoped adoption home lookup.
    for sql in mentis_server::turns::LADDER_STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And workflow changes (`change_workflow::STATEMENTS`).
    for sql in mentis_server::change_workflow::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And conversation interactions: a reactor's changes on one Turn (`anchors::STATEMENTS`) and
    // a line's point reads (`versions::STATEMENTS`).
    for sql in mentis_server::anchors::STATEMENTS
        .into_iter()
        .chain(mentis_server::versions::STATEMENTS)
        .chain(mentis_server::entry_writes::STATEMENTS)
    {
        statements.entry(sql.to_owned()).or_default();
    }
    // And native resumption (`resumption::STATEMENTS`): who awaits a request, by the reference
    // index and the acts written after its mark. Its other reads are `artifacts`' point reads.
    for sql in mentis_server::resumption::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // The liveness pass (`supervision::STATEMENTS`): the newest requests and the owner's
    // newest word on supervision, both by the act index, each bounded by its LIMIT.
    for sql in mentis_server::supervision::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // A hold that invalidated a request's execution context since its newest run
    // (`mars::continuity::INVALIDATING_HOLDS`): by `caused_by`, then act and seq.
    statements
        .entry(mentis_server::mars::continuity::INVALIDATING_HOLDS.to_owned())
        .or_default();
    // And what work requires, read against the record (`work_routing::STATEMENTS`): the owner's
    // verdicts naming a request, by the reference index and the acts after its mark.
    for sql in mentis_server::work_routing::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And a native Magnet activation's atomic commit: claim and stable-key candidates are bounded
    // by act, an ordinary operation key by actor, and every other read is a point or chain-head look.
    for sql in mentis_server::front::activate::NATIVE_COMMIT_STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // The served Brain's instance binding is fixed at startup from its latest restore marker.
    statements
        .entry(mentis_server::front::brain::LAST_RESTORE.to_owned())
        .or_default();
    for sql in mentis_server::handlers::magnet_collection::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    for sql in mentis_server::handlers::magnet_perspective::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // Exchange closure reads are point-, relation-, act- or conversation-indexed. The three
    // chain-head counts above are whole-chain because Python's manifest defines them that way.
    for sql in mentis_server::handlers::export::STATEMENTS {
        statements.entry((*sql).to_owned()).or_default();
    }
    for sql in mentis_server::front::perspective::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // The post door's own positions.
    for sql in mentis_server::front::post::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // The agent post's own reads, and the dispatch reads it shares: the declared runtime default,
    // the whole-Brain destination, quota and sign-in holds, and the standing suitability a judged
    // default is selected against.
    for sql in mentis_server::agent_post::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    for sql in mentis_server::agent_post_reply::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    for sql in mentis_server::agent_post_intake::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    for sql in mentis_server::fluid_commands::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    for sql in mentis_server::RESPONSE_WRITE_STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // The owner's Conversation commands: one Conversation's state, provisional-name and work acts.
    for sql in mentis_server::conversation_commands::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // The owner's permanent deletion: its inventory, impact, tombstone and cleanup reads.
    for sql in mentis_ops::erasure::STATEMENTS
        .into_iter()
        .chain(mentis_server::conversation_erasure::STATEMENTS)
    {
        statements.entry(sql.to_owned()).or_default();
    }
    for sql in mentis_server::operation_void::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    for sql in mentis_server::handlers::form_reads::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    for sql in [
        mentis_server::mars::admission::RUNTIME_DEFAULTS_READ,
        mentis_server::mars::admission::ENTRIES_OF_KIND,
        mentis_server::mars::quota::READ,
        mentis_server::mars::model::STANDING_READ,
        mentis_server::mars::capacity_policy::READ,
        mentis_server::mars::capacity_policy::READ_AT,
    ] {
        statements.entry(sql.to_owned()).or_default();
    }
    // A binding's connector comes only from this collection's indexed declaration candidates.
    for sql in mentis_server::source_bindings::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // Source declarations and revisions are bounded to their indexed act families.
    for sql in mentis_server::source_records::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // The Source worker reads: the same act families, and one source's Admissions through the
    // partial source index.
    for sql in mentis_server::source_reads::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // A sweep replays only its source's Admissions through the partial source index.
    for sql in mentis_server::source_sweep::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // Source attribution is a primary-key point read before owner-started background work.
    for sql in mentis_server::front::source::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // Scheduled Magnet discovery: latest author by Magnet Conversation, then due key by actor.
    for sql in mentis_server::magnet_due::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // A recalled material entry reaches its recording act by candidate id and the act's unique id.
    for sql in mentis_ops::recall::STATEMENTS.iter().copied().flatten() {
        statements.entry((*sql).to_owned()).or_default();
    }
    // The governance composer: what a run is told governs it, keyed by its Conversation, its
    // Persona and the material placed or named; and the Conversation's orientation.
    for sql in mentis_ops::compose::STATEMENTS.iter().copied().flatten() {
        statements.entry((*sql).to_owned()).or_default();
    }
    // What a run is told of its last reply's rendering: three reads of its own Conversation.
    for sql in mentis_server::mars::owed::STATEMENTS {
        statements.entry((*sql).to_owned()).or_default();
    }
    // The delivery record of a native run: its end act by id, and its supplied audit by execution.
    for sql in mentis_server::mars::governance::STATEMENTS {
        statements.entry((*sql).to_owned()).or_default();
    }
    // Brief's record composition and the door's own reads.
    for sql in mentis_ops::brief::STATEMENTS
        .iter()
        .chain(mentis_server::brief_op::STATEMENTS)
    {
        statements.entry((*sql).to_owned()).or_default();
    }
    // `work_overview`'s direct Conversation-kind lookup. Its kept model's indexed build and tail
    // statements are registered below with the rest of `current_work`.
    for sql in mentis_server::work_overview_op::STATEMENTS {
        statements.entry((*sql).to_owned()).or_default();
    }
    // `history`'s posts view.
    for sql in mentis_ops::history_posts::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // A Turn view's delivery reads (thread and Turn views).
    for sql in mentis_ops::views::DELIVERY_STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // What a flow (a thread, a batch, the linked Turns) reads of all its Turns at once.
    for sql in mentis_ops::views::FLOW_STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // What a Turn view reads beyond its row and acts, whether a reply would continue work, and
    // the whole read's Turns.
    for sql in mentis_ops::turn_parts::STATEMENTS
        .iter()
        .chain(&mentis_ops::continuation::STATEMENTS)
        .chain(&mentis_ops::conversation_whole::STATEMENTS)
    {
        statements.entry((*sql).to_owned()).or_default();
    }
    // Model evidence report's indexed operational reads.
    for sql in mentis_ops::evidence::STATEMENTS {
        statements.entry((*sql).to_owned()).or_default();
    }
    // A Work's lineage totals: the `regards` links to a member's targets and from the Work, by
    // the link indexes (its act, caused-by and reference-index reads are evidence's).
    for sql in mentis_ops::lineage::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // 3D Brain reads (`/api/space` and `/api/space/said`).
    for sql in mentis_ops::space::STATEMENTS {
        statements.entry((*sql).to_owned()).or_default();
    }
    // `/api/work` from a model that has fallen behind: whether a deletion was written since.
    for sql in mentis_server::handlers::work::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // Manage Brain overview (`/api/brain/overview`).
    for sql in mentis_ops::brain_overview::STATEMENTS {
        statements.entry((*sql).to_owned()).or_default();
    }
    // CurrentWork's kept substrate refreshes one Conversation's expectation tail by its scoped
    // sequence index; register it before a public brief can rely on the view.
    statements
        .entry(mentis_ops::working_views::CONVERSATION_WORK_SINCE.to_owned())
        .or_default();
    // Personas, conversation instructions, and participant management reads in the writer job.
    for sql in mentis_server::persona_writes::STATEMENTS {
        statements.entry(sql.to_owned()).or_default();
    }
    // And the op key's look, which every keyed write asks, and `contribute` asks of the Brain's
    // Contributions Conversation (`opkeys::find`).
    statements
        .entry(mentis_record::write::opkeys::BY_KEY.to_owned())
        .or_default();

    let mut scans = Vec::new();
    let mut fts_plans = 0;
    let mut checked = 0;
    for sql in statements.keys() {
        if sql.ends_with(" <cut>") {
            // The trace keeps 400 characters of a statement, as Python's does: not whole, so not
            // plannable here. Counted, and named if one ever scans in a shorter form.
            continue;
        }
        let lines = plan(&reader, sql).unwrap_or_else(|e| panic!("EXPLAIN failed: {e}\n{sql}"));
        checked += 1;
        let bad: Vec<&String> = lines
            .iter()
            .filter(|l| scans_chained(l) || walks_history(sql, l))
            .collect();
        if !bad.is_empty() && !ALLOWED.iter().any(|(s, _)| sql.starts_with(s)) {
            scans.push(format!(
                "{sql}\n    {}",
                bad.iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join("\n    ")
            ));
        }
        if sql.contains("entry_fts") && sql.contains(" MATCH ") {
            assert!(
                lines.iter().any(|line| {
                    line.contains("VIRTUAL TABLE INDEX")
                        && (line.contains("entry_fts") || line.contains("SCAN f"))
                }),
                "find's broad retrieval did not select an FTS virtual index:\n{sql}\n    {}",
                lines.join("\n    ")
            );
            fts_plans += 1;
        }
        if sql.contains("FROM operational e WHERE e.act = 'expectation-recorded'")
            && sql.contains("json_each(e.detail, '$.material')")
        {
            assert!(
                lines.iter().any(|line| {
                    line.contains("idx_operational_caused_by") && line.contains("caused_by=?)")
                }),
                "an answered adoption request must not search every expectation-met act:\n{sql}\n    {}",
                lines.join("\n    ")
            );
        }
    }
    println!("ops answered/forwarded: {answered:?}");
    println!(
        "{checked} of {} distinct statements planned",
        statements.len()
    );
    assert!(
        scans.is_empty(),
        "whole-table reads at the door:\n{}",
        scans.join("\n")
    );
    assert!(fts_plans > 0, "find's FTS statement was traced and planned");
}
