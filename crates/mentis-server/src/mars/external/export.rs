//! The producer of one machine's external-activity exports (`mentis-server external-export`):
//! it converts the same machine-local files the Antigravity original read
//! (`reference-exact/prototype/server.py`, `collect_external_coordinator_records`) into the
//! fixed-name, metadata-only exports `manifests.rs` reads. It is a separate process from the node
//! and the server, run by the machine's operator; the only files it writes are those exports,
//! each replaced whole through a temporary beside it, in the export directory it is given.
//!
//! What it reads, all read-only and bounded, never following a link:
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
//!   update time; never its working directory, name, socket or anything else.
//!
//! Names that are not safe ids are skipped, never rewritten into one.
use super::{
    manifests,
    process::{Identity, Reference},
    types::*,
};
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
const ENTRIES_MOST: usize = 4096;
const MANIFEST_MOST: u64 = 64 * 1024;
const SESSION_MOST: u64 = 16 * 1024;

/// What one export run reads. Each is optional: an export with no source is not written.
#[derive(Clone, Debug, Default)]
pub struct Sources {
    pub lanes: Option<PathBuf>,
    pub job_roots: Vec<PathBuf>,
    pub releases: Option<PathBuf>,
    pub claude_sessions: Option<PathBuf>,
}

/// What one run wrote: per export, its rows and the entries skipped (unsafe names, unreadable).
#[derive(Debug, Default, PartialEq)]
pub struct Written {
    pub exports: Vec<(&'static str, usize, usize)>,
}

fn secs(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

/// Up to `most` bytes of a regular file that is not a link, or `None`.
fn read_capped(path: &Path, most: u64) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > most {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(most + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= most).then_some(bytes)
}

/// The last `tail` bytes of a regular file that is not a link.
fn read_tail(path: &Path, tail: u64) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(tail))).ok()?;
    let mut bytes = Vec::new();
    file.take(tail).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Entries of `dir` (not following links), with their names and kinds, at most [`ENTRIES_MOST`].
fn entries(dir: &Path) -> Vec<(String, fs::Metadata, PathBuf)> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    read.take(ENTRIES_MOST)
        .filter_map(Result::ok)
        .filter_map(|e| {
            let meta = fs::symlink_metadata(e.path()).ok()?;
            Some((e.file_name().to_string_lossy().into_owned(), meta, e.path()))
        })
        .collect()
}

fn newest_first(rows: &mut [(String, fs::Metadata, PathBuf)]) {
    rows.sort_by_key(|(name, meta, _)| {
        (
            std::cmp::Reverse(meta.modified().ok().and_then(secs).unwrap_or(0)),
            name.clone(),
        )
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
pub fn lanes(dir: &Path) -> (Vec<Value>, usize) {
    let mut found: Vec<_> = entries(dir)
        .into_iter()
        .filter(|(_, meta, path)| {
            meta.file_type().is_dir()
                && fs::symlink_metadata(path.join(".git")).is_ok_and(|m| m.file_type().is_dir())
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let mut skipped = 0;
    let mut rows = Vec::new();
    for (name, _, path) in found {
        if rows.len() >= LANES_MOST || !safe_id(&name) {
            skipped += 1;
            continue;
        }
        let git = path.join(".git");
        let head_file = read_capped(&git.join("HEAD"), 256)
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
            read_tail(&git.join("logs").join("HEAD"), REFLOG_TAIL)
                .map(|t| reflog_last(&t))
                .unwrap_or((None, None, None));
        if head.is_none() {
            head = moved_to;
        }
        if detached {
            branch = None;
        }
        rows.push(
            json!({"id": name, "branch": branch, "head": head, "detached": detached,
            "moved_at": moved_at, "last_action": last_action}),
        );
    }
    (rows, skipped)
}

/// The jobs export's records: job log and script names with their times, newest first.
pub fn jobs(roots: &[PathBuf]) -> (Vec<Value>, usize) {
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    let mut skipped = 0;
    for root in roots {
        for (dir, suffix, most) in [
            (root.join("logs"), ".log", JOB_LOGS_MOST),
            (root.clone(), ".sh", JOB_SCRIPTS_MOST),
        ] {
            let mut found: Vec<_> = entries(&dir)
                .into_iter()
                .filter(|(name, meta, _)| meta.file_type().is_file() && name.ends_with(suffix))
                .collect();
            newest_first(&mut found);
            for (name, meta, _) in found.into_iter().take(most) {
                let id = &name[..name.len() - suffix.len()];
                if !safe_id(id) || !seen.insert(id.to_owned()) {
                    skipped += 1;
                    continue;
                }
                rows.push(json!({"id": id, "status": "unknown",
                    "updated_at": meta.modified().ok().and_then(secs)}));
            }
        }
    }
    (rows, skipped)
}

/// The commit a release folder names: `RELEASE.json`'s `source.commit`, else
/// `bin/FRONT-PROVENANCE.json`'s `commit`. Nothing else of either file is kept.
fn release_commit(folder: &Path) -> Option<String> {
    let pick = |file: PathBuf, pointer: &str| {
        let bytes = read_capped(&file, MANIFEST_MOST)?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        value
            .pointer(pointer)
            .and_then(Value::as_str)
            .filter(|c| commit(c))
            .map(str::to_ascii_lowercase)
    };
    pick(folder.join("RELEASE.json"), "/source/commit")
        .or_else(|| pick(folder.join("bin").join("FRONT-PROVENANCE.json"), "/commit"))
}

/// The releases export's records: the newest release folders that name their commit.
pub fn releases(dir: &Path) -> (Vec<Value>, usize) {
    let mut found: Vec<_> = entries(dir)
        .into_iter()
        .filter(|(_, meta, _)| meta.file_type().is_dir())
        .collect();
    newest_first(&mut found);
    let mut skipped = 0;
    let mut rows = Vec::new();
    for (name, meta, path) in found.into_iter().take(RELEASES_MOST) {
        match release_commit(&path) {
            Some(c) if safe_id(&name) => rows.push(json!({"id": name, "commit": c,
                "status": "built", "updated_at": meta.modified().ok().and_then(secs)})),
            _ => skipped += 1,
        }
    }
    (rows, skipped)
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
        let boot = read_capped(Path::new("/proc/sys/kernel/random/boot_id"), 64)?;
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

/// The CLI export's records: Claude Code's live sessions. A session file exists while its
/// session is open, so each is reported `running`; the collector shows it running only when
/// the process with that pid has the same start.
pub fn claude_sessions(dir: &Path) -> (Vec<Value>, usize) {
    let mut found: Vec<_> = entries(dir)
        .into_iter()
        .filter(|(name, meta, _)| meta.file_type().is_file() && name.ends_with(".json"))
        .collect();
    newest_first(&mut found);
    let mut skipped = 0;
    let mut rows = Vec::new();
    let mut ids = BTreeSet::new();
    for (_, _, path) in found.into_iter() {
        if rows.len() >= SESSIONS_MOST {
            skipped += 1;
            continue;
        }
        let Some(value) =
            read_capped(&path, SESSION_MOST).and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            skipped += 1;
            continue;
        };
        let id = value["sessionId"].as_str().filter(|s| safe_id(s));
        let pid = value["pid"]
            .as_u64()
            .filter(|p| *p > 0 && *p <= i32::MAX as u64);
        let (Some(id), Some(pid)) = (id, pid) else {
            skipped += 1;
            continue;
        };
        if !ids.insert(id.to_owned()) {
            skipped += 1;
            continue;
        }
        let start = match &value["procStart"] {
            Value::String(s) => s.parse::<u64>().ok(),
            Value::Number(n) => n.as_u64(),
            _ => None,
        };
        let process = Reference {
            pid: pid as u32,
            identity: start.and_then(identity_of),
        };
        rows.push(json!({"id": id, "runtime": "claude", "status": "running",
            "process": process,
            "version": value["version"].as_str().filter(|v| safe_version(v)),
            "updated_at": value["updatedAt"].as_u64().map(|ms| ms / 1000)}));
    }
    (rows, skipped)
}

/// `(file, schema)` of each export kind.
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

/// The bytes of one export, checked against the reader's own strict parse before it is written;
/// rows past the reader's limits are dropped from the end (oldest or last) until it fits.
pub fn render(adapter: Adapter, mut records: Vec<Value>) -> Result<Vec<u8>, Error> {
    let (_, schema, _) = FILES
        .iter()
        .find(|(_, _, a)| *a == adapter)
        .ok_or(Error::Unsupported)?;
    records.truncate(MAX_ROWS);
    loop {
        let bytes = serde_json::to_vec(&json!({"format": 1, "schema": schema,
            "producer": "mentis_export_v1", "records": records}))
        .map_err(|_| Error::Malformed)?;
        if bytes.len() <= MAX_FILE {
            manifests::project(adapter, &bytes, &BTreeSet::new())?;
            return Ok(bytes);
        }
        if records.pop().is_none() {
            return Err(Error::Limit);
        }
    }
}

/// Replace `dir/name` whole with `bytes`, through a temporary beside it and a rename.
fn replace(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let temporary = dir.join(format!(".{name}.{}.tmp", std::process::id()));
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

/// One export run: each configured source read and its export replaced in `to`.
pub fn run(sources: &Sources, to: &Path) -> Result<Written, String> {
    let meta = fs::symlink_metadata(to).map_err(|e| format!("--to: {e}"))?;
    if !meta.file_type().is_dir() {
        return Err("--to is not a directory (a link is not followed)".into());
    }
    let mut out = Written::default();
    let mut plan: Vec<(Adapter, (Vec<Value>, usize))> = Vec::new();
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
    for (adapter, (rows, skipped)) in plan {
        let (file, _, _) = FILES
            .iter()
            .find(|(_, _, a)| *a == adapter)
            .expect("listed");
        let count = rows.len();
        let bytes = render(adapter, rows).map_err(|e| format!("{file}: not written ({e:?})"))?;
        replace(to, file, &bytes).map_err(|e| format!("{file}: not written ({e})"))?;
        out.exports.push((file, count, skipped));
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
        match run(&sources, &to) {
            Ok(written) => {
                for (file, rows, skipped) in &written.exports {
                    println!("external-export: {file}: {rows} row(s), {skipped} skipped");
                }
            }
            Err(why) => {
                eprintln!("external-export: {why}");
                if every.is_none() {
                    return std::process::ExitCode::FAILURE;
                }
            }
        }
        match every {
            Some(s) => std::thread::sleep(std::time::Duration::from_secs(s)),
            None => return std::process::ExitCode::SUCCESS,
        }
    }
}
