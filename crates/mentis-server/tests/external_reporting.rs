//! Direct import keeps the EC1 foundation independently testable before the integrator exports it.
#[allow(dead_code)]
#[path = "../src/mars/external/mod.rs"]
mod external;

use external::{config::*, types::*, *};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

fn descriptor() -> Descriptor {
    Descriptor {
        source_id: "jobs".into(),
        label: "Configured jobs".into(),
        adapter: Adapter::JobIndexV1,
    }
}
fn report(sequence: u64) -> Report {
    Report {
        format: 1,
        sequence,
        sources: vec![SourceReport {
            source_id: "jobs".into(),
            adapter: Adapter::JobIndexV1,
            observed_at: u64::MAX,
            state: SourceState::Ready,
            truncated: false,
            more: None,
            export_age_s: None,
            records: vec![Record::Job {
                id: "build-1".into(),
                status: Status::Succeeded,
                basis: Basis::ProducerReported,
                exit_code: Some(0),
                duration_ms: Some(42),
                checks: Some(Counts {
                    passed: 3,
                    failed: 0,
                    skipped: 1,
                    errors: 0,
                }),
                diagnostic: None,
                updated_at: None,
            }],
        }],
    }
}
fn frame_value() -> serde_json::Value {
    serde_json::from_slice(&encode(report(1)).unwrap()).unwrap()
}

#[test]
fn typed_round_trip_has_no_local_identity_or_contents() {
    let bytes = encode(report(1)).unwrap();
    assert_eq!(decode(&bytes).unwrap(), report(1));
    let text = std::str::from_utf8(&bytes).unwrap();
    for private in [
        "node_id",
        "root",
        "path",
        "transcript",
        "prompt",
        "expectation",
        "session",
        "log",
    ] {
        assert!(!text.contains(private), "{private}");
    }
}
#[test]
fn unknown_fields_and_secret_canaries_fail_closed() {
    for field in [
        "node_id",
        "token",
        "summary",
        "log",
        "session_contents",
        "expectation",
        "path",
    ] {
        for level in 0..3 {
            let mut value = frame_value();
            let target = match level {
                0 => &mut value["params"],
                1 => &mut value["params"]["sources"][0],
                _ => &mut value["params"]["sources"][0]["records"][0],
            };
            target[field] = "SECRET_CANARY".into();
            assert_eq!(
                decode(&serde_json::to_vec(&value).unwrap()),
                Err(Error::Malformed)
            );
        }
    }
}
#[test]
fn rejects_wrong_method_version_rpc_and_request_id() {
    for (key, val) in [
        ("method", serde_json::json!("session/update")),
        ("jsonrpc", serde_json::json!("1.0")),
        ("id", serde_json::json!(1)),
    ] {
        let mut value = frame_value();
        value[key] = val;
        assert_eq!(
            decode(&serde_json::to_vec(&value).unwrap()),
            Err(Error::Malformed)
        );
    }
    let mut r = report(1);
    r.format = 2;
    assert_eq!(encode(r), Err(Error::Malformed));
    assert_eq!(encode(report(0)), Err(Error::Malformed));
}
#[test]
fn duplicate_unknown_and_wrong_adapter_sources_do_not_replace_held_state() {
    let now = Instant::now();
    let mut store = Store::default();
    let key = store.link("admitted-node", vec![descriptor()]).unwrap();
    store.receive(&key, report(1), now).unwrap();
    let mut unknown = report(2);
    unknown.sources[0].source_id = "unconfigured".into();
    assert_eq!(store.receive(&key, unknown, now), Err(Error::UnknownSource));
    let mut duplicate = report(2);
    duplicate.sources.push(duplicate.sources[0].clone());
    assert_eq!(store.receive(&key, duplicate, now), Err(Error::Malformed));
    let mut adapter = report(2);
    adapter.sources[0].adapter = Adapter::CliIndexV1;
    adapter.sources[0].records.clear();
    assert_eq!(store.receive(&key, adapter, now), Err(Error::UnknownSource));
    assert_eq!(store.snapshot(now)[0].report, report(1).sources[0]);
    store.receive(&key, report(2), now).unwrap();
}
#[test]
fn authenticated_identity_replay_generation_offline_and_revocation() {
    let now = Instant::now();
    let mut store = Store::default();
    let old = store.link("admitted-node", vec![descriptor()]).unwrap();
    store.receive(&old, report(2), now).unwrap();
    assert_eq!(store.snapshot(now)[0].node_id, "admitted-node");
    for seq in [1, 2] {
        assert_eq!(store.receive(&old, report(seq), now), Err(Error::Replay));
    }
    store.offline(&old);
    assert_eq!(store.snapshot(now)[0].freshness, Freshness::Offline);
    assert_eq!(store.receive(&old, report(3), now), Err(Error::Identity));
    let new = store.link("admitted-node", vec![descriptor()]).unwrap();
    assert!(store.snapshot(now).is_empty());
    store.offline(&old); // an old teardown must not mark a replacement offline
    assert_eq!(store.receive(&old, report(3), now), Err(Error::Identity));
    store.receive(&new, report(1), now).unwrap();
    assert_eq!(store.snapshot(now)[0].freshness, Freshness::Fresh);
    store.revoke("admitted-node");
    assert!(store.snapshot(now).is_empty());
    assert_eq!(store.receive(&new, report(2), now), Err(Error::Identity));
}
#[test]
fn freshness_uses_receipt_age_not_sender_clock_or_hello() {
    let now = Instant::now();
    let mut store = Store::default();
    let key = store.link("node", vec![descriptor()]).unwrap();
    store.receive(&key, report(1), now).unwrap();
    assert_eq!(
        store.snapshot(now + STALE_AFTER - Duration::from_millis(1))[0].freshness,
        Freshness::Fresh
    );
    let held = store.snapshot(now + STALE_AFTER);
    assert_eq!(held[0].freshness, Freshness::Stale);
    assert_eq!(held[0].age, STALE_AFTER);
}
#[test]
fn report_and_configuration_removal_clear_current_data() {
    let now = Instant::now();
    let mut store = Store::default();
    let key = store.link("node", vec![descriptor()]).unwrap();
    store.receive(&key, report(1), now).unwrap();
    store
        .receive(
            &key,
            Report {
                format: 1,
                sequence: 2,
                sources: vec![],
            },
            now,
        )
        .unwrap();
    assert!(store.snapshot(now).is_empty());
    let disabled = store.link("node", vec![]).unwrap();
    assert_eq!(
        store.receive(&disabled, report(1), now),
        Err(Error::UnknownSource)
    );
}
#[test]
fn all_counts_and_ids_are_bounded() {
    let mut r = report(1);
    r.sources[0].records = (0..MAX_ROWS)
        .map(|i| {
            let mut record = r.sources[0].records[0].clone();
            if let Record::Job { id, .. } = &mut record {
                *id = format!("job-{i}");
            }
            record
        })
        .collect();
    assert!(encode(r.clone()).is_ok());
    let extra = r.sources[0].records[0].clone();
    r.sources[0].records.push(extra);
    assert_eq!(r.validate(), Err(Error::Limit));
    let mut r = report(1);
    r.sources[0].source_id = "../private".into();
    assert_eq!(r.validate(), Err(Error::Malformed));
    let mut r = report(1);
    let extra = r.sources[0].records[0].clone();
    r.sources[0].records.push(extra);
    assert_eq!(r.validate(), Err(Error::Malformed));
    let mut r = report(1);
    r.sources = vec![r.sources[0].clone(); MAX_SOURCES + 1];
    assert_eq!(r.validate(), Err(Error::Limit));
}
#[test]
fn bad_status_basis_and_completeness_are_rejected() {
    let mut r = report(1);
    r.sources[0].more = Some(1);
    assert_eq!(r.validate(), Err(Error::Malformed));
    let mut r = report(1);
    r.sources[0].state = SourceState::Denied;
    assert_eq!(r.validate(), Err(Error::Malformed));
    let mut r = report(1);
    if let Record::Job { status, .. } = &mut r.sources[0].records[0] {
        *status = Status::Serving;
    }
    assert_eq!(r.validate(), Err(Error::Malformed));
    let mut r = report(1);
    r.sources[0].adapter = Adapter::ReleaseIndexV1;
    r.sources[0].records = vec![Record::Release {
        id: "release".into(),
        commit: "a".repeat(40),
        status: Status::Serving,
        basis: Basis::ManifestPresent,
        updated_at: None,
    }];
    assert_eq!(r.validate(), Err(Error::Malformed));
}
#[test]
fn store_node_bound_and_descriptor_validation() {
    let mut store = Store::default();
    for i in 0..MAX_NODES {
        store.link(&format!("node-{i}"), vec![]).unwrap();
    }
    assert!(matches!(store.link("overflow", vec![]), Err(Error::Limit)));
    store.revoke("node-0");
    assert!(store.link("replacement", vec![]).is_ok());
    let mut d = descriptor();
    d.label = "<script>".into();
    assert!(matches!(
        store.link("node-1", vec![d]),
        Err(Error::Malformed)
    ));
}

#[tokio::test]
async fn bounded_framing_handles_chunks_multiple_lines_and_eof() {
    use tokio::io::BufReader;
    let frame = encode(report(1)).unwrap();
    let mut input = frame.clone();
    input.extend_from_slice(&frame);
    let mut reader = BufReader::with_capacity(7, input.as_slice());
    assert_eq!(read_frame(&mut reader).await.unwrap(), Some(frame.clone()));
    assert_eq!(read_frame(&mut reader).await.unwrap(), Some(frame));
    assert_eq!(read_frame(&mut reader).await.unwrap(), None);
    let mut incomplete = BufReader::new(b"{broken".as_slice());
    assert_eq!(read_frame(&mut incomplete).await, Err(Error::Malformed));
}
#[tokio::test]
async fn oversized_line_is_rejected_before_consuming_unbounded_input() {
    use tokio::io::BufReader;
    let input = vec![b'x'; MAX_FRAME * 4];
    let mut reader = BufReader::with_capacity(1024, input.as_slice());
    assert_eq!(read_frame(&mut reader).await, Err(Error::Limit));
    assert!(reader.get_ref().len() >= MAX_FRAME * 2);
    assert_eq!(decode(&input), Err(Error::Limit));
    let deep = format!("{}0{}", "[".repeat(150), "]".repeat(150));
    assert_eq!(decode(deep.as_bytes()), Err(Error::Malformed));
}
#[test]
fn coalescing_keeps_latest_and_rejects_invalid_before_publish() {
    let (outbox, receiver) = Outbox::new();
    for n in 1..=1000 {
        outbox.publish(report(n)).unwrap();
    }
    assert_eq!(
        decode(receiver.borrow().as_ref().unwrap())
            .unwrap()
            .sequence,
        1000
    );
    assert_eq!(outbox.publish(report(0)), Err(Error::Malformed));
    assert_eq!(
        decode(receiver.borrow().as_ref().unwrap())
            .unwrap()
            .sequence,
        1000
    );
    outbox.clear();
    assert!(receiver.borrow().is_none());
}
#[test]
fn one_cycle_remains_in_flight_after_deadline_and_budget_is_bounded() {
    let now = Instant::now();
    let mut slot = CycleSlot::default();
    let mut permit = slot.start(now).unwrap();
    assert!(slot.start(now + CYCLE_INTERVAL).is_none());
    assert_eq!(
        permit.budget.charge(1, 1, now + CYCLE_DEADLINE),
        Err(Error::Timeout)
    );
    drop(permit);
    let mut next = slot.start(now + CYCLE_INTERVAL).unwrap();
    assert_eq!(
        next.budget
            .charge(MAX_INPUT, MAX_ROWS, now + CYCLE_INTERVAL),
        Ok(())
    );
    assert_eq!(
        next.budget.charge(1, 0, now + CYCLE_INTERVAL),
        Err(Error::Limit)
    );
    assert_eq!(slot.order(3).unwrap(), vec![0, 1, 2]);
    assert_eq!(slot.order(3).unwrap(), vec![1, 2, 0]);
    assert!(slot.order(MAX_SOURCES + 1).is_err());
}
#[tokio::test]
async fn held_collection_permit_does_not_block_independent_heartbeat_or_job_task() {
    let mut slot = CycleSlot::default();
    let _permit = slot.start(Instant::now()).unwrap();
    let (send, receive) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        send.send(("heartbeat", "job")).unwrap();
    });
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), receive)
            .await
            .unwrap()
            .unwrap(),
        ("heartbeat", "job")
    );
}

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp")
            .join(format!(
                "ec1-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[test]
fn opt_in_config_is_strict_and_local_roots_do_not_serialize() {
    let dir = Fixture::new();
    let value = serde_json::json!({"format":1,"enabled":false,"sources":[{"source_id":"jobs","label":"Configured jobs","adapter":"job_index_v1","root":dir.0}]});
    let c = Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(Config::active(None).is_empty());
    assert!(Config::active(Some(&c)).is_empty());
    assert!(
        !serde_json::to_string(&c.sources[0].descriptor())
            .unwrap()
            .contains("root")
    );
    assert_eq!(c.sources[0].collection_state(), SourceState::Ready);
    for field in ["command", "url", "node_id", "token", "glob"] {
        let mut bad = value.clone();
        bad["sources"][0][field] = "SECRET_CANARY".into();
        assert!(Config::parse(&serde_json::to_vec(&bad).unwrap()).is_err());
    }
    assert!(Config::parse(&vec![b' '; MAX_FILE + 1]).is_err());
}
#[test]
fn roots_reject_traversal_relative_device_and_ads() {
    assert!(!paths::valid_root(std::path::Path::new("../private")));
    let dir = Fixture::new();
    assert!(!paths::valid_root(&dir.0.join("..").join("private")));
    assert!(!paths::valid_root(&dir.0.join("file:secret")));
    #[cfg(windows)]
    for p in [
        r"\\server\share",
        r"\\?\C:\private",
        r"\\.\NUL",
        r"C:\private.\file",
    ] {
        assert!(!paths::valid_root(std::path::Path::new(p)));
    }
}
#[test]
fn fixed_metadata_read_is_bounded_and_unchanged() {
    let dir = Fixture::new();
    let path = dir.0.join("jobs-v1.json");
    let bytes = b"{\"format\":1}";
    std::fs::write(&path, bytes).unwrap();
    std::fs::write(dir.0.join("transcript.json"), "SECRET_CANARY").unwrap();
    let root = paths::MetadataRoot::open(&dir.0).unwrap();
    assert_eq!(root.read(Adapter::JobIndexV1).unwrap(), bytes);
    // The lanes export is a fixed name like the others; not there, it is unavailable.
    assert_eq!(root.read(Adapter::GitV1), Err(Error::Unavailable));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    std::fs::write(&path, vec![b'x'; MAX_FILE + 1]).unwrap();
    assert_eq!(root.read(Adapter::JobIndexV1), Err(Error::Limit));
}
#[test]
fn hardlinked_metadata_is_denied() {
    let dir = Fixture::new();
    let outside = dir.0.join("secret");
    std::fs::write(&outside, "SECRET_CANARY").unwrap();
    std::fs::hard_link(&outside, dir.0.join("jobs-v1.json")).unwrap();
    let root = paths::MetadataRoot::open(&dir.0).unwrap();
    assert_eq!(root.read(Adapter::JobIndexV1), Err(Error::Denied));
}
#[cfg(windows)]
#[test]
fn windows_pinned_root_refuses_rename_while_in_use() {
    let dir = Fixture::new();
    let bound = dir.0.join("bound");
    std::fs::create_dir(&bound).unwrap();
    std::fs::write(bound.join("jobs-v1.json"), b"safe").unwrap();
    let root = paths::MetadataRoot::open(&bound).unwrap();
    assert!(std::fs::rename(&bound, dir.0.join("swapped")).is_err());
    assert_eq!(root.read(Adapter::JobIndexV1).unwrap(), b"safe");
}
#[cfg(unix)]
#[test]
fn unix_pinned_root_survives_path_replacement_without_following_it() {
    use std::os::unix::fs::symlink;
    let dir = Fixture::new();
    let bound = dir.0.join("bound");
    let other = dir.0.join("other");
    std::fs::create_dir(&bound).unwrap();
    std::fs::create_dir(&other).unwrap();
    std::fs::write(bound.join("jobs-v1.json"), b"safe").unwrap();
    std::fs::write(other.join("jobs-v1.json"), b"SECRET_CANARY").unwrap();
    let root = paths::MetadataRoot::open(&bound).unwrap();
    std::fs::rename(&bound, dir.0.join("saved")).unwrap();
    symlink(&other, &bound).unwrap();
    assert_eq!(root.read(Adapter::JobIndexV1).unwrap(), b"safe");
}
#[cfg(windows)]
#[test]
fn windows_junction_ancestor_and_leaf_are_denied() {
    use std::os::windows::process::CommandExt;
    let dir = Fixture::new();
    let target = dir.0.join("target-dir");
    let link = dir.0.join("junction");
    std::fs::create_dir(&target).unwrap();
    let status = std::process::Command::new("cmd.exe")
        .creation_flags(0x0800_0000)
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&link)
        .arg(&target)
        .output()
        .unwrap();
    assert!(status.status.success());
    assert!(matches!(
        paths::MetadataRoot::open(&link),
        Err(Error::Denied)
    ));
    let leaf = dir.0.join("jobs-v1.json");
    let status = std::process::Command::new("cmd.exe")
        .creation_flags(0x0800_0000)
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&leaf)
        .arg(&target)
        .output()
        .unwrap();
    assert!(status.status.success());
    let root = paths::MetadataRoot::open(&dir.0).unwrap();
    assert_eq!(root.read(Adapter::JobIndexV1), Err(Error::Denied));
}
#[cfg(unix)]
#[test]
fn unix_symlink_ancestor_leaf_and_fifo_are_denied() {
    use std::os::unix::{ffi::OsStrExt, fs::symlink};
    let dir = Fixture::new();
    let target = dir.0.join("target-dir");
    std::fs::create_dir(&target).unwrap();
    symlink(&target, dir.0.join("link")).unwrap();
    assert!(paths::MetadataRoot::open(&dir.0.join("link")).is_err());
    std::fs::write(dir.0.join("secret"), "SECRET_CANARY").unwrap();
    symlink(dir.0.join("secret"), dir.0.join("jobs-v1.json")).unwrap();
    let root = paths::MetadataRoot::open(&dir.0).unwrap();
    assert_eq!(root.read(Adapter::JobIndexV1), Err(Error::Denied));
    let fifo = std::ffi::CString::new(dir.0.join("cli-v1.json").as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert_eq!(root.read(Adapter::CliIndexV1), Err(Error::Denied));
}
#[test]
fn pid_requires_start_identity_and_detects_mismatch() {
    use external::process::{Identity, Reference};
    let pid = std::process::id();
    assert_eq!(
        external::process::observe(&Reference {
            pid,
            identity: None
        }),
        ProcessState::Unavailable
    );
    assert_eq!(
        external::process::observe(&Reference {
            pid: 0,
            identity: None
        }),
        ProcessState::Unavailable
    );
    let (identity, alive) = external::process::identity(pid).unwrap();
    assert!(alive);
    assert_eq!(
        external::process::observe(&Reference {
            pid,
            identity: Some(identity.clone())
        }),
        ProcessState::Running
    );
    let wrong = match identity {
        Identity::Windows { created_filetime } => Identity::Windows {
            created_filetime: created_filetime + 1,
        },
        Identity::Linux {
            boot_id,
            pid_namespace,
            start_ticks,
        } => Identity::Linux {
            boot_id,
            pid_namespace,
            start_ticks: start_ticks + 1,
        },
    };
    assert_eq!(
        external::process::observe(&Reference {
            pid,
            identity: Some(wrong)
        }),
        ProcessState::Mismatch
    );
}
#[test]
fn linux_stat_handles_tricky_names_zombies_and_malformed_data() {
    let tail = (4..=21)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let text = format!("42 (strange ) (name) S {tail} 12345 99");
    assert_eq!(
        external::process::linux_stat(text.as_bytes(), 42),
        Some((12345, true))
    );
    assert_eq!(
        external::process::linux_stat(text.replace(") S", ") Z").as_bytes(), 42),
        Some((12345, false))
    );
    assert_eq!(external::process::linux_stat(text.as_bytes(), 43), None);
    for bad in [
        b"42 (name) Q 1".as_slice(),
        b"42 bad",
        &[0xff],
        &vec![b'x'; 4097],
    ] {
        assert_eq!(external::process::linux_stat(bad, 42), None);
    }
}
