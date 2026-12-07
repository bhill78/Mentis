//! These tests verify refusal without a verified OS boundary, not working Git collection.
//! Direct imports leave EC1's shared module/export/lifecycle files with their owner.
#[allow(dead_code)]
#[path = "../src/mars/external/mod.rs"]
mod external;
#[path = "../src/mars/external/git.rs"]
mod git;

use external::{config::*, types::*, *};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

fn binding(root: PathBuf) -> Binding {
    Binding {
        source_id: "repo-1".into(),
        label: "Configured repository".into(),
        adapter: Adapter::GitV1,
        root,
    }
}

fn refused(source: &Binding) -> SourceReport {
    let mut slot = CycleSlot::default();
    let mut permit = slot.start(Instant::now()).unwrap();
    let report = git::collect(source, &mut permit.budget, 42).unwrap();
    assert_eq!(report.source_id, source.source_id);
    assert_eq!(report.adapter, Adapter::GitV1);
    assert_eq!(report.observed_at, 42);
    assert_eq!(report.state, SourceState::Unsupported);
    assert!(report.records.is_empty());
    assert!(!report.truncated);
    assert_eq!(report.more, None, "unobserved count must stay unknown");
    report
}

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).unwrap();
        let name = format!(
            "ec2-{}-{:x}",
            std::process::id(),
            u64::from_le_bytes(random)
        );
        let parent = std::env::var_os("MENTIS_EC2_FIXTURE_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let root = parent.join(name);
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        // Only the unique directory generated above, never a supplied binding root.
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn no_repository_or_executable_is_required_to_report_unsupported() {
    let fixture = Fixture::new();
    refused(&binding(
        fixture.0.join("absent repository with spaces 日本語"),
    ));
    assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), 0);
}

#[test]
fn hostile_roots_never_become_path_probes_or_errors_containing_paths() {
    for root in [
        "../SECRET_CANARY",
        "//SECRET_CANARY/share",
        r"\\?\C:\SECRET_CANARY",
        r"\\.\pipe\SECRET_CANARY",
        "C:/SECRET_CANARY:stream",
        "C:/SECRET_CANARY/../outside",
        "SECRET_CANARY\0tail",
    ] {
        let mut source = binding(PathBuf::from(root));
        source.label = "SECRET_CANARY".into();
        let bytes = serde_json::to_vec(&refused(&source)).unwrap();
        assert!(!String::from_utf8(bytes).unwrap().contains("SECRET_CANARY"));
    }
}

#[test]
fn layout_hints_and_hostile_git_files_do_not_bypass_the_gate_or_change_sources() {
    let fixture = Fixture::new();
    let repo = fixture.0.join("repo");
    std::fs::create_dir(&repo).unwrap();
    let gitdir = repo.join(".git");
    std::fs::create_dir_all(gitdir.join("refs/heads")).unwrap();
    let files = [
        (gitdir.join("config"), b"[include]\npath = ../../SECRET_CANARY\n[core]\nfsmonitor = !touch HOOK_EXECUTED\n[diff]\nexternal = touch HOOK_EXECUTED\n".as_slice()),
        (gitdir.join("commondir"), b"../../SECRET_CANARY\n".as_slice()),
        (gitdir.join("HEAD"), b"ref: refs/heads/main\n".as_slice()),
        (gitdir.join("refs/heads/main"), b"0123456789012345678901234567890123456789\n".as_slice()),
        (gitdir.join("index"), b"INDEX_CANARY".as_slice()),
        (repo.join("tracked"), b"WORKTREE_CANARY".as_slice()),
    ];
    for (path, bytes) in &files {
        std::fs::write(path, bytes).unwrap();
    }
    refused(&binding(repo.clone()));
    // A bare-style root is refused by the same boundary, not inferred as safe.
    refused(&binding(gitdir.clone()));
    for (path, bytes) in &files {
        assert_eq!(std::fs::read(path).unwrap(), *bytes);
    }
    assert!(!repo.join("HOOK_EXECUTED").exists());
    std::fs::remove_dir_all(&gitdir).unwrap();
    // Linked worktree indirection, including an escape, must not cause any Git opens.
    let indirection = b"gitdir: ../../SECRET_CANARY/admin/worktrees/lane\n";
    std::fs::write(&gitdir, indirection).unwrap();
    refused(&binding(repo));
    assert_eq!(std::fs::read(&gitdir).unwrap(), indirection);
}

#[test]
fn concurrent_gitdir_replacement_cannot_enable_collection() {
    let fixture = Fixture::new();
    let gitdir = fixture.0.join(".git");
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let mut count = 0;
            for _ in 0..256 {
                std::fs::write(
                    &gitdir,
                    if count % 2 == 0 {
                        b"gitdir: ../../SECRET_CANARY\n".as_slice()
                    } else {
                        b"gitdir: local-admin\n".as_slice()
                    },
                )
                .unwrap();
                count += 1;
                if count == 1 {
                    ready_tx.send(()).unwrap();
                }
            }
            count
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        for _ in 0..256 {
            refused(&binding(fixture.0.clone()));
        }
        assert!(writer.join().unwrap() > 0);
    });
}

#[test]
fn deadline_and_exhausted_cycle_budgets_are_not_bypassed_by_unsupported() {
    let source = binding(PathBuf::from("SECRET_CANARY"));
    let mut slot = CycleSlot::default();
    let mut permit = slot
        .start(Instant::now() - CYCLE_DEADLINE - Duration::from_secs(1))
        .unwrap();
    assert_eq!(
        git::collect(&source, &mut permit.budget, 0),
        Err(Error::Timeout)
    );
    for (bytes, rows) in [(MAX_INPUT + 1, 0), (0, MAX_ROWS + 1)] {
        let mut slot = CycleSlot::default();
        let mut permit = slot.start(Instant::now()).unwrap();
        assert_eq!(
            permit.budget.charge(bytes, rows, Instant::now()),
            Err(Error::Limit)
        );
        assert_eq!(
            git::collect(&source, &mut permit.budget, 0),
            Err(Error::Limit)
        );
    }
}

#[test]
fn wrong_adapters_and_unbounded_or_path_shaped_ids_are_rejected_without_echo() {
    let mut source = binding(PathBuf::from("SECRET_CANARY"));
    for adapter in [
        Adapter::JobIndexV1,
        Adapter::CliIndexV1,
        Adapter::ReleaseIndexV1,
    ] {
        source.adapter = adapter;
        let mut slot = CycleSlot::default();
        let mut permit = slot.start(Instant::now()).unwrap();
        assert_eq!(
            git::collect(&source, &mut permit.budget, 42),
            Err(Error::Malformed)
        );
    }
    source.adapter = Adapter::GitV1;
    for id in [String::new(), "a".repeat(97), "../SECRET_CANARY".into()] {
        source.source_id = id;
        let mut slot = CycleSlot::default();
        let mut permit = slot.start(Instant::now()).unwrap();
        assert_eq!(
            git::collect(&source, &mut permit.budget, 42),
            Err(Error::Malformed)
        );
    }
}

#[test]
fn largest_admitted_refusal_batch_is_bounded_and_compatible_with_ec1_store() {
    let mut sources = Vec::new();
    let mut descriptors = Vec::new();
    for n in 0..MAX_SOURCES {
        let mut source = binding(PathBuf::from("SECRET_CANARY"));
        source.source_id = format!("{n:02}{}", "a".repeat(94));
        descriptors.push(source.descriptor());
        sources.push(refused(&source));
    }
    let bytes = encode(Report {
        format: 1,
        sequence: 1,
        sources,
    })
    .unwrap();
    assert!(
        bytes.len() < 8192,
        "refusals must not scale with repository size"
    );
    assert!(bytes.len() < MAX_FRAME);
    let mut store = Store::default();
    let key = store.link("node-1", descriptors).unwrap();
    store
        .receive(&key, decode(&bytes).unwrap(), Instant::now())
        .unwrap();
    let snapshots = store.snapshot(Instant::now());
    assert_eq!(snapshots.len(), MAX_SOURCES);
    assert!(
        snapshots
            .iter()
            .all(|s| s.report.state == SourceState::Unsupported && s.report.records.is_empty())
    );
}

#[test]
fn config_has_no_confinement_override_and_disabled_sources_stay_inactive() {
    let fixture = Fixture::new();
    let base = serde_json::json!({
        "format": 1, "enabled": false, "sources": [{
            "source_id": "repo-1", "label": "Configured repository",
            "adapter": "git_v1", "root": fixture.0
        }]
    });
    let parsed = Config::parse(&serde_json::to_vec(&base).unwrap()).unwrap();
    assert!(Config::active(None).is_empty());
    assert!(Config::active(Some(&parsed)).is_empty());
    assert_eq!(
        parsed.sources[0].collection_state(),
        SourceState::Unsupported
    );
    for key in [
        "confinement_verified",
        "unsafe_allow_git",
        "executable",
        "command",
    ] {
        let mut value = base.clone();
        value["sources"][0][key] = "SECRET_CANARY".into();
        assert!(matches!(
            Config::parse(&serde_json::to_vec(&value).unwrap()),
            Err(Error::Malformed)
        ));
    }
}

#[test]
fn hostile_git_environment_cannot_enable_collection() {
    const CHILD: &str = "MENTIS_EC2_ENV_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let fixture = Fixture::new();
        refused(&binding(fixture.0.clone()));
        assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), 0);
        return;
    }
    // Isolate hostile variables in our own test subprocess; never mutate the shared
    // test process environment (Rust 2024's set_var would require unsafe here).
    let fixture = Fixture::new();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "hostile_git_environment_cannot_enable_collection",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("PATH", &fixture.0)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "include.path")
        .env("GIT_CONFIG_VALUE_0", "SECRET_CANARY")
        .current_dir(&fixture.0)
        .stdin(std::process::Stdio::null());
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_GLOBAL",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_EXTERNAL_DIFF",
        "GIT_SSH_COMMAND",
        "GIT_PAGER",
        "GIT_EXEC_PATH",
    ] {
        command.env(key, "SECRET_CANARY");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("isolated refusal check exceeded its deadline");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
