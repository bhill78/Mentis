//! The log of an installed Windows service. Task Scheduler keeps nothing a task writes, so what
//! the server says on stdout and stderr, and the launcher's start-up notes, are piped to a process
//! that keeps them in `<data>/logs`: beside neither the binaries nor inside the Brain. Linux keeps
//! the same words in the journal of its systemd unit.
//!
//! **The log is kept by a process of its own** ([`Keeper`], `mentis keep-log`), not by the
//! launcher: Task Scheduler's End takes the launcher alone, and a server left running must go on
//! having somewhere to write (a print to a pipe nobody reads fails in the writer). That process
//! ends when the last writer of its pipe does; it watches nothing and starts nothing.
//!
//! **Bounded:** at most [`FILES`] files of at most [`MOST_BYTES`] each. The oldest goes when a
//! start begins a new file, and when a write would pass the bound. Nothing rotates on its own:
//! there is no timer and no service for it.
//!
//! **No secrets.** What this start knows to be one (the boot secret, a node's token, secret-named
//! variables of the server's environment) and what a line itself shows to be one (the owner's setup
//! code, a bearer token, a node join code) is written as [`HIDDEN`].

use std::fs::{self, File, OpenOptions};
use std::io::{self, PipeWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The log directory, in the installation's data directory.
pub const DIRECTORY: &str = "logs";
/// The file being written. Earlier ones are `service.1.log` (the newest) and on.
pub const NAME: &str = "service.log";
/// The most one file holds.
pub const MOST_BYTES: u64 = 4 * 1024 * 1024;
/// The most files kept, the one being written among them.
pub const FILES: usize = 5;
/// The `mentis` command that is the log's own process: `mentis keep-log <directory>`.
pub const KEEP_COMMAND: &str = "keep-log";
/// How that process is handed the values it must never write: its environment alone, one a line.
pub const KEEP_OUT_ENV: &str = "MENTIS_LOG_KEEP_OUT";
/// A longer line is written in pieces: nothing a process says is held without limit.
const LONGEST_LINE: usize = 64 * 1024;
/// What stands where a secret was.
pub const HIDDEN: &str = "[redacted]";
/// What a secret follows in a line that shows one.
const SHOWN_BEFORE_A_SECRET: [&str; 3] = ["setup?code=", "Bearer ", "mnp1."];
/// A variable named with one of these holds a secret.
const SECRET_NAMES: [&str; 6] = [
    "SECRET",
    "TOKEN",
    "PASSWORD",
    "PASSPHRASE",
    "API_KEY",
    "APIKEY",
];
/// A shorter value is a setting (a count, a flag), and replacing it would blank ordinary words.
const SHORTEST_SECRET: usize = 8;

/// One bounded log, written by one process.
pub struct Log {
    directory: PathBuf,
    most: u64,
    files: usize,
    file: Option<File>,
    held: u64,
    secrets: Vec<Vec<u8>>,
}

impl Log {
    /// Begin a start's file in `directory`: what was written before moves to `service.1.log`.
    pub fn start(directory: PathBuf) -> io::Result<Self> {
        Self::bounded(directory, MOST_BYTES, FILES)
    }

    /// [`Log::start`] with its bounds named: `files` files of `most` bytes, at least one of each.
    pub fn bounded(directory: PathBuf, most: u64, files: usize) -> io::Result<Self> {
        fs::create_dir_all(&directory)?;
        let mut log = Self {
            directory,
            most: most.max(1),
            files: files.max(1),
            file: None,
            held: 0,
            secrets: Vec::new(),
        };
        if fs::metadata(log.path(0)).is_ok_and(|held| held.len() > 0) {
            log.shift();
        }
        log.file = Some(log.fresh()?);
        Ok(log)
    }

    /// The file `back` starts or fillings ago; 0 is the one being written.
    pub fn path(&self, back: usize) -> PathBuf {
        if back == 0 {
            self.directory.join(NAME)
        } else {
            let (stem, extension) = NAME.split_once('.').expect("the name has an extension");
            self.directory.join(format!("{stem}.{back}.{extension}"))
        }
    }

    /// Never write `secret`.
    pub fn keep_out(&mut self, secret: &str) {
        if secret.len() >= SHORTEST_SECRET {
            self.secrets.push(secret.as_bytes().to_vec());
            // The longest first, so a secret that contains another is taken whole.
            self.secrets
                .sort_by_key(|held| std::cmp::Reverse(held.len()));
        }
    }

    /// The launcher's own words.
    pub fn say(&mut self, words: &str) {
        for line in words.lines() {
            self.line(format!("mentis: {line}").as_bytes());
        }
    }

    /// One line, with when it was written. A log that cannot be written loses the line and nothing
    /// else: what is logged never stops what logs it.
    pub fn line(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let mut written = format!("{} ", utc(SystemTime::now())).into_bytes();
        written.extend(self.without_secrets(line));
        let most = usize::try_from(self.most).unwrap_or(usize::MAX);
        written.truncate(most - 1);
        written.push(b'\n');
        let length = written.len() as u64;
        if self.held > 0 && self.held + length > self.most {
            self.file = None;
            self.shift();
            self.file = self.fresh().ok();
        }
        if let Some(file) = &mut self.file
            && file.write_all(&written).is_ok()
        {
            self.held += length;
        }
    }

    /// Move each file one back, dropping the oldest.
    fn shift(&self) {
        let _ = fs::remove_file(self.path(self.files - 1));
        for back in (0..self.files - 1).rev() {
            let _ = fs::rename(self.path(back), self.path(back + 1));
        }
    }

    /// An empty file to write. Where something holds the last one so it could not move, it is
    /// emptied: the bound holds before the words do.
    fn fresh(&mut self) -> io::Result<File> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(self.path(0))?;
        self.held = 0;
        Ok(file)
    }

    fn without_secrets(&self, line: &[u8]) -> Vec<u8> {
        let mut line = line.to_vec();
        for secret in &self.secrets {
            let mut from = 0;
            while let Some(at) = find(&line[from..], secret) {
                let at = from + at;
                line.splice(at..at + secret.len(), HIDDEN.bytes());
                from = at + HIDDEN.len();
            }
        }
        for marker in SHOWN_BEFORE_A_SECRET {
            let mut from = 0;
            while let Some(at) = find(&line[from..], marker.as_bytes()) {
                let start = from + at + marker.len();
                let length = line[start..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric() || b"-_.~+/=".contains(b))
                    .count();
                // Shorter than any secret is a word of a sentence ("a Bearer token").
                if length >= SHORTEST_SECRET {
                    line.splice(start..start + length, HIDDEN.bytes());
                }
                from = start;
            }
        }
        line
    }
}

fn find(within: &[u8], sought: &[u8]) -> Option<usize> {
    within.windows(sought.len()).position(|held| held == sought)
}

/// The values of the variables named as secrets. A name ending `_FILE`, `_DIR` or `_PATH` says
/// where one is, not what it is.
pub fn secret_values(variables: impl IntoIterator<Item = (String, String)>) -> Vec<String> {
    variables
        .into_iter()
        .filter(|(name, value)| {
            let name = name.to_ascii_uppercase();
            value.len() >= SHORTEST_SECRET
                && SECRET_NAMES.iter().any(|word| name.contains(word))
                && !["_FILE", "_DIR", "_PATH"]
                    .iter()
                    .any(|end| name.ends_with(end))
        })
        .map(|(_, value)| value)
        .collect()
}

/// Every byte of `from` to `console` as it comes, and to the log by whole lines, until `from`
/// ends. With no log, the console has it all the same: `from` is always read.
pub fn copy(mut from: impl Read, mut console: impl Write, mut log: Option<&mut Log>) {
    let mut held = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = match from.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if let Some(log) = &mut log {
            held.extend_from_slice(&chunk[..read]);
            while let Some(end) = held.iter().position(|b| *b == b'\n') {
                log.line(&held[..=end]);
                held.drain(..=end);
            }
            while held.len() > LONGEST_LINE {
                // Cut between words where there are any, so a secret is not split in two.
                let end = held[..LONGEST_LINE]
                    .iter()
                    .rposition(u8::is_ascii_whitespace)
                    .map_or(LONGEST_LINE, |at| at + 1);
                log.line(&held[..end]);
                held.drain(..end);
            }
        }
        // After the log: a console that will not take words must not keep them from it.
        let _ = console.write_all(&chunk[..read]);
        let _ = console.flush();
    }
    if let Some(log) = log
        && !held.is_empty()
    {
        log.line(&held);
    }
}

/// What the log's own process does: begin this start's file in `directory` and keep there all
/// that comes on `from`, passing it to `console`, until the last writer ends. `secrets` are the
/// values [`KEEP_OUT_ENV`] carried, one a line.
pub fn keep(directory: &Path, secrets: &str, from: impl Read, mut console: impl Write) {
    let mut log = match Log::start(directory.to_owned()) {
        Ok(log) => Some(log),
        Err(error) => {
            let _ = writeln!(
                console,
                "mentis: cannot keep a log in {} ({error}): this start has none",
                directory.display()
            );
            None
        }
    };
    if let Some(log) = &mut log {
        for secret in secrets.lines() {
            log.keep_out(secret);
        }
    }
    copy(from, console, log.as_mut());
}

/// The log's own process as the launcher holds it: the process, and the pipe into it.
pub struct Keeper {
    process: Child,
    pipe: PipeWriter,
}

impl Keeper {
    /// Start `program` (the `mentis` application) keeping the log in `directory`.
    pub fn start(program: &Path, directory: &Path, secrets: &[String]) -> io::Result<Self> {
        // Made before the pipe's writer is anyone else's to inherit, so the pipe can end.
        let (from, pipe) = io::pipe()?;
        let mut command = Command::new(program);
        command
            .arg(KEEP_COMMAND)
            .arg(directory)
            .env(KEEP_OUT_ENV, secrets.join("\n"))
            .stdin(from);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            // Ctrl+C in a console ends the server in its own time; its last words need a reader.
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            command.creation_flags(CREATE_NEW_PROCESS_GROUP);
        }
        Ok(Self {
            process: command.spawn()?,
            pipe,
        })
    }

    /// The launcher's own words.
    pub fn say(&mut self, words: &str) {
        for line in words.lines() {
            // One write a line, so another writer's line cannot come between.
            let _ = self.pipe.write_all(format!("mentis: {line}\n").as_bytes());
        }
    }

    /// A stdout and a stderr that write to the log.
    pub fn output(&self) -> io::Result<(Stdio, Stdio)> {
        Ok((self.pipe.try_clone()?.into(), self.pipe.try_clone()?.into()))
    }

    /// Let go of the pipe and wait for what was still to be written, no longer than `most`: a
    /// process left behind may hold the pipe open, and that must not leave the keeper running
    /// once the installation has stopped.
    pub fn finish(self, most: Duration) {
        let Self { mut process, pipe } = self;
        drop(pipe);
        let until = Instant::now() + most;
        while matches!(process.try_wait(), Ok(None)) {
            if Instant::now() >= until {
                let _ = process.kill();
                let _ = process.wait();
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Where the log of an installation with its data at `data` is.
pub fn directory(data: &Path) -> PathBuf {
    data.join(DIRECTORY)
}

/// `at` in UTC, to the second: `2026-12-01T15:04:05Z`.
fn utc(at: SystemTime) -> String {
    let seconds = at
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let (days, rest) = ((seconds / 86_400) as i64, seconds % 86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_written_in_utc() {
        assert_eq!(utc(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        // 2024-02-29T23:59:59Z, a leap day's last second.
        assert_eq!(
            utc(UNIX_EPOCH + Duration::from_secs(1_709_251_199)),
            "2024-02-29T23:59:59Z"
        );
    }
}
