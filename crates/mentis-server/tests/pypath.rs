//! `mentis_server::pypath` against Python: `ntpath` by vectors taken from Python 3.12 on Windows
//! (`support/ntpath_vectors.json`: path, `isabs`, `normpath`), which is what a Windows server
//! answers; and both flavours against the oracle's own `posixpath` and `ntpath`, where one is
//! named.

use std::io::Write;
use std::process::{Command, Stdio};

use mentis_server::pypath;
use serde_json::Value;

const VECTORS: &str = include_str!("support/ntpath_vectors.json");

#[test]
fn ntpath_answers_as_python_on_windows_does() {
    let vectors: Vec<(String, bool, String)> = serde_json::from_str(VECTORS).unwrap();
    assert!(vectors.len() > 50);
    for (path, isabs, normpath) in vectors {
        assert_eq!(pypath::nt_isabs(&path), isabs, "isabs({path:?})");
        assert_eq!(pypath::nt_normpath(&path), normpath, "normpath({path:?})");
    }
}

#[test]
fn both_flavours_answer_as_the_oracle_s_modules_do() {
    let Some(exe) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        return;
    };
    let mut paths: Vec<String> = serde_json::from_str::<Vec<(String, bool, String)>>(VECTORS)
        .unwrap()
        .into_iter()
        .map(|v| v.0)
        .collect();
    // And every short path over a small alphabet: separators, dots, a drive colon, a name.
    let alphabet = ["/", "\\", ".", "..", "a", "C:", "b c", ""];
    for a in alphabet {
        for b in alphabet {
            for c in alphabet {
                for d in alphabet {
                    paths.push(format!("{a}{b}{c}{d}"));
                    paths.push(format!("{a}/{b}\\{c}/{d}"));
                }
            }
        }
    }
    let script = "import json, sys, ntpath, posixpath\n\
        paths = json.loads(sys.stdin.buffer.read().decode('utf-8'))\n\
        sys.stdout.write(json.dumps([[posixpath.isabs(p), posixpath.normpath(p), \
        ntpath.isabs(p), ntpath.normpath(p)] for p in paths]))\n";
    let mut child = Command::new(exe)
        .arg("-c")
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let body = serde_json::to_vec(&paths).unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&body));
    let done = child.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    let said: Vec<Value> = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(said.len(), paths.len());
    for (path, python) in paths.iter().zip(&said) {
        assert_eq!(python[0], pypath::posix_isabs(path), "posix isabs({path:?})");
        assert_eq!(python[1], pypath::posix_normpath(path), "posix normpath({path:?})");
        assert_eq!(python[2], pypath::nt_isabs(path), "nt isabs({path:?})");
        assert_eq!(python[3], pypath::nt_normpath(path), "nt normpath({path:?})");
    }
    println!("{} paths, both flavours equal to the oracle", paths.len());
}
