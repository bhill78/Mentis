//! The unit tests' exchange with the oracle Python (`MENTIS_PARITY_PYTHON`): JSON in on stdin, JSON
//! out on stdout, in UTF-8 on both sides whatever the platform's locale says.
//!
//! On Windows a piped `sys.stdin` is read in the ANSI code page unless something says otherwise,
//! so the oracle read `é` as `Ã©`, and with `surrogateescape` turned the bytes cp1252 lacks into
//! lone surrogates that `serde_json` then refused. Here the script reads its input with
//! `take()`, bytes decoded as UTF-8 with `surrogatepass`, and answers with `give(value)`,
//! `json.dumps` (ASCII, so every character is an escape or itself) written as bytes. A lone
//! surrogate the oracle itself makes therefore arrives as a `\udXXX` escape; `serde_json` can't
//! hold one in a `String`, so `exchange` reads such an answer through `lossless` instead of
//! failing, and a test that compares strings sees exactly which escape Python wrote.

use std::path::Path;
use std::process::{Command, Stdio};

const PRELUDE: &str = "import json, sys\n\
    def take():\n\
    \x20   return json.loads(sys.stdin.buffer.read().decode('utf-8', 'surrogatepass'))\n\
    def give(value):\n\
    \x20   sys.stdout.buffer.write(json.dumps(value, ensure_ascii=True).encode('ascii'))\n\
    \x20   sys.stdout.buffer.flush()\n";

/// Runs `script` (which calls `take()` and `give(..)`) with `input`, from `root` with it
/// importable when given, and answers what it gave.
pub(crate) fn exchange<T: serde::de::DeserializeOwned>(
    exe: &std::ffi::OsStr,
    root: Option<&Path>,
    script: &str,
    input: &impl serde::Serialize,
) -> T {
    let mut command = Command::new(exe);
    command
        .arg("-c")
        .arg(format!("{PRELUDE}{script}"))
        .env("PYTHONIOENCODING", "utf-8:surrogatepass")
        .env("PYTHONUTF8", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(root) = root {
        command.current_dir(root).env("PYTHONPATH", root);
    }
    let mut child = command.spawn().expect("the oracle starts");
    let body = serde_json::to_vec(input).unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || std::io::Write::write_all(&mut stdin, &body));
    let done = child.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    assert!(done.status.success(), "the oracle failed: {}", String::from_utf8_lossy(&done.stderr));
    let text = std::str::from_utf8(&done.stdout).expect("the oracle answers in ASCII");
    match serde_json::from_str(text) {
        Ok(said) => said,
        Err(_) => serde_json::from_str(&lossless(text)).expect("the oracle answers JSON"),
    }
}

/// `text` (JSON, ASCII) with each lone-surrogate escape `\udXXX` spelt as the literal six
/// characters it is, `\\udXXX`, so it reads as a `String` and still says which surrogate it was.
pub(crate) fn lossless(text: &str) -> String {
    let b = text.as_bytes();
    let hex = |i: usize| -> Option<u32> {
        b.get(i..i + 4).and_then(|h| u32::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok())
    };
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && b.get(i + 1) == Some(&b'u') {
            let unit = hex(i + 2);
            let paired = |lead: u32| {
                b.get(i + 6) == Some(&b'\\')
                    && b.get(i + 7) == Some(&b'u')
                    && hex(i + 8).is_some_and(|t| (0xDC00..=0xDFFF).contains(&t))
                    && (0xD800..=0xDBFF).contains(&lead)
            };
            match unit {
                Some(u) if (0xD800..=0xDFFF).contains(&u) && !paired(u) => {
                    out.push_str("\\\\");
                    out.push_str(&text[i + 1..i + 6]);
                    i += 6;
                }
                Some(u) if (0xD800..=0xDBFF).contains(&u) => {
                    out.push_str(&text[i..i + 12]);
                    i += 12;
                }
                _ => {
                    out.push_str(&text[i..i + 2]);
                    i += 2;
                }
            }
        } else if b[i] == b'\\' {
            out.push_str(&text[i..i + 2]);
            i += 2;
        } else {
            let c = text[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::lossless;

    #[test]
    fn a_lone_surrogate_is_kept_as_its_escape() {
        let said: Vec<String> =
            serde_json::from_str(&lossless("[\"a\\ud800b\", \"\\ud83d\\ude00\", \"\\\\ud800\", \"\\udc00\", \"\u{e9}\"]"))
                .unwrap();
        assert_eq!(said, ["a\\ud800b", "\u{1f600}", "\\ud800", "\\udc00", "\u{e9}"]);
    }

    /// Python's side of the exchange, when the oracle is named: what Rust sends arrives whole,
    /// outside ASCII too, and a lone surrogate Python makes comes back as its escape.
    #[test]
    fn the_exchange_is_utf8_both_ways() {
        let Some(exe) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
            return;
        };
        let sent = ["\u{e9}", "\u{ff0f}", "\u{2100}", "\u{1f600}", "a\u{0}b"];
        let said: (Vec<String>, String) = super::exchange(
            &exe,
            None,
            "t = take()\ngive([t, chr(0xd800)])",
            &sent,
        );
        assert_eq!(said.0, sent);
        assert_eq!(said.1, "\\ud800");
    }
}
