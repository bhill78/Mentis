//! EC3 can be checked before the integrator exports/wires the shared module.
#[allow(dead_code)]
#[path = "../src/mars/external/mod.rs"]
mod external;
pub use external::{Budget, config, manifests, paths, process, types};

use external::{CycleSlot, config::Binding, types::*};
use manifests::{collect, project};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    time::{Duration, Instant},
};

fn index(adapter: Adapter, records: Value) -> Value {
    let (schema, producer) = match adapter {
        Adapter::JobIndexV1 => ("job-index-v1", "external_launcher_v1"),
        Adapter::CliIndexV1 => ("cli-index-v1", "external_launcher_v1"),
        _ => ("release-index-v1", "release_tool_v1"),
    };
    json!({"format":1,"schema":schema,"producer":producer,"records":records})
}
fn job() -> Value {
    json!({"id":"build-1","status":"succeeded","exit_code":0,"duration_ms":45,
        "checks":{"passed":7,"failed":0,"skipped":2,"errors":0}})
}
fn cli() -> Value {
    json!({"id":"cli-1","runtime":"codex","status":"running"})
}
fn release() -> Value {
    json!({"id":"release-1","commit":"a".repeat(40),"status":"built"})
}
fn bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}
fn run(adapter: Adapter, v: &Value) -> Result<Vec<Record>, Error> {
    project(adapter, &bytes(v), &BTreeSet::new())
}
fn reference() -> Value {
    let (identity, running) = process::identity(std::process::id()).unwrap();
    assert!(running);
    json!({"pid":std::process::id(),"identity":identity})
}
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(".ec3-evidence")
            .join(format!(
                "fixture-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }
    fn binding(&self, adapter: Adapter) -> Binding {
        Binding {
            source_id: "fixture".into(),
            label: "Configured fixture".into(),
            adapter,
            root: self.0.clone(),
        }
    }
    fn write(&self, name: &str, value: &Value) {
        std::fs::write(self.0.join(name), bytes(value)).unwrap();
    }
    fn read(&self, adapter: Adapter) -> SourceReport {
        let mut slot = CycleSlot::default();
        let mut permit = slot.start(Instant::now()).unwrap();
        collect(
            &self.binding(adapter),
            &mut permit.budget,
            12,
            &BTreeSet::new(),
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn jobs_preserve_numeric_summary_and_producer_basis() {
    let rows = run(
        Adapter::JobIndexV1,
        &index(Adapter::JobIndexV1, json!([job()])),
    )
    .unwrap();
    assert!(matches!(
        &rows[0],
        Record::Job {
            status: Status::Succeeded,
            basis: Basis::ProducerReported,
            exit_code: Some(0),
            duration_ms: Some(45),
            checks: Some(Counts {
                passed: 7,
                failed: 0,
                skipped: 2,
                errors: 0
            }),
            ..
        }
    ));
}
#[test]
fn native_dedup_uses_positive_ids_only() {
    let mut native = job();
    native["id"] = "native-1".into();
    let mut external = job();
    external["id"] = "opr-not-proven-native".into();
    let doc = index(Adapter::JobIndexV1, json!([native, external]));
    let rows = project(
        Adapter::JobIndexV1,
        &bytes(&doc),
        &BTreeSet::from(["native-1".into()]),
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id(), "opr-not-proven-native");
}
#[test]
fn job_running_requires_matching_start_identity() {
    let mut j = job();
    j["status"] = "running".into();
    j["process"] = reference();
    let rows = run(Adapter::JobIndexV1, &index(Adapter::JobIndexV1, json!([j]))).unwrap();
    assert!(matches!(
        &rows[0],
        Record::Job {
            status: Status::Running,
            basis: Basis::ProcessObserved,
            ..
        }
    ));
}
#[test]
fn job_missing_identity_is_unknown_not_completed() {
    let mut j = job();
    j["status"] = "running".into();
    j["process"] = json!({"pid":std::process::id()});
    let rows = run(Adapter::JobIndexV1, &index(Adapter::JobIndexV1, json!([j]))).unwrap();
    assert!(matches!(
        &rows[0],
        Record::Job {
            status: Status::Unknown,
            basis: Basis::ProducerReported,
            diagnostic: Some(Diagnostic::IdentityUnavailable),
            ..
        }
    ));
}
#[test]
fn cli_matching_process_is_observed_without_exporting_pid() {
    let mut c = cli();
    c["process"] = reference();
    let rows = run(Adapter::CliIndexV1, &index(Adapter::CliIndexV1, json!([c]))).unwrap();
    assert!(matches!(
        rows[0],
        Record::Cli {
            status: Status::Running,
            process: ProcessState::Running,
            ..
        }
    ));
    let encoded = serde_json::to_string(&rows).unwrap();
    for private in ["pid", "identity", "filetime", "namespace", "start_ticks"] {
        assert!(!encoded.contains(private));
    }
}
#[test]
fn cli_reused_pid_is_mismatch_and_unknown() {
    let mut c = cli();
    let mut p = reference();
    #[cfg(windows)]
    {
        p["identity"]["created_filetime"] = 1.into();
    }
    #[cfg(target_os = "linux")]
    {
        p["identity"]["start_ticks"] = 1.into();
    }
    c["process"] = p;
    let rows = run(Adapter::CliIndexV1, &index(Adapter::CliIndexV1, json!([c]))).unwrap();
    assert!(matches!(
        rows[0],
        Record::Cli {
            status: Status::Unknown,
            process: ProcessState::Mismatch,
            ..
        }
    ));
}
#[test]
fn cli_missing_start_or_invalid_pid_never_claims_running() {
    for p in [
        Value::Null,
        json!({"pid":std::process::id()}),
        json!({"pid":0,"identity":reference()["identity"]}),
    ] {
        let mut c = cli();
        c["process"] = p;
        let rows = run(Adapter::CliIndexV1, &index(Adapter::CliIndexV1, json!([c]))).unwrap();
        assert!(matches!(
            rows[0],
            Record::Cli {
                status: Status::Unknown,
                process: ProcessState::Unavailable,
                ..
            }
        ));
    }
}
#[test]
fn other_platform_identity_is_unsupported() {
    #[cfg(windows)]
    let p = json!({"pid":std::process::id(),"identity":{"platform":"linux","boot_id":"a","pid_namespace":1,"start_ticks":1}});
    #[cfg(not(windows))]
    let p =
        json!({"pid":std::process::id(),"identity":{"platform":"windows","created_filetime":1}});
    let mut c = cli();
    c["process"] = p;
    let rows = run(Adapter::CliIndexV1, &index(Adapter::CliIndexV1, json!([c]))).unwrap();
    assert!(matches!(
        rows[0],
        Record::Cli {
            status: Status::Unknown,
            process: ProcessState::Unsupported,
            ..
        }
    ));
}
#[cfg(target_os = "linux")]
#[test]
fn linux_boot_and_namespace_mismatch_are_explicit() {
    for field in ["boot_id", "pid_namespace"] {
        let mut c = cli();
        let mut p = reference();
        p["identity"][field] = if field == "boot_id" {
            json!("0".repeat(36))
        } else {
            json!(0)
        };
        c["process"] = p;
        let rows = run(Adapter::CliIndexV1, &index(Adapter::CliIndexV1, json!([c]))).unwrap();
        assert!(matches!(
            rows[0],
            Record::Cli {
                status: Status::Unknown,
                process: ProcessState::Mismatch,
                ..
            }
        ));
    }
}
#[test]
fn release_built_and_installed_are_claims_never_serving() {
    let mut installed = release();
    installed["id"] = "release-2".into();
    installed["status"] = "installed".into();
    let rows = run(
        Adapter::ReleaseIndexV1,
        &index(Adapter::ReleaseIndexV1, json!([release(), installed])),
    )
    .unwrap();
    assert!(matches!(
        rows[0],
        Record::Release {
            status: Status::Built,
            basis: Basis::ProducerReported,
            ..
        }
    ));
    assert!(matches!(
        rows[1],
        Record::Release {
            status: Status::Installed,
            basis: Basis::ProducerReported,
            ..
        }
    ));
    let mut served = release();
    served["status"] = "serving".into();
    assert_eq!(
        run(
            Adapter::ReleaseIndexV1,
            &index(Adapter::ReleaseIndexV1, json!([served]))
        ),
        Err(Error::Malformed)
    );
}
#[test]
fn unknown_fields_at_all_levels_reject_secret_canaries() {
    for (adapter, row) in [
        (Adapter::JobIndexV1, job()),
        (Adapter::CliIndexV1, cli()),
        (Adapter::ReleaseIndexV1, release()),
    ] {
        for key in [
            "token",
            "summary",
            "log",
            "transcript",
            "prompt",
            "title",
            "path",
            "expectation",
        ] {
            for top in [true, false] {
                let mut v = index(adapter, json!([row]));
                if top {
                    v[key] = "SECRET_CANARY".into();
                } else {
                    v["records"][0][key] = "SECRET_CANARY".into();
                }
                let error = run(adapter, &v).unwrap_err();
                assert_eq!(error, Error::Malformed);
                assert!(!format!("{error:?}").contains("SECRET_CANARY"));
            }
        }
    }
    for nested in ["checks", "process"] {
        let mut j = job();
        j["process"] = reference();
        j[nested]["secret"] = "SECRET_CANARY".into();
        assert_eq!(
            run(Adapter::JobIndexV1, &index(Adapter::JobIndexV1, json!([j]))),
            Err(Error::Malformed)
        );
    }
}
#[test]
fn rejects_wrong_format_schema_producer_duplicates_and_unsafe_ids() {
    for (key, value) in [
        ("format", json!(2)),
        ("schema", json!("cli-index-v1")),
        ("producer", json!("release_tool_v1")),
    ] {
        let mut doc = index(Adapter::JobIndexV1, json!([job()]));
        doc[key] = value;
        assert_eq!(run(Adapter::JobIndexV1, &doc), Err(Error::Malformed));
    }
    for id in ["../secret", "a/b", "<script>", "", &"a".repeat(97)] {
        let mut j = job();
        j["id"] = id.into();
        assert_eq!(
            run(Adapter::JobIndexV1, &index(Adapter::JobIndexV1, json!([j]))),
            Err(Error::Malformed)
        );
    }
    assert_eq!(
        run(
            Adapter::JobIndexV1,
            &index(Adapter::JobIndexV1, json!([job(), job()]))
        ),
        Err(Error::Malformed)
    );
}
#[test]
fn inconsistent_success_and_forged_diagnostics_fail_closed() {
    for (key, value) in [
        ("exit_code", json!(7)),
        ("diagnostic", json!("process_mismatch")),
        (
            "checks",
            json!({"passed":1,"failed":1,"skipped":0,"errors":0}),
        ),
    ] {
        let mut j = job();
        j[key] = value;
        assert_eq!(
            run(Adapter::JobIndexV1, &index(Adapter::JobIndexV1, json!([j]))),
            Err(Error::Malformed)
        );
    }
}
#[test]
fn fixed_files_ignore_transcripts_secrets_and_original_release_state() {
    let f = Fixture::new();
    f.write("jobs-v1.json", &index(Adapter::JobIndexV1, json!([job()])));
    f.write("cli-v1.json", &index(Adapter::CliIndexV1, json!([cli()])));
    f.write(
        "releases-v1.json",
        &index(Adapter::ReleaseIndexV1, json!([release()])),
    );
    for name in [
        "transcript.jsonl",
        "serving.json",
        "RELEASE.json",
        "credentials.json",
        "opr-1.log",
        "job.ps1",
    ] {
        std::fs::write(f.0.join(name), "SECRET_CANARY").unwrap();
    }
    for adapter in [
        Adapter::JobIndexV1,
        Adapter::CliIndexV1,
        Adapter::ReleaseIndexV1,
    ] {
        let r = f.read(adapter);
        assert_eq!(r.state, SourceState::Ready);
        let wire = external::encode(Report {
            format: 1,
            sequence: 1,
            sources: vec![r],
        })
        .unwrap();
        assert!(!String::from_utf8(wire).unwrap().contains("SECRET_CANARY"));
    }
    assert_eq!(
        std::fs::read_to_string(f.0.join("credentials.json")).unwrap(),
        "SECRET_CANARY"
    );
}
#[test]
fn malformed_input_report_and_errors_have_no_canary_or_root() {
    let f = Fixture::new();
    std::fs::write(f.0.join("jobs-v1.json"), b"SECRET_CANARY").unwrap();
    let r = f.read(Adapter::JobIndexV1);
    assert_eq!(r.state, SourceState::Malformed);
    assert!(r.records.is_empty());
    let wire = String::from_utf8(
        external::encode(Report {
            format: 1,
            sequence: 1,
            sources: vec![r],
        })
        .unwrap(),
    )
    .unwrap();
    assert!(!wire.contains("SECRET_CANARY"));
    assert!(!wire.contains(f.0.to_str().unwrap()));
}
#[test]
fn file_rows_and_recursive_input_are_bounded() {
    assert_eq!(
        project(
            Adapter::JobIndexV1,
            &vec![b' '; MAX_FILE + 1],
            &BTreeSet::new()
        ),
        Err(Error::Limit)
    );
    let rows: Vec<_> = (0..257)
        .map(|i| json!({"id":format!("job-{i}"),"status":"queued"}))
        .collect();
    assert_eq!(
        run(
            Adapter::JobIndexV1,
            &index(Adapter::JobIndexV1, json!(rows))
        ),
        Err(Error::Limit)
    );
    let deep = format!("{}0{}", "[".repeat(150), "]".repeat(150));
    assert_eq!(
        project(Adapter::JobIndexV1, deep.as_bytes(), &BTreeSet::new()),
        Err(Error::Malformed)
    );
    let f = Fixture::new();
    std::fs::write(f.0.join("jobs-v1.json"), vec![b' '; MAX_FILE + 1]).unwrap();
    let r = f.read(Adapter::JobIndexV1);
    assert_eq!(r.state, SourceState::Truncated);
    assert!(r.truncated);
    assert!(r.records.is_empty());
}
#[test]
fn cycle_row_byte_and_deadline_limits_apply_before_output() {
    let f = Fixture::new();
    f.write("jobs-v1.json", &index(Adapter::JobIndexV1, json!([job()])));
    for (charged_bytes, charged_rows, past) in
        [(MAX_INPUT, 0, false), (0, MAX_ROWS, false), (0, 0, true)]
    {
        let now = Instant::now();
        let mut slot = CycleSlot::default();
        let mut permit = slot
            .start(if past {
                now - Duration::from_secs(11)
            } else {
                now
            })
            .unwrap();
        if !past {
            permit
                .budget
                .charge(charged_bytes, charged_rows, now)
                .unwrap();
        }
        let r = collect(
            &f.binding(Adapter::JobIndexV1),
            &mut permit.budget,
            12,
            &BTreeSet::new(),
        );
        assert_eq!(
            r.state,
            if past {
                SourceState::Timeout
            } else {
                SourceState::Truncated
            }
        );
        assert!(r.records.is_empty());
    }
}
#[test]
fn absent_sources_never_fall_back_and_lanes_need_their_export() {
    let f = Fixture::new();
    f.write("RELEASE.json", &release());
    // Not exported here: unavailable (a fixed name, so no oracle), never an empty success.
    assert_eq!(
        f.read(Adapter::ReleaseIndexV1).state,
        SourceState::Unavailable
    );
    std::fs::create_dir_all(f.0.join("lane").join(".git")).unwrap();
    std::fs::write(
        f.0.join("lane").join(".git").join("HEAD"),
        "ref: refs/heads/main
",
    )
    .unwrap();
    let r = f.read(Adapter::GitV1);
    assert_eq!(
        r.state,
        SourceState::Unavailable,
        "a Git directory is never read by the collector"
    );
    assert!(r.records.is_empty());
}
#[test]
fn hardlinked_or_directory_exports_are_denied() {
    let f = Fixture::new();
    let secret = f.0.join("secret");
    std::fs::write(&secret, b"SECRET_CANARY").unwrap();
    std::fs::hard_link(&secret, f.0.join("jobs-v1.json")).unwrap();
    assert_eq!(f.read(Adapter::JobIndexV1).state, SourceState::Denied);
    std::fs::create_dir(f.0.join("cli-v1.json")).unwrap();
    assert_eq!(f.read(Adapter::CliIndexV1).state, SourceState::Denied);
}
#[test]
fn binding_validation_prevents_unconfigured_path_forms() {
    let f = Fixture::new();
    let mut b = f.binding(Adapter::JobIndexV1);
    b.root = PathBuf::from("../secret");
    let mut slot = CycleSlot::default();
    let mut permit = slot.start(Instant::now()).unwrap();
    assert_eq!(
        collect(&b, &mut permit.budget, 12, &BTreeSet::new()).state,
        SourceState::Denied
    );
}
