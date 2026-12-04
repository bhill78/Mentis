use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mentis_record::write::{Writer, WriterConfig};
use mentis_record::{Brain, BrainOpener, Flow, Param, ReadClass, RecordReader};
use mentis_server::{
    source_acquisition, source_bindings, source_filesystem, source_records, source_service,
    source_sweep,
};
use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn brain() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("source-sweep-{}-{serial}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON");
    let made = std::process::Command::new(exe)
        .arg("-c")
        .arg(
            "import sys\n\
             from mentis.api import create_corpus\n\
             from mentis.conversation import Conversations\n\
             c = create_corpus(sys.argv[1])\n\
             Conversations(c)\n\
             c.close()",
        )
        .arg(&root)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    root
}

fn digest(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn observation(object: &str, digest: &str, size: usize) -> Map<String, Json> {
    serde_json::json!({
        "object": object, "state": "present", "retention": "held",
        "digest": digest, "size": size, "payload_type": "text/plain",
        "encoding": {"bom": null, "utf8_strict": true, "nul": false, "text": true},
        "relations": [], "native": {}
    })
    .as_object()
    .unwrap()
    .clone()
}

async fn http(address: std::net::SocketAddr, method: &str, path: &str, body: &str) -> Json {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let content = if method == "POST" {
        format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        )
    } else {
        String::new()
    };
    stream
        .write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Mentis-Client: 1\r\n{content}Connection: close\r\n\r\n{body}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let split = answer
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    assert!(
        answer.starts_with(b"HTTP/1.1 200 OK"),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    serde_json::from_slice(&answer[split..]).unwrap()
}

async fn run_to_end(address: std::net::SocketAddr, collection: &str, initial: Json) -> Json {
    let mut view = initial;
    for _ in 0..500 {
        if view["state"] != "running" {
            return view;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        view = http(
            address,
            "GET",
            &format!("/api/sources/{collection}/run"),
            "",
        )
        .await["run"]
            .clone();
    }
    panic!("Source run did not end: {view}")
}

#[test]
fn native_sweep_atomically_records_admissions_act_links_and_absence() {
    let root = brain();
    let data = b"source bytes";
    let digest = digest(data);
    let blob = root
        .join("artifacts")
        .join("sha256")
        .join(&digest[..2])
        .join(&digest);
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::write(&blob, data).unwrap();

    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let first_observations = vec![observation("notes/a.txt", &digest, data.len())];
    let first_root = root.clone();
    let first = writer
        .run(move |tx| {
            source_sweep::apply_plain(
                tx,
                &first_root,
                1_795_000_000.25,
                "filesystem:col-test",
                "col-test",
                "filesystem",
                &first_observations,
                |_| true,
                &BTreeSet::new(),
                &serde_json::json!({
                    "declaration": "opr-declared", "revision": null, "within": null
                }),
                serde_json::json!({"binding": "bnd-test", "plan": "plan-test"})
                    .as_object()
                    .unwrap()
                    .clone(),
                "ent-owner",
                Some("unattributed-local-request"),
            )
        })
        .unwrap();
    assert_eq!(first.admitted.len(), 1);
    assert_eq!(first.diff.admit[0].action, "new");

    let second_root = root.clone();
    let second = writer
        .run(move |tx| {
            source_sweep::apply_plain(
                tx,
                &second_root,
                1_795_000_100.25,
                "filesystem:col-test",
                "col-test",
                "filesystem",
                &[],
                |_| true,
                &BTreeSet::new(),
                &serde_json::json!({
                    "declaration": "opr-declared", "revision": null, "within": null
                }),
                Map::new(),
                "ent-owner",
                Some("unattributed-local-request"),
            )
        })
        .unwrap();
    assert_eq!(second.diff.absent, ["notes/a.txt"]);
    assert_eq!(second.admitted.len(), 1);
    let reader = Brain::open(&root).unwrap();
    let mut scope = reader.read_scope(ReadClass::Connector).unwrap();
    let latest = source_sweep::latest(&mut *scope, "filesystem:col-test").unwrap();
    assert_eq!(latest["notes/a.txt"].admission, second.admitted[0]);
    assert_eq!(latest["notes/a.txt"].observation["state"], "absent");
    drop(scope);

    const PRODUCED: &str = "SELECT COUNT(*) FROM entry INDEXED BY idx_entry_link_from \
        WHERE link_from = ?1 AND link_relation = 'produced'";
    let mut scope = reader.read_scope(ReadClass::Connector).unwrap();
    let mut links = 0;
    scope
        .query(PRODUCED, &[Param::Text(&second.act)], &mut |row| {
            links = row.value(0)?.integer().unwrap_or_default();
            Ok(Flow::Stop)
        })
        .unwrap();
    assert_eq!(links, 1);
    drop(scope);
    drop(reader);
    drop(writer);
    task.join();
}

#[test]
fn native_folder_survey_is_retained_recorded_and_optionally_extracted() {
    let root = brain();
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "source-acquisition-input-{}-{}",
        std::process::id(),
        root.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("paper.pdf"), b"%PDF-1.4\nnot a complete PDF").unwrap();
    let survey = source_filesystem::survey(
        &folder,
        &source_filesystem::Scope {
            include: vec!["*".into()],
            exclude: vec![],
        },
        &BTreeMap::new(),
        &BTreeMap::new(),
        &BTreeMap::new(),
        source_filesystem::Bounds {
            files: 10,
            staged_bytes: 1024,
        },
    )
    .unwrap();
    source_acquisition::retain(&root, &survey).unwrap();

    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let apply_root = root.clone();
    let applied = writer
        .run(move |tx| {
            source_acquisition::apply(
                tx,
                &apply_root,
                1_795_000_200.25,
                "filesystem:col-folder",
                "col-folder",
                &survey,
                &serde_json::json!({
                    "declaration": "opr-declared", "revision": null, "within": null
                }),
                serde_json::json!({"binding": "bnd-folder", "plan": "plan-folder"})
                    .as_object()
                    .unwrap()
                    .clone(),
                "ent-owner",
                Some("unattributed-local-request"),
            )
        })
        .unwrap();
    assert_eq!(applied.diff.admit[0].observation["object"], "paper.pdf");
    assert_eq!(
        applied.diff.admit[0].observation["payload_type"],
        "application/pdf"
    );
    let extracted = source_acquisition::extract_admitted_pdfs(&root, &applied);
    assert_eq!(extracted.len(), 1);
    assert!(extracted[0].result.is_ok());
    drop(writer);
    task.join();
}

#[test]
fn optional_web_survey_is_verified_retained_and_recorded_only_by_rust() {
    if std::env::var_os("MENTIS_CAPABILITY_HOST").is_none() {
        return;
    }
    let root = brain();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let options = serde_json::json!({
        "urls": ["https://e.example/"], "depth": 0
    })
    .as_object()
    .unwrap()
    .clone();
    let (collection, _) = writer
        .run(move |tx| {
            source_records::append_declaration(
                tx,
                1_795_000_250.25,
                "ent-owner",
                Some("unattributed-local-request"),
                "Optional web",
                "web",
                &["*".into()],
                &[],
                Some(&options),
            )
        })
        .unwrap();
    let reader = Brain::open(&root).unwrap();
    let plans = Mutex::new(source_acquisition::Plans::production());
    let planned = source_service::plan_existing_web(
        &reader,
        &root,
        &plans,
        1_795_000_251.25,
        &collection,
        None,
        None,
    )
    .unwrap();
    assert_eq!(planned["counts"]["new"], 1, "{planned}");
    assert_eq!(planned["at"]["pages"], 1);
    let plan = planned["plan"].as_str().unwrap();
    let swept = source_service::sweep_existing_web_because(
        &reader,
        &writer,
        &root,
        &plans,
        1_795_000_252.25,
        &collection,
        plan,
        "ent-owner",
        Some("unattributed-local-request"),
        false,
        None,
        "a confirmed Bulk Source sweep",
    )
    .unwrap();
    assert_eq!(
        swept["admitted_by_action"]["new"],
        serde_json::json!(["example/one"])
    );
    let mut scope = reader.read_scope(ReadClass::Connector).unwrap();
    let latest = source_sweep::latest(&mut *scope, &format!("web:{collection}")).unwrap();
    let digest = latest["example/one"].observation["digest"]
        .as_str()
        .unwrap();
    assert_eq!(
        std::fs::read(
            root.join("artifacts")
                .join("sha256")
                .join(&digest[..2])
                .join(digest)
        )
        .unwrap(),
        b"optional web source\n"
    );
    drop(scope);

    let planned = source_service::plan_existing_web(
        &reader,
        &root,
        &plans,
        1_795_000_253.25,
        &collection,
        None,
        None,
    )
    .unwrap();
    assert_eq!(planned["unchanged"], 1, "{planned}");
    let scheduled = source_service::sweep_existing_web_because(
        &reader,
        &writer,
        &root,
        &plans,
        1_795_000_254.25,
        &collection,
        planned["plan"].as_str().unwrap(),
        "ent-owner",
        Some("scheduled:magnet-due"),
        false,
        None,
        "its Magnet's collection was due on the schedule its configuration sets",
    )
    .unwrap();
    let mut scope = reader.read_scope(ReadClass::Connector).unwrap();
    let mut provenance = None;
    scope
        .query(
            "SELECT because, detail FROM operational WHERE id = ?1",
            &[Param::Text(scheduled["act"].as_str().unwrap())],
            &mut |row| {
                provenance = Some((
                    row.value(0)?.text().map(str::to_owned),
                    row.value(1)?.text().map(str::to_owned),
                ));
                Ok(Flow::Stop)
            },
        )
        .unwrap();
    let (because, detail) = provenance.unwrap();
    assert_eq!(
        because.as_deref(),
        Some("its Magnet's collection was due on the schedule its configuration sets")
    );
    let detail: Json = serde_json::from_str(detail.as_deref().unwrap()).unwrap();
    assert_eq!(detail["written_by"], "scheduled:magnet-due");
    drop(scope);
    drop(reader);
    drop(writer);
    task.join();
}

#[test]
fn optional_git_survey_uses_the_instance_binding_and_records_git_provenance() {
    if std::env::var_os("MENTIS_CAPABILITY_HOST").is_none() {
        return;
    }
    let root = brain();
    let repository = root.parent().unwrap().join(format!(
        "optional-git-{}-{}",
        std::process::id(),
        root.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&repository);
    std::fs::create_dir_all(&repository).unwrap();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let options = serde_json::json!({"ref": "main", "commits": 0})
        .as_object()
        .unwrap()
        .clone();
    let (collection, _) = writer
        .run(move |tx| {
            source_records::append_declaration(
                tx,
                1_795_000_260.25,
                "ent-owner",
                Some("unattributed-local-request"),
                "Optional Git",
                "git",
                &["*".into()],
                &[],
                Some(&options),
            )
        })
        .unwrap();
    let reader = Brain::open(&root).unwrap();
    let corpus = reader.corpus_id().to_owned();
    source_bindings::bind(
        &root,
        &corpus,
        &collection,
        "git",
        &repository,
        source_bindings::Kind::Folder,
        Some("unattributed-local-request"),
        None,
    )
    .unwrap();
    let plans = Mutex::new(source_acquisition::Plans::production());
    let planned = source_service::plan_existing_local(
        &reader,
        &root,
        &plans,
        1_795_000_261.25,
        &collection,
        BTreeMap::new(),
        BTreeMap::new(),
        None,
        None,
    )
    .unwrap();
    assert_eq!(planned["counts"]["new"], 1, "{planned}");
    assert_eq!(planned["at"]["head"], "def");
    let swept = source_service::sweep_existing_local_because(
        &reader,
        &writer,
        &root,
        &plans,
        1_795_000_262.25,
        &collection,
        planned["plan"].as_str().unwrap(),
        "ent-owner",
        Some("unattributed-local-request"),
        BTreeMap::new(),
        BTreeMap::new(),
        false,
        None,
        "a confirmed Bulk Source sweep",
        None,
    )
    .unwrap();
    assert_eq!(
        swept["admitted_by_action"]["new"],
        serde_json::json!(["note.txt"])
    );
    let mut scope = reader.read_scope(ReadClass::Connector).unwrap();
    let latest = source_sweep::latest(&mut *scope, &format!("git:{collection}")).unwrap();
    assert_eq!(latest["note.txt"].observation["connector"], "git");
    drop(scope);
    drop(reader);
    drop(writer);
    task.join();
}

#[test]
fn optional_sqlite_preview_counts_rows_and_preserves_relational_metadata() {
    if std::env::var_os("MENTIS_CAPABILITY_HOST").is_none() {
        return;
    }
    let root = brain();
    let database = root.parent().unwrap().join(format!(
        "optional-sqlite-{}-{}.db",
        std::process::id(),
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&database, b"fixture").unwrap();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let (collection, _) = writer
        .run(|tx| {
            source_records::append_declaration(
                tx,
                1_795_000_270.25,
                "ent-owner",
                Some("unattributed-local-request"),
                "Optional SQLite",
                "sqlite",
                &["*".into()],
                &[],
                Some(&Map::new()),
            )
        })
        .unwrap();
    let reader = Brain::open(&root).unwrap();
    let corpus = reader.corpus_id().to_owned();
    source_bindings::bind(
        &root,
        &corpus,
        &collection,
        "sqlite",
        &database,
        source_bindings::Kind::File,
        Some("unattributed-local-request"),
        None,
    )
    .unwrap();
    let plans = Mutex::new(source_acquisition::Plans::production());
    let planned = source_service::plan_existing_local(
        &reader,
        &root,
        &plans,
        1_795_000_271.25,
        &collection,
        BTreeMap::new(),
        BTreeMap::new(),
        None,
        None,
    )
    .unwrap();
    assert_eq!(planned["counts"]["new"], 3, "{planned}");
    assert_eq!(planned["counts"]["schema_new"], 1, "{planned}");
    assert_eq!(planned["coverage"]["items"], "complete");
    assert_eq!(planned["capture_semantics"], "a deterministic SQLite test capture");
    drop(reader);
    drop(writer);
    task.join();
}

#[test]
fn a_failed_new_draft_keeps_neither_declaration_nor_active_binding() {
    let root = brain();
    let folder = root.parent().unwrap().join(format!(
        "source-new-rollback-{}-{}",
        std::process::id(),
        root.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("missing.txt"), b"not retained").unwrap();
    let mut survey = source_filesystem::survey(
        &folder,
        &source_filesystem::Scope {
            include: vec!["*".into()],
            exclude: vec![],
        },
        &BTreeMap::new(),
        &BTreeMap::new(),
        &BTreeMap::new(),
        source_filesystem::Bounds {
            files: 10,
            staged_bytes: 1024,
        },
    )
    .unwrap();
    // Make custody fail inside `apply`, after the prepared binding was published: there are no
    // staged bytes and no held blob for the observation the preview still names.
    survey.bytes.clear();
    let reader = Brain::open(&root).unwrap();
    let corpus = reader.corpus_id().to_owned();
    let draft = "draft-rollback";
    let plans = Mutex::new(source_acquisition::Plans::production());
    let plan = plans
        .lock()
        .unwrap()
        .remember(
            1_795_000_250.25,
            source_acquisition::Basis {
                corpus: corpus.clone(),
                source: format!("filesystem:{draft}"),
                collection: draft.into(),
                declaration: draft.into(),
                binding: "bnd-000000000000".into(),
                scope_act: draft.into(),
                scope: serde_json::json!({
                    "draft": true, "draft_root": folder.to_string_lossy(), "name": "Rollback",
                    "include": ["*"], "exclude": [], "act": null, "revision": null
                }),
            },
            serde_json::json!({"sensitive_decisions": {}, "category_decisions": {}}),
            survey,
            &BTreeMap::new(),
        )
        .unwrap();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let error = source_service::acquire_new(
        &reader,
        &writer,
        &root,
        &plans,
        1_795_000_251.25,
        draft,
        &plan.id,
        "ent-owner",
        Some("unattributed-local-request"),
        None,
    )
    .unwrap_err();
    assert!(
        error.contains("held") || error.contains("possession"),
        "{error}"
    );
    let mut scope = reader.read_scope(ReadClass::Connector).unwrap();
    assert!(
        source_records::declarations(&mut *scope)
            .unwrap()
            .is_empty()
    );
    let bindings: Json =
        serde_json::from_slice(&std::fs::read(source_bindings::store_path(&root)).unwrap())
            .unwrap();
    assert_eq!(bindings[&corpus].as_object().unwrap().len(), 0);
    assert_eq!(
        plans.lock().unwrap().len(),
        1,
        "the refused preview remains retryable"
    );
    drop(scope);
    drop(reader);
    drop(writer);
    task.join();
}

#[test]
fn existing_bound_folder_gets_a_native_indexed_preview() {
    let root = brain();
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "source-service-input-{}-{}",
        std::process::id(),
        root.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("note.md"), b"[another](other.md)").unwrap();

    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let (collection, declaration) = writer
        .run(|tx| {
            source_records::append_declaration(
                tx,
                1_795_000_300.25,
                "ent-owner",
                Some("unattributed-local-request"),
                "Notes",
                "filesystem",
                &["*".into()],
                &[],
                None,
            )
        })
        .unwrap();
    source_bindings::bind(
        &root,
        writer.corpus_id(),
        &collection,
        "filesystem",
        &folder,
        source_bindings::Kind::Folder,
        Some("unattributed-local-request"),
        None,
    )
    .unwrap();
    let reader = Brain::open(&root).unwrap();
    let plans = Mutex::new(source_acquisition::Plans::production());
    let preview = source_service::plan_existing(
        &reader,
        &root,
        &plans,
        1_795_000_301.25,
        &collection,
        BTreeMap::new(),
        BTreeMap::new(),
        None,
    )
    .unwrap();
    assert_eq!(preview["collection"], collection);
    assert_eq!(preview["name"], "Notes");
    assert_eq!(preview["scope"]["declaration"], declaration);
    assert_eq!(preview["counts"]["new"], 1);
    assert_eq!(preview["links"]["links_to"], 1);
    assert_eq!(preview["binding_changed"], false);
    assert_eq!(plans.lock().unwrap().len(), 1);
    let swept = source_service::sweep_existing(
        &reader,
        &writer,
        &root,
        &plans,
        1_795_000_302.25,
        &collection,
        preview["plan"].as_str().unwrap(),
        "ent-owner",
        Some("unattributed-local-request"),
        BTreeMap::new(),
        BTreeMap::new(),
        false,
        None,
    )
    .unwrap();
    assert_eq!(swept["admitted"].as_array().unwrap().len(), 1);
    assert_eq!(
        swept["admitted_by_action"]["new"],
        serde_json::json!(["note.md"])
    );
    assert!(plans.lock().unwrap().is_empty());
    std::fs::write(folder.join("note.md"), b"scheduled change").unwrap();
    let scheduled_plan = source_service::plan_existing(
        &reader,
        &root,
        &plans,
        1_795_000_302.5,
        &collection,
        BTreeMap::new(),
        BTreeMap::new(),
        None,
    )
    .unwrap();
    let scheduled = source_service::sweep_existing_because(
        &reader,
        &writer,
        &root,
        &plans,
        1_795_000_302.75,
        &collection,
        scheduled_plan["plan"].as_str().unwrap(),
        "ent-owner",
        Some("scheduled:magnet-due"),
        BTreeMap::new(),
        BTreeMap::new(),
        false,
        None,
        "its Magnet's collection was due on the schedule its configuration sets",
    )
    .unwrap();
    assert_eq!(
        scheduled["admitted_by_action"]["changed"],
        serde_json::json!(["note.md"])
    );
    let mut scope = reader.read_scope(ReadClass::Connector).unwrap();
    let mut provenance = None;
    scope
        .query(
            "SELECT because, detail FROM operational WHERE id = ?1",
            &[Param::Text(scheduled["act"].as_str().unwrap())],
            &mut |row| {
                provenance = Some((
                    row.value(0)?.text().map(str::to_owned),
                    row.value(1)?.text().map(str::to_owned),
                ));
                Ok(Flow::Stop)
            },
        )
        .unwrap();
    let (because, detail) = provenance.unwrap();
    assert_eq!(
        because.as_deref(),
        Some("its Magnet's collection was due on the schedule its configuration sets")
    );
    assert_eq!(
        serde_json::from_str::<Json>(detail.as_deref().unwrap()).unwrap()["written_by"],
        "scheduled:magnet-due"
    );
    drop(scope);
    let stale = source_service::plan_existing(
        &reader,
        &root,
        &plans,
        1_795_000_303.25,
        &collection,
        BTreeMap::new(),
        BTreeMap::new(),
        None,
    )
    .unwrap();
    let mut scope = reader.read_scope(ReadClass::Connector).unwrap();
    let declared = source_records::declaration(&mut *scope, &collection)
        .unwrap()
        .unwrap();
    let effective = source_records::effective_scope(&mut *scope, &collection)
        .unwrap()
        .unwrap();
    drop(scope);
    writer
        .run(move |tx| {
            source_records::append_revision(
                tx,
                1_795_000_304.25,
                &declared,
                &effective,
                "ent-owner",
                Some("unattributed-local-request"),
                &["*".into()],
                &["other".into()],
                &Map::new(),
                None,
            )
        })
        .unwrap();
    assert!(
        source_service::sweep_existing(
            &reader,
            &writer,
            &root,
            &plans,
            1_795_000_305.25,
            &collection,
            stale["plan"].as_str().unwrap(),
            "ent-owner",
            Some("unattributed-local-request"),
            BTreeMap::new(),
            BTreeMap::new(),
            false,
            None,
        )
        .unwrap_err()
        .contains("scope changed")
    );
    assert_eq!(plans.lock().unwrap().len(), 1);
    drop(reader);
    drop(writer);
    task.join();
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_folder_plan_and_sweep_stay_native_through_the_public_routes() {
    let root = brain();
    let folder = root.parent().unwrap().join(format!(
        "source-front-input-{}-{}",
        std::process::id(),
        root.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("note.txt"), b"native source route").unwrap();

    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let ((collection, _), (web_collection, _)) = writer
        .run(|tx| {
            let folder = source_records::append_declaration(
                tx,
                1_795_000_400.25,
                "ent-owner",
                Some("unattributed-local-request"),
                "Native route",
                "filesystem",
                &["*".into()],
                &[],
                None,
            )?;
            let options = serde_json::json!({
                "urls": ["https://e.example/"], "depth": 0
            })
            .as_object()
            .unwrap()
            .clone();
            let web = source_records::append_declaration(
                tx,
                1_795_000_401.25,
                "ent-owner",
                Some("unattributed-local-request"),
                "Optional web route",
                "web",
                &["*".into()],
                &[],
                Some(&options),
            )?;
            Ok((folder, web))
        })
        .unwrap();
    source_bindings::bind(
        &root,
        writer.corpus_id(),
        &collection,
        "filesystem",
        &folder,
        source_bindings::Kind::Folder,
        Some("unattributed-local-request"),
        None,
    )
    .unwrap();
    drop(writer);
    task.join();

    let reader = Brain::open(&root).unwrap();
    let mut scope = reader.read_scope(ReadClass::Connector).unwrap();
    let mut actor = None;
    scope
        .query(
            "SELECT id FROM entry WHERE def_name = 'participant' ORDER BY seq LIMIT 1",
            &[],
            &mut |row| {
                actor = row.value(0)?.text().map(str::to_owned);
                Ok(Flow::Stop)
            },
        )
        .unwrap();
    drop(scope);
    let actor = actor.unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(
        credential,
        r#"{"format":1,"install":"native","mode":"trusted-local","sessions":[]}"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("dist")).unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = mentis_server::front::Config {
        brain: root.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream: upstream.local_addr().unwrap(),
        dist: root.join("dist"),
        route_table: None,
        secret: "source-front-test".into(),
        drain_limit: Duration::from_secs(2),
        mars: vec!["no-mars-here".into()],
        lanes: None,
        public_origin: None,
        workspace: root.clone(),
    };
    let running = mentis_server::front::start_with(config, Arc::new(reader))
        .await
        .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());
    // The front's existing grant mirror locates Python once at start. Close that expected private
    // connection; Source plan/sweep must create no further Python connection.
    let (mirror, _) = tokio::time::timeout(Duration::from_secs(1), upstream.accept())
        .await
        .unwrap()
        .unwrap();
    drop(mirror);

    let initial = http(
        address,
        "POST",
        "/api/sources/plan",
        &serde_json::json!({"collection": collection}).to_string(),
    )
    .await;
    let planned = run_to_end(address, &collection, initial).await;
    assert_eq!(planned["state"], "done", "{planned}");
    assert_eq!(planned["result"]["counts"]["new"], 1);
    let plan = planned["result"]["plan"].as_str().unwrap();
    let initial = http(
        address,
        "POST",
        "/api/sources/sweep",
        &serde_json::json!({
            "collection": collection, "plan": plan, "by": actor,
            "acknowledge_binding_change": false
        })
        .to_string(),
    )
    .await;
    let swept = run_to_end(address, &collection, initial).await;
    assert_eq!(swept["state"], "done", "{swept}");
    assert_eq!(
        swept["result"]["admitted_by_action"]["new"],
        serde_json::json!(["note.txt"])
    );

    if std::env::var_os("MENTIS_CAPABILITY_HOST").is_some() {
        let initial = http(
            address,
            "POST",
            "/api/sources/plan",
            &serde_json::json!({"collection": web_collection}).to_string(),
        )
        .await;
        let planned = run_to_end(address, &web_collection, initial).await;
        assert_eq!(planned["state"], "done", "{planned}");
        assert_eq!(planned["result"]["counts"]["new"], 1);
        let plan = planned["result"]["plan"].as_str().unwrap();
        let initial = http(
            address,
            "POST",
            "/api/sources/sweep",
            &serde_json::json!({
                "collection": web_collection, "plan": plan, "by": actor,
                "acknowledge_binding_change": false
            })
            .to_string(),
        )
        .await;
        let swept = run_to_end(address, &web_collection, initial).await;
        assert_eq!(swept["state"], "done", "{swept}");
        assert_eq!(
            swept["result"]["admitted_by_action"]["new"],
            serde_json::json!(["example/one"])
        );
    }

    let initial = http(
        address,
        "POST",
        "/api/sources/plan",
        &serde_json::json!({
            "collection": collection,
            "scope": {"include": ["*"], "exclude": ["note.txt"]}
        })
        .to_string(),
    )
    .await;
    let planned_revision = run_to_end(address, &collection, initial).await;
    assert_eq!(planned_revision["state"], "done", "{planned_revision}");
    assert_eq!(
        planned_revision["result"]["revising"]["to"]["exclude"],
        serde_json::json!(["note.txt"])
    );
    let plan = planned_revision["result"]["plan"].as_str().unwrap();
    let initial = http(
        address,
        "POST",
        "/api/sources/revise-scope",
        &serde_json::json!({
            "collection": collection, "plan": plan, "by": actor,
            "include": ["*"], "exclude": ["note.txt"],
            "because": "exclude the note", "acknowledge_binding_change": false
        })
        .to_string(),
    )
    .await;
    let revised = run_to_end(address, &collection, initial).await;
    assert_eq!(revised["state"], "done", "{revised}");
    let reader = Brain::open(&root).unwrap();
    let mut scope = reader.read_scope(ReadClass::Connector).unwrap();
    let effective = source_records::effective_scope(&mut *scope, &collection)
        .unwrap()
        .unwrap();
    assert_eq!(effective.exclude, ["note.txt"]);
    assert_eq!(effective.revised_by.as_deref(), Some(actor.as_str()));
    drop(scope);
    drop(reader);

    let new_folder = root.parent().unwrap().join(format!(
        "source-front-new-{}-{}",
        std::process::id(),
        root.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&new_folder);
    std::fs::create_dir_all(&new_folder).unwrap();
    std::fs::write(new_folder.join("new.txt"), b"new collection").unwrap();
    let initial = http(
        address,
        "POST",
        "/api/sources/plan",
        &serde_json::json!({
            "draft": {"connector": "filesystem", "name": "New folder",
                      "root": new_folder, "include": ["*"], "exclude": []}
        })
        .to_string(),
    )
    .await;
    let new_key = initial["key"].as_str().unwrap().to_owned();
    let new_plan = run_to_end(address, &new_key, initial).await;
    assert_eq!(new_plan["state"], "done", "{new_plan}");
    assert!(new_plan["result"]["collection"].is_null());
    let draft = new_plan["result"]["draft"].as_str().unwrap();
    let plan = new_plan["result"]["plan"].as_str().unwrap();
    let initial = http(
        address,
        "POST",
        "/api/sources/sweep",
        &serde_json::json!({"draft": draft, "plan": plan, "by": actor}).to_string(),
    )
    .await;
    let acquired = run_to_end(address, draft, initial).await;
    assert_eq!(acquired["state"], "done", "{acquired}");
    let new_collection = acquired["result"]["collection"].as_str().unwrap();
    let reader = Brain::open(&root).unwrap();
    let mut scope = reader.read_scope(ReadClass::Connector).unwrap();
    let declared = source_records::declaration(&mut *scope, new_collection)
        .unwrap()
        .unwrap();
    assert_eq!(declared.detail["name"], "New folder");
    assert!(
        source_bindings::binding(&root, reader.corpus_id(), new_collection)
            .unwrap()
            .is_some()
    );
    drop(scope);
    drop(reader);

    let unbound = http(
        address,
        "POST",
        "/api/sources/unbind",
        &serde_json::json!({"collection": new_collection}).to_string(),
    )
    .await;
    assert_eq!(unbound["unbound"], true, "{unbound}");
    let rebound = http(
        address,
        "POST",
        "/api/sources/bind",
        &serde_json::json!({"collection": new_collection, "root": new_folder}).to_string(),
    )
    .await;
    assert!(rebound["binding"].as_str().unwrap().starts_with("bnd-"));
    let reader = Brain::open(&root).unwrap();
    assert_eq!(
        source_bindings::binding(&root, reader.corpus_id(), new_collection)
            .unwrap()
            .unwrap()["root"],
        std::fs::canonicalize(&new_folder)
            .unwrap()
            .to_string_lossy()
            .as_ref()
    );
    drop(reader);

    let unsupported = serde_json::json!({
        "collection": collection, "within": "docs"
    })
    .to_string();
    let python = tokio::spawn(async move {
        let (mut stream, _) = upstream.accept().await.unwrap();
        let mut heard = Vec::new();
        let mut chunk = [0; 4096];
        loop {
            let got = stream.read(&mut chunk).await.unwrap();
            assert!(got > 0);
            heard.extend_from_slice(&chunk[..got]);
            let Some(head_end) = heard.windows(4).position(|part| part == b"\r\n\r\n") else {
                continue;
            };
            let head_end = head_end + 4;
            let head = String::from_utf8_lossy(&heard[..head_end]);
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap()
                .trim()
                .parse::<usize>()
                .unwrap();
            if heard.len() < head_end + length {
                continue;
            }
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"python\":true}",
                )
                .await
                .unwrap();
            return heard[head_end..head_end + length].to_vec();
        }
    });
    assert_eq!(
        http(address, "POST", "/api/sources/plan", &unsupported).await,
        serde_json::json!({"python": true})
    );
    assert_eq!(python.await.unwrap(), unsupported.as_bytes());
    serving.abort();
}
