//! A hand-started session's outbox: `mentis.outbox.Outbox`, file for file, so a write kept by one
//! bridge (Python's or this) is resent by the other. One file per session (execution), under the
//! participant: `<dir>/<participant>/<execution>.jsonl`, `{"t": "put", "key", "op", "args", "at"}`
//! and `{"t": "ack", "key", "at"}` lines; `<execution>.live` held locked for the session's life;
//! `<execution>.jsonl.lock` taken around each append.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::pyjson::{self, V};

/// `COMPACT_AT`.
const COMPACT_AT: usize = 200;
/// `MAX_AGE_S`.
pub const MAX_AGE_S: f64 = 7.0 * 24.0 * 3600.0;
const LOCK_STALE_S: f64 = 10.0;

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// `default_dir()`: `%LOCALAPPDATA%` (or home) `/Mentis/outbox`.
pub fn default_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Mentis").join("outbox")
}

/// `_slug(name)`: runs of anything but `[A-Za-z0-9_.-]` become `_`, then `._` stripped.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    let mut run = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
            out.push(c);
            run = false;
        } else if !run {
            out.push('_');
            run = true;
        }
    }
    let t = out.trim_matches(|c| c == '.' || c == '_');
    if t.is_empty() {
        "session".into()
    } else {
        t.to_owned()
    }
}

pub fn participant_dir(participant: &str, directory: Option<&Path>) -> PathBuf {
    directory
        .map_or_else(default_dir, Path::to_path_buf)
        .join(slug(participant))
}

/// One kept, unanswered write.
#[derive(Clone, Debug)]
pub struct Entry {
    pub key: String,
    pub op: V,
    pub args: V,
    line: V,
}

/// `Outbox(participant, directory, execution)`.
pub struct FileBox {
    pub execution: String,
    directory: PathBuf,
    path: PathBuf,
    lock_path: PathBuf,
    live: Option<File>,
}

impl FileBox {
    pub fn new(participant: &str, directory: Option<&Path>, execution: Option<&str>) -> FileBox {
        let directory = participant_dir(participant, directory);
        let execution =
            execution.map_or_else(|| format!("unbound-{}", crate::uuid4()), str::to_owned);
        let path = directory.join(format!("{}.jsonl", slug(&execution)));
        let lock_path = PathBuf::from(format!("{}.lock", path.display()));
        FileBox {
            execution,
            directory,
            path,
            lock_path,
            live: None,
        }
    }

    pub fn bound(&self) -> bool {
        !self.execution.starts_with("unbound-")
    }

    /// `hold()`: take `<execution>.live` for this process's life. False if another holds it.
    pub fn hold(&mut self) -> bool {
        if self.live.is_some() {
            return true;
        }
        let _ = fs::create_dir_all(&self.directory);
        let live = self
            .directory
            .join(format!("{}.live", slug(&self.execution)));
        let Ok(fh) = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&live)
        else {
            return false;
        };
        if fh.try_lock().is_err() {
            return false;
        }
        self.live = Some(fh);
        true
    }

    /// `release()`: let the lock go, and remove the file as `_unlock` does.
    pub fn release(&mut self) {
        if let Some(fh) = self.live.take() {
            let _ = fh.unlock();
            drop(fh);
            let _ = fs::remove_file(
                self.directory
                    .join(format!("{}.live", slug(&self.execution))),
            );
        }
    }

    fn locked<T>(&self, then: impl FnOnce() -> T) -> Option<T> {
        let _ = fs::create_dir_all(&self.directory);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&self.lock_path)
            {
                Ok(_) => break,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = fs::metadata(&self.lock_path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|m| m.elapsed().ok())
                        .is_some_and(|age| age.as_secs_f64() > LOCK_STALE_S);
                    if stale {
                        let _ = fs::remove_file(&self.lock_path);
                        continue;
                    }
                    if Instant::now() > deadline {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => return None,
            }
        }
        let got = then();
        let _ = fs::remove_file(&self.lock_path);
        Some(got)
    }

    fn lines(&self) -> Vec<V> {
        let Ok(text) = fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        text.lines()
            .filter_map(pyjson::loads)
            .filter(|v| v.is_dict() && v.get("key").is_some_and(V::truthy))
            .collect()
    }

    fn append(&self, entry: &V) {
        let line = format!("{}\n", pyjson::dumps_unicode(entry));
        self.locked(|| {
            if let Ok(mut fh) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
            {
                let _ = fh.write_all(line.as_bytes());
                let _ = fh.sync_all();
            }
        });
    }

    pub fn put(&self, op: &V, args: &V) -> String {
        let key = args.get("op_key").and_then(V::as_text).unwrap_or_default();
        self.append(&V::Dict(vec![
            (u("t"), pyjson::s("put")),
            (u("key"), pyjson::s(&key)),
            (u("op"), op.clone()),
            (u("args"), args.clone()),
            (u("at"), V::Float(now())),
        ]));
        key
    }

    pub fn ack(&self, key: &str) {
        self.append(&V::Dict(vec![
            (u("t"), pyjson::s("ack")),
            (u("key"), pyjson::s(key)),
            (u("at"), V::Float(now())),
        ]));
        self.compact_if_large();
    }

    fn pending_of(lines: &[V]) -> Vec<V> {
        let mut puts: Vec<(String, V)> = Vec::new();
        let mut acked: Vec<String> = Vec::new();
        for line in lines {
            let key = line.get("key").map(pyjson::py_str).unwrap_or_default();
            match line.get("t").and_then(V::as_text).as_deref() {
                Some("put") if !puts.iter().any(|(k, _)| *k == key) => {
                    puts.push((key, line.clone()))
                }
                Some("ack") => acked.push(key),
                _ => {}
            }
        }
        puts.into_iter()
            .filter(|(k, _)| !acked.contains(k))
            .map(|(_, l)| l)
            .collect()
    }

    /// `pending()`: every put without an ack, oldest first, younger than `MAX_AGE_S`.
    pub fn pending(&self) -> Vec<Entry> {
        let t = now();
        Self::pending_of(&self.lines())
            .into_iter()
            .filter(|p| {
                let at = match p.get("at") {
                    Some(V::Float(f)) => *f,
                    Some(V::Int(d)) => d.parse().unwrap_or(t),
                    _ => t,
                };
                t - at <= MAX_AGE_S
            })
            .map(|line| Entry {
                key: line.get("key").map(pyjson::py_str).unwrap_or_default(),
                op: line.get("op").cloned().unwrap_or(V::Null),
                args: line.get("args").cloned().unwrap_or(V::Dict(Vec::new())),
                line,
            })
            .collect()
    }

    fn compact_if_large(&self) {
        self.locked(|| {
            let lines = self.lines();
            let pending = Self::pending_of(&lines);
            if !pending.is_empty() && lines.len() < COMPACT_AT {
                return;
            }
            let tmp = PathBuf::from(format!("{}.tmp", self.path.display()));
            let body: String = pending
                .iter()
                .map(|p| format!("{}\n", pyjson::dumps_unicode(p)))
                .collect();
            if fs::write(&tmp, body).is_ok()
                && fs::rename(&tmp, &self.path).is_ok()
                && pending.is_empty()
            {
                let _ = fs::remove_file(&self.path);
            }
        });
    }
}

impl Entry {
    pub fn line(&self) -> &V {
        &self.line
    }
}

fn u(t: &str) -> Vec<u16> {
    t.encode_utf16().collect()
}

fn executions(participant: &str, directory: Option<&Path>) -> Vec<String> {
    let Ok(read) = fs::read_dir(participant_dir(participant, directory)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|n| n.strip_suffix(".jsonl").map(str::to_owned))
        .collect();
    names.sort();
    names
}

/// `orphans(participant, directory, mine)`: gone sessions' boxes with pending writes, held.
pub fn orphans(participant: &str, directory: Option<&Path>, mine: Option<&str>) -> Vec<FileBox> {
    let mut out = Vec::new();
    for execution in executions(participant, directory) {
        if Some(execution.as_str()) == mine {
            continue;
        }
        let mut b = FileBox::new(participant, directory, Some(&execution));
        if b.pending().is_empty() || !b.hold() {
            continue;
        }
        out.push(b);
    }
    out
}

/// `pending_all(participant, directory)`: whether any session of this participant kept a write.
pub fn pending_all(participant: &str, directory: Option<&Path>) -> bool {
    executions(participant, directory).iter().any(|e| {
        !FileBox::new(participant, directory, Some(e))
            .pending()
            .is_empty()
    })
}
