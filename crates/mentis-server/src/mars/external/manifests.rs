//! Strict dedicated exports only. See docs/external-activity.md for producer contracts.
//! No discovery, transcript/log/script reads, subprocesses, or native Work writes.
use super::{
    Budget,
    config::Binding,
    paths::MetadataRoot,
    process::{self, Reference},
    types::*,
};
use serde::Deserialize;
use std::{collections::BTreeSet, time::Instant};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index<T> {
    format: u32,
    schema: String,
    producer: Producer,
    records: Vec<T>,
}
/// Declared provenance, never authenticated producer identity. The operator admits the root.
#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Producer {
    ExternalLauncherV1,
    ReleaseToolV1,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    id: String,
    status: JobStatus,
    process: Option<Reference>,
    exit_code: Option<i32>,
    duration_ms: Option<u64>,
    checks: Option<Counts>,
    diagnostic: Option<Diagnostic>,
}
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum JobStatus {
    Unknown,
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}
impl From<JobStatus> for Status {
    fn from(s: JobStatus) -> Self {
        match s {
            JobStatus::Unknown => Self::Unknown,
            JobStatus::Queued => Self::Queued,
            JobStatus::Running => Self::Running,
            JobStatus::Succeeded => Self::Succeeded,
            JobStatus::Failed => Self::Failed,
            JobStatus::Cancelled => Self::Cancelled,
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cli {
    id: String,
    runtime: Runtime,
    status: CliStatus,
    process: Option<Reference>,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum CliStatus {
    Unknown,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    id: String,
    commit: String,
    status: ReleaseStatus,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReleaseStatus {
    Built,
    Installed,
}

fn parse<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    schema: &str,
    producer: Producer,
) -> Result<Vec<T>, Error> {
    if bytes.len() > MAX_FILE {
        return Err(Error::Limit);
    }
    // serde_json's default recursion limit stays enabled. Do not propagate its error text.
    let index: Index<T> = serde_json::from_slice(bytes).map_err(|_| Error::Malformed)?;
    if index.format != 1 || index.schema != schema || index.producer != producer {
        return Err(Error::Malformed);
    }
    if index.records.len() > MAX_ROWS {
        return Err(Error::Limit);
    }
    Ok(index.records)
}

fn check_ids<'a>(ids: impl Iterator<Item = &'a str>) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if !safe_id(id) || !seen.insert(id) {
            return Err(Error::Malformed);
        }
    }
    Ok(())
}
fn process_state(reference: Option<&Reference>) -> ProcessState {
    reference.map_or(ProcessState::Unavailable, process::observe)
}
fn diagnostic(state: ProcessState) -> Diagnostic {
    if state == ProcessState::Mismatch {
        Diagnostic::ProcessMismatch
    } else {
        Diagnostic::IdentityUnavailable
    }
}

/// Parse the fixed schema before querying even one PID. Pure bytes are a test/producer seam,
/// not a file reader or browser API. `native_job_ids` must be positively identified by the
/// native owner; an opr- prefix alone neither proves ownership nor causes deduplication.
pub fn project(
    adapter: Adapter,
    bytes: &[u8],
    native_job_ids: &BTreeSet<String>,
) -> Result<Vec<Record>, Error> {
    project_with(adapter, bytes, native_job_ids, &mut || Ok(()))
}

fn project_with(
    adapter: Adapter,
    bytes: &[u8],
    native_job_ids: &BTreeSet<String>,
    charge_row: &mut impl FnMut() -> Result<(), Error>,
) -> Result<Vec<Record>, Error> {
    match adapter {
        Adapter::JobIndexV1 => {
            let jobs: Vec<Job> = parse(bytes, "job-index-v1", Producer::ExternalLauncherV1)?;
            check_ids(jobs.iter().map(|j| j.id.as_str()))?;
            // Collector-owned diagnostics cannot be asserted by a producer.
            if jobs.iter().any(|j| {
                j.diagnostic.is_some_and(|d| {
                    !matches!(d, Diagnostic::ExitFailure | Diagnostic::ChecksFailed)
                }) || (matches!(j.status, JobStatus::Succeeded)
                    && (j.exit_code.is_some_and(|c| c != 0)
                        || j.checks
                            .as_ref()
                            .is_some_and(|c| c.failed > 0 || c.errors > 0)))
            }) {
                return Err(Error::Malformed);
            }
            Ok(jobs
                .into_iter()
                .filter(|j| !native_job_ids.contains(&j.id))
                .map(|j| {
                    charge_row()?;
                    let mut status = Status::from(j.status);
                    let mut basis = Basis::ProducerReported;
                    let mut diag = j.diagnostic;
                    if status == Status::Running {
                        let observed = process_state(j.process.as_ref());
                        if observed == ProcessState::Running {
                            basis = Basis::ProcessObserved;
                        } else {
                            status = Status::Unknown;
                            diag = Some(diagnostic(observed));
                        }
                    }
                    Ok(Record::Job {
                        id: j.id,
                        status,
                        basis,
                        exit_code: j.exit_code,
                        duration_ms: j.duration_ms,
                        checks: j.checks,
                        diagnostic: diag,
                    })
                })
                .collect::<Result<Vec<_>, Error>>()?)
        }
        Adapter::CliIndexV1 => {
            let clis: Vec<Cli> = parse(bytes, "cli-index-v1", Producer::ExternalLauncherV1)?;
            check_ids(clis.iter().map(|j| j.id.as_str()))?;
            Ok(clis
                .into_iter()
                .map(|j| {
                    charge_row()?;
                    let process = process_state(j.process.as_ref());
                    let status = match j.status {
                        CliStatus::Running if process == ProcessState::Running => Status::Running,
                        CliStatus::Running | CliStatus::Unknown => Status::Unknown,
                        CliStatus::Succeeded => Status::Succeeded,
                        CliStatus::Failed => Status::Failed,
                        CliStatus::Cancelled => Status::Cancelled,
                    };
                    Ok(Record::Cli {
                        id: j.id,
                        runtime: j.runtime,
                        status,
                        process,
                    })
                })
                .collect::<Result<Vec<_>, Error>>()?)
        }
        Adapter::ReleaseIndexV1 => {
            let releases: Vec<Release> = parse(bytes, "release-index-v1", Producer::ReleaseToolV1)?;
            check_ids(releases.iter().map(|j| j.id.as_str()))?;
            if releases.iter().any(|r| {
                !matches!(r.commit.len(), 40 | 64)
                    || !r.commit.bytes().all(|b| b.is_ascii_hexdigit())
            }) {
                return Err(Error::Malformed);
            }
            Ok(releases
                .into_iter()
                .map(|r| {
                    charge_row()?;
                    Ok(Record::Release {
                        id: r.id,
                        commit: r.commit,
                        status: match r.status {
                            ReleaseStatus::Built => Status::Built,
                            ReleaseStatus::Installed => Status::Installed,
                        },
                        basis: Basis::ProducerReported,
                    })
                })
                .collect::<Result<Vec<_>, Error>>()?)
        }
        Adapter::GitV1 => Err(Error::Unsupported),
    }
}

fn failure(report: &mut SourceReport, error: Error) {
    report.state = match error {
        Error::Limit => SourceState::Truncated,
        Error::Timeout => SourceState::Timeout,
        Error::Denied => SourceState::Denied,
        Error::Unsupported => SourceState::Unsupported,
        Error::Unavailable => SourceState::Unavailable,
        _ => SourceState::Malformed,
    };
    report.truncated = error == Error::Limit;
    report.more = None;
    report.records.clear();
}

/// Only invoke for an admitted, enabled Binding after the lifecycle owner verifies ACLs.
/// Reserve a whole bounded input file *before* I/O, so 16 attempts cannot exceed 1 MiB.
/// Failed/oversized inputs are charged too. Hold the EC1 CyclePermit through this call.
/// Root/leaf opening uses EC1 no-follow handles; no alternate filename or recursion exists.
pub fn collect(
    binding: &Binding,
    budget: &mut Budget,
    observed_at: u64,
    native_job_ids: &BTreeSet<String>,
) -> SourceReport {
    let mut report = SourceReport {
        source_id: binding.source_id.clone(),
        adapter: binding.adapter,
        observed_at,
        state: SourceState::Ready,
        truncated: false,
        more: None,
        records: Vec::new(),
    };
    let result = (|| {
        binding.descriptor().validate()?;
        if binding.adapter == Adapter::GitV1 {
            return Err(Error::Unsupported);
        }
        budget.charge(MAX_FILE, 0, Instant::now())?;
        let root = MetadataRoot::open(&binding.root)?;
        let bytes = root.read(binding.adapter)?;
        budget.charge(0, 0, Instant::now())?;
        // Charge each row before any PID query/output. A failed source is atomic: no partial
        // prefix can look complete, and the cycle cannot query more than its row allowance.
        report.records = project_with(binding.adapter, &bytes, native_job_ids, &mut || {
            budget.charge(0, 1, Instant::now())
        })?;
        Ok(())
    })();
    if let Err(e) = result {
        failure(&mut report, e);
    }
    report
}
