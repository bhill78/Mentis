//! Metadata-only wire contract. No paths, arbitrary summaries, session text or Work fields.
use serde::{Deserialize, Serialize};

pub const MAX_SOURCES: usize = 16;
pub const MAX_ROWS: usize = 256;
pub const MAX_FRAME: usize = 256 * 1024;
pub const MAX_FILE: usize = 64 * 1024;
pub const MAX_INPUT: usize = 1024 * 1024;
pub const MAX_NODES: usize = 64;

/// Errors deliberately contain neither source bytes nor local paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Malformed,
    Limit,
    Identity,
    Replay,
    UnknownSource,
    Disabled,
    Denied,
    Unsupported,
    Timeout,
    Unavailable,
}

pub fn safe_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
pub fn safe_label(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= 256
        && !value.chars().any(|c| {
            c.is_control()
                || matches!(c, '<' | '>' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Adapter {
    GitV1,
    JobIndexV1,
    CliIndexV1,
    ReleaseIndexV1,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    Ready,
    Disabled,
    Unsupported,
    Denied,
    Malformed,
    Unavailable,
    Timeout,
    Truncated,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Unknown,
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Built,
    Installed,
    Serving,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    ProducerReported,
    ProcessObserved,
    GitObserved,
    ManifestPresent,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Diagnostic {
    ExitFailure,
    ChecksFailed,
    ProcessMismatch,
    IdentityUnavailable,
    BudgetExceeded,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
    pub errors: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Record {
    Git {
        id: String,
        head: Option<String>,
        detached: bool,
        dirty_count: Option<u32>,
        commit_time: Option<u64>,
    },
    Job {
        id: String,
        status: Status,
        basis: Basis,
        exit_code: Option<i32>,
        duration_ms: Option<u64>,
        checks: Option<Counts>,
        diagnostic: Option<Diagnostic>,
    },
    Cli {
        id: String,
        runtime: Runtime,
        status: Status,
        process: ProcessState,
    },
    Release {
        id: String,
        commit: String,
        status: Status,
        basis: Basis,
    },
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Runtime {
    Claude,
    Codex,
    Antigravity,
    Kimi,
    Other,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProcessState {
    Running,
    Exited,
    Mismatch,
    Unavailable,
    Denied,
    Unsupported,
}

fn commit(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}
impl Record {
    pub fn id(&self) -> &str {
        match self {
            Self::Git { id, .. }
            | Self::Job { id, .. }
            | Self::Cli { id, .. }
            | Self::Release { id, .. } => id,
        }
    }
    fn valid_for(&self, adapter: Adapter) -> bool {
        if !safe_id(self.id()) {
            return false;
        }
        match self {
            Self::Git { head, .. } => {
                adapter == Adapter::GitV1 && head.as_deref().is_none_or(commit)
            }
            Self::Job { status, basis, .. } => {
                adapter == Adapter::JobIndexV1
                    && matches!(
                        status,
                        Status::Unknown
                            | Status::Queued
                            | Status::Running
                            | Status::Succeeded
                            | Status::Failed
                            | Status::Cancelled
                    )
                    && matches!(basis, Basis::ProducerReported | Basis::ProcessObserved)
            }
            Self::Cli { status, .. } => {
                adapter == Adapter::CliIndexV1
                    && matches!(
                        status,
                        Status::Unknown
                            | Status::Running
                            | Status::Succeeded
                            | Status::Failed
                            | Status::Cancelled
                    )
            }
            Self::Release {
                commit: head,
                status,
                basis,
                ..
            } => {
                adapter == Adapter::ReleaseIndexV1
                    && commit(head)
                    && matches!(
                        (status, basis),
                        (
                            Status::Built | Status::Installed,
                            Basis::ManifestPresent | Basis::ProducerReported
                        ) | (Status::Serving, Basis::ProcessObserved)
                    )
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SourceReport {
    pub source_id: String,
    pub adapter: Adapter,
    /// Sender time is informational; receipt age determines freshness.
    pub observed_at: u64,
    pub state: SourceState,
    pub truncated: bool,
    pub more: Option<u32>,
    pub records: Vec<Record>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub format: u32,
    pub sequence: u64,
    pub sources: Vec<SourceReport>,
}
impl Report {
    pub fn validate(&self) -> Result<(), Error> {
        if self.format != 1 || self.sequence == 0 {
            return Err(Error::Malformed);
        }
        if self.sources.len() > MAX_SOURCES {
            return Err(Error::Limit);
        }
        let mut rows = 0usize;
        let mut sources = std::collections::BTreeSet::new();
        for s in &self.sources {
            rows = rows.saturating_add(s.records.len());
            if rows > MAX_ROWS {
                return Err(Error::Limit);
            }
            if !safe_id(&s.source_id)
                || !sources.insert(&s.source_id)
                || (!matches!(s.state, SourceState::Ready | SourceState::Truncated)
                    && !s.records.is_empty())
                || (s.state == SourceState::Truncated && !s.truncated)
                || (s.more.is_some_and(|n| n > 0) && !s.truncated)
            {
                return Err(Error::Malformed);
            }
            let mut ids = std::collections::BTreeSet::new();
            for row in &s.records {
                if !row.valid_for(s.adapter) || !ids.insert(row.id()) {
                    return Err(Error::Malformed);
                }
            }
        }
        Ok(())
    }
}
