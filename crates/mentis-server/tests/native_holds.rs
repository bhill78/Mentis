//! Transaction evidence for native drain holds and release claims.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use mentis_record::pyjson::{Py, dict};
use mentis_record::write::{ActRecord, WriteError, Writer, WriterConfig};
use mentis_server::mars::drain::{DrainSnapshot, Phase};
use mentis_server::mars::holds::{DurableHold, EndHold, ReleaseClaim, pending, run_pass};
use mentis_server::mars::policy::NativeReleasePolicy;
use std::time::Duration;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn brain() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "native-holds-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    let python = std::env::var_os("MENTIS_PARITY_PYTHON")
        .expect("MENTIS_PARITY_PYTHON names the corpus-creating oracle");
    let made = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    root
}

fn hold(id: &str, at: f64) -> ActRecord {
    ActRecord {
        id: id.into(),
        at,
        actor: "mentis".into(),
        act: "dispatch-held".into(),
        conversation: Some("ent-conversation".into()),
        turn: Some("ent-turn".into()),
        caused_by: Some("opr-work".into()),
        about: Some(Py::List(vec![Py::str("opr-work")])),
        because: Some("held for deployment".into()),
        detail: Some(dict([
            ("stage", Py::str("server-draining")),
            ("participant", Py::str("ent-participant")),
            (
                "drain",
                dict([
                    ("since", Py::Float(at)),
                    ("by", Py::str("ent-owner")),
                    ("reason", Py::str("deploy")),
                    ("phase", Py::str("draining")),
                ]),
            ),
            (
                "dispatch",
                dict([
                    ("expectation", Py::str("opr-work")),
                    ("participant", Py::str("ent-participant")),
                    ("runtime", Py::str("codex")),
                ]),
            ),
        ])),
        ..ActRecord::default()
    }
}

fn claim(id: &str, hold: &str, process: &str, attempt: i64, at: f64) -> ActRecord {
    ActRecord {
        id: id.into(),
        at,
        actor: "mentis".into(),
        act: "dispatch-released".into(),
        conversation: Some("ent-conversation".into()),
        turn: Some("ent-turn".into()),
        caused_by: Some("opr-work".into()),
        about: Some(Py::List(vec![Py::str("opr-work"), Py::str(hold)])),
        because: Some("released after deployment".into()),
        detail: Some(dict([
            ("hold", Py::str(hold)),
            ("attempt", Py::int(attempt)),
            ("pass", Py::str(format!("pass-{attempt}"))),
            ("process", Py::str(process)),
            ("why", Py::str("server started")),
        ])),
        ..ActRecord::default()
    }
}

fn drain(at: f64) -> DrainSnapshot {
    DrainSnapshot {
        id: "drain-a".into(),
        since: at,
        by: "ent-owner".into(),
        reason: "deploy".into(),
        phase: Phase::Draining,
        expires_at: at + 120.0,
        lasts: Duration::from_secs(120),
        extended: 0,
        held_starts: 1,
        children_admitted: 0,
    }
}

fn ended(id: &str, hold: &str, reason: &str, at: f64) -> ActRecord {
    ActRecord {
        id: id.into(),
        at,
        actor: "mentis".into(),
        act: "dispatch-hold-ended".into(),
        conversation: Some("ent-conversation".into()),
        turn: Some("ent-turn".into()),
        caused_by: Some("opr-work".into()),
        about: Some(Py::List(vec![Py::str("opr-work"), Py::str(hold)])),
        because: Some("the held request already started".into()),
        detail: Some(dict([
            ("hold", Py::str(hold)),
            ("reason", Py::str(reason)),
            ("pass", Py::str("release-pass")),
            ("why", Py::str("server started")),
        ])),
        ..ActRecord::default()
    }
}

#[test]
fn holds_and_release_claims_share_the_writer_authority_boundary() {
    let root = brain();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-work".into(),
            at: 1_796_001_000.0,
            actor: "ent-owner".into(),
            act: "expectation-recorded".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-turn".into()),
            ..ActRecord::default()
        })
        .unwrap();

    let refused_hold = DurableHold {
        writer: writer.clone(),
        drain: drain(1_796_001_001.0),
        record: hold("opr-hold", 1_796_001_001.0),
        check: Box::new(|_| {
            Err(WriteError::Refused {
                detail: "policy moved".into(),
            })
        }),
    }
    .commit()
    .unwrap_err();
    assert!(refused_hold.contains("policy moved"), "{refused_hold}");
    DurableHold {
        writer: writer.clone(),
        drain: drain(1_796_001_001.0),
        record: hold("opr-hold", 1_796_001_001.0),
        check: Box::new(|_| Ok(())),
    }
    .commit()
    .unwrap();
    let waiting = pending(&writer, 1_796_001_001.5, "process-a").unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].claims, 0);
    assert!(!waiting[0].started && !waiting[0].newer);
    let refused_release = ReleaseClaim {
        writer: writer.clone(),
        hold: "opr-hold".into(),
        record: claim("opr-release-1", "opr-hold", "process-a", 1, 1_796_001_002.0),
        process: "process-a".into(),
        check: Box::new(|_| {
            Err(WriteError::Refused {
                detail: "owner moved".into(),
            })
        }),
    }
    .commit()
    .unwrap_err();
    assert!(refused_release.contains("owner moved"), "{refused_release}");
    let first = ReleaseClaim {
        writer: writer.clone(),
        hold: "opr-hold".into(),
        record: claim("opr-release-1", "opr-hold", "process-a", 1, 1_796_001_002.0),
        process: "process-a".into(),
        check: Box::new(|_| Ok(())),
    }
    .commit()
    .unwrap();
    assert_eq!(first.expectation, "opr-work");
    assert_eq!(first.attempt, 1);
    assert_eq!(
        first.dispatch.get("runtime").and_then(Py::as_str),
        Some("codex")
    );
    let waiting = pending(&writer, 1_796_001_002.5, "process-a").unwrap();
    assert_eq!(waiting[0].claims, 1);
    assert!(waiting[0].claimed_by_process);

    let duplicate = ReleaseClaim {
        writer: writer.clone(),
        hold: "opr-hold".into(),
        record: claim(
            "opr-release-again",
            "opr-hold",
            "process-a",
            2,
            1_796_001_003.0,
        ),
        process: "process-a".into(),
        check: Box::new(|_| Ok(())),
    }
    .commit()
    .unwrap_err();
    assert!(duplicate.contains("already claimed"), "{duplicate}");

    let second = ReleaseClaim {
        writer: writer.clone(),
        hold: "opr-hold".into(),
        record: claim("opr-release-2", "opr-hold", "process-b", 2, 1_796_001_004.0),
        process: "process-b".into(),
        check: Box::new(|_| Ok(())),
    }
    .commit()
    .unwrap();
    assert_eq!(second.attempt, 2);
    let exhausted = ReleaseClaim {
        writer: writer.clone(),
        hold: "opr-hold".into(),
        record: claim("opr-release-3", "opr-hold", "process-c", 3, 1_796_001_005.0),
        process: "process-c".into(),
        check: Box::new(|_| Ok(())),
    }
    .commit()
    .unwrap_err();
    assert!(exhausted.contains("exhausted"), "{exhausted}");

    writer
        .append_act(ActRecord {
            id: "opr-start-after-hold".into(),
            at: 1_796_001_006.0,
            actor: "ent-participant".into(),
            act: "execution-started".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-turn".into()),
            caused_by: Some("opr-work".into()),
            ..ActRecord::default()
        })
        .unwrap();
    let after_start = ReleaseClaim {
        writer: writer.clone(),
        hold: "opr-hold".into(),
        record: claim(
            "opr-release-late",
            "opr-hold",
            "process-d",
            3,
            1_796_001_007.0,
        ),
        process: "process-d".into(),
        check: Box::new(|_| Ok(())),
    }
    .commit()
    .unwrap_err();
    assert!(after_start.contains("already started"), "{after_start}");
    EndHold {
        writer: writer.clone(),
        hold: "opr-hold".into(),
        record: ended("opr-hold-ended", "opr-hold", "started", 1_796_001_008.0),
        check: Box::new(|_| Ok(())),
    }
    .commit()
    .unwrap();
    assert!(
        pending(&writer, 1_796_001_009.0, "process-d")
            .unwrap()
            .is_empty()
    );
    let twice = EndHold {
        writer: writer.clone(),
        hold: "opr-hold".into(),
        record: ended(
            "opr-hold-ended-again",
            "opr-hold",
            "started",
            1_796_001_010.0,
        ),
        check: Box::new(|_| Ok(())),
    }
    .commit()
    .unwrap_err();
    assert!(twice.contains("already ended"), "{twice}");

    DurableHold {
        writer: writer.clone(),
        drain: drain(1_796_001_011.0),
        record: hold("opr-hold-met", 1_796_001_011.0),
        check: Box::new(|_| Ok(())),
    }
    .commit()
    .unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-met".into(),
            at: 1_796_001_012.0,
            actor: "ent-owner".into(),
            act: "expectation-met".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-turn".into()),
            caused_by: Some("opr-work".into()),
            detail: Some(dict([("satisfied_by", Py::str("owner"))])),
            ..ActRecord::default()
        })
        .unwrap();
    let met = ReleaseClaim {
        writer: writer.clone(),
        hold: "opr-hold-met".into(),
        record: claim(
            "opr-release-met",
            "opr-hold-met",
            "process-e",
            1,
            1_796_001_013.0,
        ),
        process: "process-e".into(),
        check: NativeReleasePolicy::new(&root, "opr-work")
            .unwrap()
            .claim_check(),
    }
    .commit()
    .unwrap_err();
    assert!(met.contains("met"), "{met}");
    EndHold {
        writer: writer.clone(),
        hold: "opr-hold-met".into(),
        record: ended("opr-hold-met-ended", "opr-hold-met", "met", 1_796_001_014.0),
        check: NativeReleasePolicy::new(&root, "opr-work")
            .unwrap()
            .end_check("met"),
    }
    .commit()
    .unwrap();

    drop(writer);
    task.join();
}

#[test]
fn a_bounded_release_pass_claims_once_per_process_and_hands_off_the_exact_request() {
    let root = brain();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-work".into(),
            at: 1_796_002_000.0,
            actor: "ent-owner".into(),
            act: "expectation-recorded".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-turn".into()),
            ..ActRecord::default()
        })
        .unwrap();
    DurableHold {
        writer: writer.clone(),
        drain: drain(1_796_002_001.0),
        record: hold("opr-held-for-pass", 1_796_002_001.0),
        check: Box::new(|_| Ok(())),
    }
    .commit()
    .unwrap();

    let mut n = 0;
    let mut id = |prefix: &str| {
        n += 1;
        format!("{prefix}-pass-{n}")
    };
    let mut handed = Vec::new();
    let first = run_pass(
        &writer,
        &root,
        1_796_002_002.0,
        "opr-release-pass",
        "server-process-a",
        "server started",
        &mut id,
        &mut |claim| {
            handed.push((claim.expectation, claim.dispatch));
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(first.released.len(), 1);
    assert!(first.not_released.is_empty() && first.errors.is_empty());
    assert_eq!(handed[0].0, "opr-work");
    assert_eq!(
        handed[0].1.get("runtime").and_then(Py::as_str),
        Some("codex")
    );

    let second = run_pass(
        &writer,
        &root,
        1_796_002_003.0,
        "opr-release-pass-again",
        "server-process-a",
        "drain cleared",
        &mut id,
        &mut |_| panic!("one process never claims the same hold twice"),
    )
    .unwrap();
    assert!(
        second.released.is_empty() && second.not_released.is_empty() && second.errors.is_empty()
    );

    drop(writer);
    task.join();
}
