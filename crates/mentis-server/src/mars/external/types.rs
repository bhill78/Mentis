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
    /// One lane (a Git working tree) as its lane export read it from the lane's own `.git`
    /// files: no Git command, no working-tree scan, so no dirty count is ever claimed.
    Git {
        id: String,
        branch: Option<String>,
        head: Option<String>,
        detached: bool,
        /// When HEAD last moved (the reflog's last entry), seconds since the epoch.
        moved_at: Option<u64>,
        /// That entry's action word only (`commit`, `checkout`, `merge`...), never its message.
        last_action: Option<String>,
    },
    Job {
        id: String,
        status: Status,
        basis: Basis,
        exit_code: Option<i32>,
        duration_ms: Option<u64>,
        checks: Option<Counts>,
        diagnostic: Option<Diagnostic>,
        /// The producer's last change of this record, seconds since the epoch.
        updated_at: Option<u64>,
    },
    Cli {
        id: String,
        runtime: Runtime,
        status: Status,
        process: ProcessState,
        version: Option<String>,
        updated_at: Option<u64>,
    },
    Release {
        id: String,
        commit: String,
        status: Status,
        basis: Basis,
        updated_at: Option<u64>,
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

pub fn commit(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}
/// A branch name as Git allows it, narrowed: ref characters only, no `..`, at most 200 bytes.
pub fn safe_branch(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && !value.contains("..")
        && !value.starts_with(['/', '-', '.'])
        && !value.ends_with(['/', '.'])
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
}
/// A runtime's version as it names itself (`2.1.300`), nothing more.
pub fn safe_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-' | b'_'))
}
/// A reflog action word (`commit`, `checkout`, `rebase (finish)`), never a message.
pub fn safe_action(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value.as_bytes()[0].is_ascii_lowercase()
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || matches!(b, b' ' | b'(' | b')' | b'-' | b'_'))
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
            Self::Git {
                head,
                branch,
                last_action,
                ..
            } => {
                adapter == Adapter::GitV1
                    && head.as_deref().is_none_or(commit)
                    && branch.as_deref().is_none_or(safe_branch)
                    && last_action.as_deref().is_none_or(safe_action)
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
            Self::Cli {
                status, version, ..
            } => {
                adapter == Adapter::CliIndexV1
                    && version.as_deref().is_none_or(safe_version)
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
    /// How old the export was when read (seconds, the collecting machine's clock): its
    /// producer's `written_at` or the file's modification time. `None`: no export was read.
    #[serde(default)]
    pub export_age_s: Option<u64>,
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
