//! The installed Windows service's log: its bounds, what it never writes, and how a process's
//! output reaches it. The log itself is the same on every platform.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use mentis_install::logs::{self, FILES, HIDDEN, Keeper, Log, MOST_BYTES};

fn directory(name: &str) -> PathBuf {
    let top = std::env::temp_dir().join(format!("mentis-logs-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&top);
    top.join("data").join("logs")
}

fn names(directory: &PathBuf) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn text(log: &Log, back: usize) -> String {
    String::from_utf8(fs::read(log.path(back)).unwrap()).unwrap()
}

/// What a line holds after its time.
fn said(line: &str) -> &str {
    let (time, words) = line.split_once(' ').unwrap();
    assert_eq!(time.len(), "2026-12-01T15:04:05Z".len(), "{line}");
    assert!(time.ends_with('Z'), "{line}");
    words
}

#[test]
fn each_start_begins_a_file_and_only_so_many_are_kept() {
    let directory = directory("starts");
    for start in 0..FILES + 3 {
        let mut log = Log::start(directory.clone()).unwrap();
        log.say(&format!("start {start}"));
    }
    assert_eq!(
        names(&directory),
        [
            "service.1.log",
            "service.2.log",
            "service.3.log",
            "service.4.log",
            "service.log"
        ]
    );
    let log = Log::start(directory.clone()).unwrap();
    for (back, start) in [(1, FILES + 2), (2, FILES + 1), (4, FILES - 1)] {
        let held = text(&log, back);
        assert_eq!(
            said(held.trim_end()),
            format!("mentis: start {start}"),
            "{back} back"
        );
    }
    // A start that said nothing leaves no empty file in the count.
    drop(log);
    let log = Log::start(directory.clone()).unwrap();
    assert!(text(&log, 1).contains(&format!("start {}", FILES + 2)));
    assert_eq!(text(&log, 0), "");
}

#[test]
fn a_write_past_the_bound_begins_the_next_file() {
    let directory = directory("bound");
    let mut log = Log::bounded(directory.clone(), 200, 3).unwrap();
    for line in 0..100 {
        log.line(format!("line {line:03} {}", "x".repeat(30)).as_bytes());
    }
    assert_eq!(
        names(&directory),
        ["service.1.log", "service.2.log", "service.log"]
    );
    let mut kept = String::new();
    for back in [2, 1, 0] {
        let held = text(&log, back);
        assert!(held.len() <= 200, "{} bytes {back} back", held.len());
        kept.push_str(&held);
    }
    let lines: Vec<&str> = kept.lines().map(said).collect();
    // The newest words, whole and in order.
    for (at, line) in lines.iter().rev().enumerate() {
        assert_eq!(*line, format!("line {:03} {}", 99 - at, "x".repeat(30)));
    }
    assert!(lines.len() >= 3);

    // A line longer than a file is cut to one, never written past the bound.
    log.line(&[b'y'; 5000]);
    assert_eq!(fs::metadata(log.path(0)).unwrap().len(), 200);
    assert!(text(&log, 0).ends_with("y\n"));
}

#[test]
fn the_installed_bounds_are_fixed() {
    assert_eq!((MOST_BYTES, FILES), (4 * 1024 * 1024, 5));
}

#[test]
fn a_secret_is_never_written() {
    let mut log = Log::start(directory("secrets")).unwrap();
    log.keep_out("boot-secret-0123456789");
    log.keep_out("boot-secret-0123456789-and-longer");
    log.keep_out("short");
    log.line(b"the secret boot-secret-0123456789 twice boot-secret-0123456789.");
    log.line(b"longer boot-secret-0123456789-and-longer!");
    log.line(b"owner setup: /owner/setup?code=Zm9vYmFyYmF6cXV4_-12 (once)");
    log.line(b"Authorization: Bearer abcdefgh.ijklmnop-qrstuv\r\n");
    log.line(b"join with mnp1.687474703a2f2f.0011223344556677 now");
    log.line(b"a Bearer token is needed; a short word stays; not UTF-8 \xff");
    let held = fs::read(log.path(0)).unwrap();
    let held = String::from_utf8_lossy(&held);
    let lines: Vec<&str> = held.lines().map(said).collect();
    assert_eq!(
        lines,
        [
            format!("the secret {HIDDEN} twice {HIDDEN}."),
            format!("longer {HIDDEN}!"),
            format!("owner setup: /owner/setup?code={HIDDEN} (once)"),
            format!("Authorization: Bearer {HIDDEN}"),
            format!("join with mnp1.{HIDDEN} now"),
            "a Bearer token is needed; a short word stays; not UTF-8 \u{fffd}".to_owned(),
        ]
    );
}

#[test]
fn secrets_are_known_by_their_names() {
    let held = [
        ("MENTIS_BOOT_SECRET", "boot-value-123"),
        ("ANTHROPIC_API_KEY", "key-value-123"),
        ("github_token", "token-value-123"),
        ("MENTIS_M7_PASSPHRASE", "words of a passphrase"),
        ("DB_PASSWORD", "password-value"),
        ("MENTIS_OWNER_AUTH_FILE", "C:\\config\\owner-auth.json"),
        ("TOKEN_FILE", "C:\\config\\node.json"),
        ("SECRETS_DIR", "C:\\secrets-are-here"),
        ("MAX_TOKENS", "32768"),
        ("PATH", "C:\\Windows\\System32"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()));
    assert_eq!(
        logs::secret_values(held),
        [
            "boot-value-123",
            "key-value-123",
            "token-value-123",
            "words of a passphrase",
            "password-value",
        ]
    );
}

#[test]
fn output_reaches_the_log_by_whole_lines_and_the_console_as_it_came() {
    /// Gives its bytes a few at a time, as a pipe may.
    struct Pieces<'a>(&'a [u8]);
    impl std::io::Read for Pieces<'_> {
        fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
            let take = self.0.len().min(7).min(into.len());
            into[..take].copy_from_slice(&self.0[..take]);
            self.0 = &self.0[take..];
            Ok(take)
        }
    }
    let mut log = Log::start(directory("copy")).unwrap();
    log.keep_out("boot-secret-0123456789");
    // A secret that arrives in pieces, an endless line, and last words with no line end.
    let mut output = b"first boot-secret-0123456789 line\n".to_vec();
    output.extend("word ".repeat(30_000).bytes());
    output.extend(b"\nlast words");
    let mut console = Vec::new();
    logs::copy(Pieces(&output), &mut console, Some(&mut log));
    assert_eq!(console, output);

    let held = text(&log, 0);
    let lines: Vec<&str> = held.lines().map(said).collect();
    assert_eq!(lines[0], format!("first {HIDDEN} line"));
    assert_eq!(*lines.last().unwrap(), "last words");
    let long = &lines[1..lines.len() - 1];
    assert!(long.len() > 1, "{}", long.len());
    assert!(long.iter().all(|line| line.len() <= 64 * 1024));
    assert_eq!(long.concat(), "word ".repeat(30_000));
}

#[test]
fn a_log_that_cannot_be_kept_still_takes_everything() {
    let blocked = directory("blocked");
    fs::create_dir_all(blocked.parent().unwrap()).unwrap();
    // A file where the directory would be.
    fs::write(&blocked, b"in the way").unwrap();
    let mut console = Vec::new();
    logs::keep(&blocked, "", &b"still said\n"[..], &mut console);
    let console = String::from_utf8(console).unwrap();
    assert!(
        console.starts_with("mentis: cannot keep a log in "),
        "{console}"
    );
    assert!(console.ends_with("still said\n"), "{console}");
}

/// A shell that waits `seconds` and then says `words`, writing where `keeper` keeps.
fn says_after(keeper: &Keeper, seconds: u32, words: &str) -> Child {
    let mut command = if cfg!(windows) {
        let mut command = Command::new("cmd.exe");
        let wait = format!("ping -n {} 127.0.0.1 >nul & echo {words}", seconds + 1);
        command.args(["/d", "/c", &wait]);
        command
    } else {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &format!("sleep {seconds}; echo {words} >&2")]);
        command
    };
    let (output, errors) = keeper.output().unwrap();
    command.stdout(output).stderr(errors).spawn().unwrap()
}

fn keeper(directory: &Path, secrets: &[String]) -> Keeper {
    Keeper::start(Path::new(env!("CARGO_BIN_EXE_mentis")), directory, secrets).unwrap()
}

/// The words the log holds, once it holds `words`.
fn wait_for(directory: &Path, words: &str) -> Vec<String> {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let held = fs::read_to_string(directory.join(logs::NAME)).unwrap_or_default();
        if held.contains(words) {
            return held
                .lines()
                .map(|line| said(line).trim().to_owned())
                .collect();
        }
        assert!(Instant::now() < until, "no {words:?} in {held:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_log_s_own_process_keeps_the_launcher_s_words_and_a_process_s() {
    let directory = directory("keeper");
    let mut keeper = keeper(&directory, &["a-secret-of-this-start".to_owned()]);
    keeper.say("a note\nwith a-secret-of-this-start");
    let mut child = says_after(&keeper, 0, "from-the-process");
    assert!(child.wait().unwrap().success());
    keeper.say("the end");
    keeper.finish(Duration::from_secs(30));
    // Ended, so all of it is written.
    assert_eq!(
        wait_for(&directory, "the end"),
        [
            "mentis: a note".to_owned(),
            format!("mentis: with {HIDDEN}"),
            "from-the-process".to_owned(),
            "mentis: the end".to_owned(),
        ]
    );
}

/// Task Scheduler's End takes the launcher alone: the server it leaves must keep a reader.
#[test]
fn a_process_left_by_its_launcher_goes_on_being_logged() {
    let directory = directory("left");
    let keeper = keeper(&directory, &[]);
    let mut left = says_after(&keeper, 2, "after-the-launcher");
    // As a launcher that is gone: its end of the pipe closed, and nothing waited for.
    drop(keeper);
    assert!(left.wait().unwrap().success(), "its words had a reader");
    wait_for(&directory, "after-the-launcher");
}

#[test]
fn what_a_stopped_process_leaves_behind_does_not_hold_the_launcher() {
    let directory = directory("behind");
    let keeper = keeper(&directory, &[]);
    let mut behind = says_after(&keeper, 6, "too-late");
    let began = Instant::now();
    keeper.finish(Duration::from_secs(1));
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    let _ = behind.wait();
}
