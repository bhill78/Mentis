//! The producer of one machine's external-activity exports (`mentis-server external-export`):
//! it converts the same machine-local files the Antigravity original read
//! (`reference-exact/prototype/server.py`, `collect_external_coordinator_records`) into the
//! fixed-name, metadata-only exports `manifests.rs` reads. It is a separate process from the node
//! and the server, run by the machine's operator; the only files it writes are those exports,
//! each replaced whole through a uniquely named temporary beside it, in the export directory.
//!
//! What it reads, read-only and bounded. Every file is opened beneath its configured source
//! root without following a link at any component (`paths::open_beneath`: POSIX `openat` with
//! `O_NOFOLLOW|O_NONBLOCK` step by step, Windows reparse points refused at each step), and must
//! be a regular, singly linked file. Directories are checked the same way before they are
//! listed; only names and times are taken from a listing.
//! - `--lanes <dir>`: each subdirectory with a `.git` directory (at most [`LANES_MOST`]): its
//!   `.git/HEAD` (at most 256 bytes) and the last [`REFLOG_TAIL`] bytes of `.git/logs/HEAD`, for
//!   the branch or detached commit, the commit HEAD moved to, when, and that entry's action word.
//!   No Git command runs; the working tree is never listed, so no dirty count is claimed.
//! - `--job-root <dir>` (repeatable): the names and times of the newest [`JOB_LOGS_MOST`]
//!   `logs/*.log` and [`JOB_SCRIPTS_MOST`] `*.sh` directly in it. No log or script is opened, so a
//!   job's outcome is `unknown` here (a node job's outcome is Mentis's own record).
//! - `--releases <dir>`: the newest [`RELEASES_MOST`] release folders, and from each only the
//!   commit in its `RELEASE.json` (`source.commit`) or `bin/FRONT-PROVENANCE.json` (`commit`).
//! - `--claude-sessions <dir>`: Claude Code's live-session files (`<pid>.json`, at most
//!   [`SESSIONS_MOST`]), and from each only its pid, process start, session id, version and
//!   update time (a typed read: nothing else is kept).
//!
//! Each export says when it was written (`written_at`), whether its source could be read
//! (`source_state`: a missing or unreadable source is `unavailable`/`denied` with no records,
//! never an empty success), and whether its caps cut it (`truncated`, `more`). Names that are not
//! safe ids are left out and counted in `more`, never rewritten into one.
use super::{
    manifests, paths,
    process::{Identity, Reference},
    types::*,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const LANES_MOST: usize = 128;
pub const JOB_LOGS_MOST: usize = 12;
pub const JOB_SCRIPTS_MOST: usize = 8;
pub const RELEASES_MOST: usize = 8;
pub const SESSIONS_MOST: usize = 32;
/// How much of the end of a lane's reflog is read.
pub const REFLOG_TAIL: u64 = 4096;
/// The most directory entries looked at in any one source directory.
pub const ENTRIES_MOST: usize = 4096;
const MANIFEST_MOST: u64 = 64 * 1024;
const SESSION_MOST: u64 = 16 * 1024;
/// A temporary of an earlier run older than this is removed before writing.
const STALE_TEMPORARY_S: u64 = 600;

/// What one export run reads. Each is optional: an export with no source is not written.
#[derive(Clone, Debug, Default)]
pub struct Sources {
    pub lanes: Option<PathBuf>,
    pub job_roots: Vec<PathBuf>,
    pub releases: Option<PathBuf>,
    pub claude_sessions: Option<PathBuf>,
}

/// What one source gave: its rows, whether it could be read, and what its caps left out.
#[derive(Debug, Default)]
pub struct Gathered {
    pub rows: Vec<Value>,
    /// `None`: read; `Some(Unavailable | Denied)`: the source could not be read at all.
    pub failed: Option<Error>,
    /// Entries left out: over a cap, unsafe names, unreadable entries.
    pub omitted: usize,
    /// Whether the count of what was left out is itself unknown (a listing cap, a partly
    /// unreadable source).
    pub omitted_unknown: bool,
}

/// One export written: its file, rows, entries left out (and whether that count is known), and
/// the source state it carries.
#[derive(Debug, PartialEq)]
pub struct WrittenExport {
    pub file: &'static str,
    pub rows: usize,
    pub omitted: usize,
    pub source_state: &'static str,
}

/// What one run wrote, and the exports that could not be written (with why).
#[derive(Debug, Default, PartialEq)]
pub struct Written {
    pub exports: Vec<WrittenExport>,
    pub failed: Vec<(&'static str, String)>,
}

fn secs(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

fn now() -> u64 {
    secs(SystemTime::now()).unwrap_or(0)
}

/// Up to `most` bytes of an opened regular file.
fn read_capped(mut file: File, most: u64) -> Option<Vec<u8>> {
    if file.metadata().ok()?.len() > most {
        return None;
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(most + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= most).then_some(bytes)
}

/// The last `tail` bytes of an opened regular file.
fn read_tail(mut file: File, tail: u64) -> Option<Vec<u8>> {
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(tail))).ok()?;
    let mut bytes = Vec::new();
    file.take(tail).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// One listed entry: its name, kind and modification time (never followed).
struct Entry {
    name: String,
    is_dir: bool,
    is_file: bool,
    modified: Option<u64>,
}

/// The entries of `root/rel...` once that is checked to be a real directory reached without a
/// link (`rel` empty: `root` itself), at most [`ENTRIES_MOST`]; and whether that cap was hit.
fn listing(root: &Path, rel: &[&str]) -> Result<(Vec<Entry>, bool), Error> {
    if rel.is_empty() {
        paths::real_root(root)?;
    } else {
        paths::dir_beneath(root, rel)?;
    }
    let dir = rel.iter().fold(root.to_path_buf(), |p, n| p.join(n));
    let read = fs::read_dir(&dir).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Error::Unavailable
        } else {
            Error::Denied
        }
    })?;
    let mut out = Vec::new();
    let mut capped = false;
    for entry in read {
        if out.len() >= ENTRIES_MOST {
            capped = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        // The entry's own type: a link is neither a directory nor a file here.
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        let kind = meta.file_type();
        out.push(Entry {
            name: entry.file_name().to_string_lossy().into_owned(),
            is_dir: kind.is_dir(),
            is_file: kind.is_file(),
            modified: meta.modified().ok().and_then(secs),
        });
    }
    Ok((out, capped))
}

fn newest_first(entries: &mut [Entry]) {
    entries.sort_by(|a, b| {
        b.modified
            .unwrap_or(0)
            .cmp(&a.modified.unwrap_or(0))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// One reflog line's commit moved to, time, and action word.
pub fn reflog_last(tail: &[u8]) -> (Option<String>, Option<u64>, Option<String>) {
    let text = String::from_utf8_lossy(tail);
    let Some(line) = text.lines().rev().find(|l| !l.trim().is_empty()) else {
        return (None, None, None);
    };
    let (meta, message) = line.split_once('\t').unwrap_or((line, ""));
    let new = meta
        .split_whitespace()
        .nth(1)
        .filter(|c| commit(c))
        .map(str::to_ascii_lowercase);
    let at = meta
        .rsplit_once("> ")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .and_then(|t| t.parse::<u64>().ok());
    let action = message
        .split_once(':')
        .map(|(word, _)| word.trim().to_ascii_lowercase())
        .filter(|w| safe_action(w));
    (new, at, action)
}

/// The lanes export's records: one per lane directory with a `.git` directory.
pub fn lanes(dir: &Path) -> Gathered {
    let (mut found, capped) = match listing(dir, &[]) {
        Ok(listed) => listed,
        Err(e) => {
            return Gathered {
                failed: Some(e),
                ..Gathered::default()
            };
        }
    };
    found.retain(|e| e.is_dir && paths::dir_beneath(dir, &[&e.name, ".git"]).is_ok());
    found.sort_by(|a, b| a.name.cmp(&b.name));
    let mut out = Gathered {
        omitted_unknown: capped,
        ..Gathered::default()
    };
    for e in found {
        if out.rows.len() >= LANES_MOST || !safe_id(&e.name) {
            out.omitted += 1;
            continue;
        }
        let name = e.name.as_str();
        let head_file = paths::open_beneath(dir, &[name, ".git", "HEAD"])
            .ok()
            .and_then(|f| read_capped(f, 256))
            .map(|b| String::from_utf8_lossy(&b).trim().to_owned());
        let (mut branch, mut head, mut detached) = (None, None, false);
        match head_file.as_deref() {
            Some(h) if h.starts_with("ref: ") => {
                branch = h[5..]
                    .trim()
                    .strip_prefix("refs/heads/")
                    .filter(|b| safe_branch(b))
                    .map(str::to_owned);
            }
            Some(h) if commit(h) => {
                detached = true;
                head = Some(h.to_ascii_lowercase());
            }
            _ => {}
        }
        let (moved_to, moved_at, last_action) =
            paths::open_beneath(dir, &[name, ".git", "logs", "HEAD"])
                .ok()
                .and_then(|f| read_tail(f, REFLOG_TAIL))
                .map(|t| reflog_last(&t))
                .unwrap_or((None, None, None));
        if head.is_none() {
            head = moved_to;
        }
        if detached {
            branch = None;
        }
        out.rows.push(
            json!({"id": name, "branch": branch, "head": head, "detached": detached,
            "moved_at": moved_at, "last_action": last_action}),
        );
    }
    out
}

/// The jobs export's records: job log and script names with their times, newest first. A job
/// root that cannot be read fails the export when it is the only one, else makes it partial.
pub fn jobs(roots: &[PathBuf]) -> Gathered {
    let mut out = Gathered::default();
    let mut seen = BTreeSet::new();
    let mut failures = Vec::new();
    for root in roots {
        let mut places = Vec::new();
        match listing(root, &[]) {
            Ok(listed) => places.push((listed, ".sh", JOB_SCRIPTS_MOST)),
            Err(e) => {
                failures.push(e);
                continue;
            }
        }
        match listing(root, &["logs"]) {
            Ok(listed) => places.insert(0, (listed, ".log", JOB_LOGS_MOST)),
            // A job root with no logs yet has no logs: nothing is left out.
            Err(Error::Unavailable) => {}
            Err(_) => out.omitted_unknown = true,
        }
        for ((mut found, capped), suffix, most) in places {
            out.omitted_unknown |= capped;
            found.retain(|e| e.is_file && e.name.ends_with(suffix));
            newest_first(&mut found);
            for (n, e) in found.into_iter().enumerate() {
                let id = &e.name[..e.name.len() - suffix.len()];
                if n >= most || !safe_id(id) || !seen.insert(id.to_owned()) {
                    out.omitted += 1;
                    continue;
                }
                out.rows
                    .push(json!({"id": id, "status": "unknown", "updated_at": e.modified}));
            }
        }
    }
    if !failures.is_empty() {
        if failures.len() == roots.len() {
            out.failed = Some(failures[0]);
        } else {
            out.omitted_unknown = true;
        }
    }
    out
}

/// The commit a release folder names: `RELEASE.json`'s `source.commit`, else
/// `bin/FRONT-PROVENANCE.json`'s `commit`. Nothing else of either file is kept.
fn release_commit(dir: &Path, name: &str) -> Option<String> {
    let pick = |rel: &[&str], pointer: &str| {
        let bytes = read_capped(paths::open_beneath(dir, rel).ok()?, MANIFEST_MOST)?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        value
            .pointer(pointer)
            .and_then(Value::as_str)
            .filter(|c| commit(c))
            .map(str::to_ascii_lowercase)
    };
    pick(&[name, "RELEASE.json"], "/source/commit")
        .or_else(|| pick(&[name, "bin", "FRONT-PROVENANCE.json"], "/commit"))
}

/// The releases export's records: the newest release folders that name their commit.
pub fn releases(dir: &Path) -> Gathered {
    let (mut found, capped) = match listing(dir, &[]) {
        Ok(listed) => listed,
        Err(e) => {
            return Gathered {
                failed: Some(e),
                ..Gathered::default()
            };
        }
    };
    found.retain(|e| e.is_dir);
    newest_first(&mut found);
    let mut out = Gathered {
        omitted_unknown: capped,
        ..Gathered::default()
    };
    for (n, e) in found.into_iter().enumerate() {
        let named = (n < RELEASES_MOST && safe_id(&e.name))
            .then(|| release_commit(dir, &e.name))
            .flatten();
        match named {
            Some(c) => out.rows.push(json!({"id": e.name, "commit": c,
                "status": "built", "updated_at": e.modified})),
            None => out.omitted += 1,
        }
    }
    out
}

/// This machine's process identity for a referenced start: Windows' creation FILETIME, or on
/// Linux the start ticks with this machine's boot id and this process's PID namespace.
fn identity_of(start: u64) -> Option<Identity> {
    #[cfg(windows)]
    {
        Some(Identity::Windows {
            created_filetime: start,
        })
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let boot = read_capped(
            paths::open_beneath(Path::new("/proc/sys/kernel/random"), &["boot_id"]).ok()?,
            64,
        )?;
        let boot_id = String::from_utf8(boot).ok()?.trim().to_owned();
        let pid_namespace = fs::metadata("/proc/self/ns/pid").ok()?.ino();
        Some(Identity::Linux {
            boot_id,
            pid_namespace,
            start_ticks: start,
        })
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = start;
        None
    }
}

/// The only fields of a Claude Code session file that are read; everything else in it (its
/// working directory, name, socket...) is skipped by the parser and never held.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    pid: Option<u64>,
    session_id: Option<String>,
    proc_start: Option<Value>,
    version: Option<String>,
    updated_at: Option<u64>,
}

/// The CLI export's records: Claude Code's live sessions. A session file exists while its
/// session is open, so each is reported `running`; the collector shows it running only when
/// the process with that pid has the same start.
pub fn claude_sessions(dir: &Path) -> Gathered {
    let (mut found, capped) = match listing(dir, &[]) {
        Ok(listed) => listed,
        Err(e) => {
            return Gathered {
                failed: Some(e),
                ..Gathered::default()
            };
        }
    };
    found.retain(|e| e.is_file && e.name.ends_with(".json"));
    newest_first(&mut found);
    let mut out = Gathered {
        omitted_unknown: capped,
        ..Gathered::default()
    };
    let mut ids = BTreeSet::new();
    for e in found {
        if out.rows.len() >= SESSIONS_MOST {
            out.omitted += 1;
            continue;
        }
        let session = paths::open_beneath(dir, &[&e.name])
            .ok()
            .and_then(|f| read_capped(f, SESSION_MOST))
            .and_then(|b| serde_json::from_slice::<Session>(&b).ok());
        let Some(session) = session else {
            out.omitted += 1;
            continue;
        };
        let id = session.session_id.filter(|s| safe_id(s));
        let pid = session.pid.filter(|p| *p > 0 && *p <= i32::MAX as u64);
        let (Some(id), Some(pid)) = (id, pid) else {
            out.omitted += 1;
            continue;
        };
        if !ids.insert(id.clone()) {
            out.omitted += 1;
            continue;
        }
        let start = match &session.proc_start {
            Some(Value::String(s)) => s.parse::<u64>().ok(),
            Some(Value::Number(n)) => n.as_u64(),
            _ => None,
        };
        let process = Reference {
            pid: pid as u32,
            identity: start.and_then(identity_of),
        };
        out.rows
            .push(json!({"id": id, "runtime": "claude", "status": "running",
            "process": process,
            "version": session.version.filter(|v| safe_version(v)),
            "updated_at": session.updated_at.map(|ms| ms / 1000)}));
    }
    out
}

/// `(file, schema, adapter)` of each export kind.
const FILES: [(&str, &str, Adapter); 4] = [
    ("lanes-v1.json", "lane-index-v1", Adapter::GitV1),
    ("jobs-v1.json", "job-index-v1", Adapter::JobIndexV1),
    ("cli-v1.json", "cli-index-v1", Adapter::CliIndexV1),
    (
        "releases-v1.json",
        "release-index-v1",
        Adapter::ReleaseIndexV1,
    ),
];

/// The bytes of one export, checked against the reader's own strict parse before it is written.
/// Rows past the reader's limits are dropped from the end (oldest or last) until it fits, and
/// counted as left out: the export then says it is truncated.
pub fn render(adapter: Adapter, gathered: Gathered, written_at: u64) -> Result<Vec<u8>, Error> {
    let (_, schema, _) = FILES
        .iter()
        .find(|(_, _, a)| *a == adapter)
        .ok_or(Error::Unsupported)?;
    let Gathered {
        mut rows,
        failed,
        mut omitted,
        omitted_unknown,
    } = gathered;
    let source_state = match failed {
        None => "ready",
        Some(Error::Unavailable) => "unavailable",
        Some(_) => "denied",
    };
    if failed.is_some() {
        rows.clear();
    }
    if rows.len() > MAX_ROWS {
        omitted += rows.len() - MAX_ROWS;
        rows.truncate(MAX_ROWS);
    }
    loop {
        let truncated = failed.is_none() && (omitted > 0 || omitted_unknown);
        let more =
            (truncated && !omitted_unknown).then(|| u32::try_from(omitted).unwrap_or(u32::MAX));
        let bytes = serde_json::to_vec(&json!({"format": 1, "schema": schema,
            "producer": "mentis_export_v1", "written_at": written_at,
            "source_state": source_state, "truncated": truncated, "more": more,
            "records": rows}))
        .map_err(|_| Error::Malformed)?;
        if bytes.len() <= MAX_FILE {
            manifests::export_meta(&bytes)?;
            manifests::project(adapter, &bytes, &BTreeSet::new())?;
            return Ok(bytes);
        }
        if rows.pop().is_none() {
            return Err(Error::Limit);
        }
        omitted += 1;
    }
}

/// Replace `dir/name` whole with `bytes`, through a uniquely named temporary beside it and a
/// rename. A temporary an earlier, interrupted run left for this name is removed first.
fn replace(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let prefix = format!(".{name}.");
    if let Ok(read) = fs::read_dir(dir) {
        for entry in read.take(ENTRIES_MOST).flatten() {
            let leftover = entry.file_name().to_string_lossy().into_owned();
            let old = fs::symlink_metadata(entry.path()).ok().filter(|m| {
                m.file_type().is_file()
                    && m.modified()
                        .ok()
                        .and_then(secs)
                        .is_some_and(|t| now().saturating_sub(t) > STALE_TEMPORARY_S)
            });
            if leftover.starts_with(&prefix) && leftover.ends_with(".tmp") && old.is_some() {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let temporary = dir.join(format!("{prefix}{}.{nanos}.tmp", std::process::id()));
    let written = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, dir.join(name))
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

/// One export run: each configured source read and its export replaced in `to`. One export that
/// cannot be written does not stop the others; `failed` says which and why.
pub fn run(sources: &Sources, to: &Path) -> Result<Written, String> {
    let meta = fs::symlink_metadata(to).map_err(|e| format!("--to: {e}"))?;
    if !meta.file_type().is_dir() {
        return Err("--to is not a directory (a link is not followed)".into());
    }
    let mut out = Written::default();
    let mut plan: Vec<(Adapter, Gathered)> = Vec::new();
    if let Some(dir) = &sources.lanes {
        plan.push((Adapter::GitV1, lanes(dir)));
    }
    if !sources.job_roots.is_empty() {
        plan.push((Adapter::JobIndexV1, jobs(&sources.job_roots)));
    }
    if let Some(dir) = &sources.claude_sessions {
        plan.push((Adapter::CliIndexV1, claude_sessions(dir)));
    }
    if let Some(dir) = &sources.releases {
        plan.push((Adapter::ReleaseIndexV1, releases(dir)));
    }
    let at = now();
    for (adapter, gathered) in plan {
        let (file, _, _) = FILES
            .iter()
            .find(|(_, _, a)| *a == adapter)
            .expect("listed");
        let (rows, omitted) = (gathered.rows.len(), gathered.omitted);
        let source_state = match gathered.failed {
            None => "ready",
            Some(Error::Unavailable) => "unavailable",
            Some(_) => "denied",
        };
        let written = render(adapter, gathered, at)
            .map_err(|e| format!("not rendered ({e:?})"))
            .and_then(|bytes| replace(to, file, &bytes).map_err(|e| format!("not written ({e})")));
        match written {
            Ok(()) => out.exports.push(WrittenExport {
                file,
                rows: if source_state == "ready" { rows } else { 0 },
                omitted,
                source_state,
            }),
            Err(why) => out.failed.push((file, why)),
        }
    }
    Ok(out)
}

const USAGE: &str = "mentis-server external-export --to <export dir> [--lanes <dir>] [--job-root <dir>]... [--releases <dir>] [--claude-sessions <dir>] [--every <seconds, 30..3600>]";

/// `mentis-server external-export ...`: once, or every `--every` seconds until stopped.
pub fn main(args: &[String]) -> std::process::ExitCode {
    let mut sources = Sources::default();
    let (mut to, mut every) = (None, None);
    let mut given = args.iter();
    while let Some(flag) = given.next() {
        let Some(value) = given.next() else {
            eprintln!("{flag} needs a value.\n{USAGE}");
            return std::process::ExitCode::from(2);
        };
        let path = PathBuf::from(value);
        match flag.as_str() {
            "--to" => to = Some(path),
            "--lanes" => sources.lanes = Some(path),
            "--job-root" => sources.job_roots.push(path),
            "--releases" => sources.releases = Some(path),
            "--claude-sessions" => sources.claude_sessions = Some(path),
            "--every" => match value.parse::<u64>() {
                Ok(s) if (30..=3600).contains(&s) => every = Some(s),
                _ => {
                    eprintln!("--every is 30 to 3600 seconds.\n{USAGE}");
                    return std::process::ExitCode::from(2);
                }
            },
            other => {
                eprintln!("{other} is not a flag of external-export.\n{USAGE}");
                return std::process::ExitCode::from(2);
            }
        }
    }
    let Some(to) = to else {
        eprintln!("--to is needed.\n{USAGE}");
        return std::process::ExitCode::from(2);
    };
    loop {
        let mut failed = false;
        match run(&sources, &to) {
            Ok(written) => {
                for e in &written.exports {
                    println!(
                        "external-export: {}: {} ({} row(s), {} left out)",
                        e.file, e.source_state, e.rows, e.omitted
                    );
                }
                for (file, why) in &written.failed {
                    eprintln!("external-export: {file}: {why}");
                    failed = true;
                }
            }
            Err(why) => {
                eprintln!("external-export: {why}");
                failed = true;
            }
        }
        match every {
            Some(s) => std::thread::sleep(std::time::Duration::from_secs(s)),
            None if failed => return std::process::ExitCode::FAILURE,
            None => return std::process::ExitCode::SUCCESS,
        }
    }
}
