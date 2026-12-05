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

/// A declared directory for work that may run on another node (probe defect B3c): a
/// POSIX-absolute path stays POSIX on a Windows server; anything else is the server's.
#[test]
fn a_declared_posix_directory_stays_posix_on_a_windows_server() {
    for (path, nt, posix) in [
        ("/home/dev/mentis-node-test/workspace/probe-e", "/home/dev/mentis-node-test/workspace/probe-e", "/home/dev/mentis-node-test/workspace/probe-e"),
        ("/home/dev//a/./b/../c/", "/home/dev/a/c", "/home/dev/a/c"),
        ("/", "/", "/"),
        ("/..", "/", "/"),
        // Windows-shaped: the server's own rules, as before.
        ("C:/Work/Mentis\\..\\MARS\\.", "C:\\Work\\MARS", "C:/Work/Mentis\\..\\MARS\\."),
        ("//host/share/x/../y", "\\\\host\\share\\y", "//host/share/y"),
        ("/rooted\\..\\x", "\\x", "/rooted\\..\\x"),
        ("\\rooted\\a", "\\rooted\\a", "\\rooted\\a"),
    ] {
        assert_eq!(pypath::declared_normpath_on(true, path), nt, "nt {path:?}");
        assert_eq!(pypath::declared_normpath_on(false, path), posix, "posix {path:?}");
    }
}

/// [`pypath::declared_normpath_on`] against Python's `posting.declared_normpath` with each
/// flavour, over the same paths the flavours themselves are held to.
#[test]
fn declared_directories_are_normalised_as_python_s_post_normalises_them() {
    let Some(exe) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        return;
    };
    let mut paths: Vec<String> = serde_json::from_str::<Vec<(String, bool, String)>>(VECTORS)
        .unwrap()
        .into_iter()
        .map(|v| v.0)
        .collect();
    let alphabet = ["/", "\\", ".", "..", "a", "C:", ""];
    for a in alphabet {
        for b in alphabet {
            for c in alphabet {
                paths.push(format!("{a}{b}{c}"));
                paths.push(format!("{a}/{b}\\{c}"));
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let script = "import json, sys, ntpath, posixpath\n\
        from mentis.conversation.posting import declared_normpath\n\
        paths = json.loads(sys.stdin.buffer.read().decode('utf-8'))\n\
        sys.stdout.write(json.dumps([[declared_normpath(p, ntpath), \
        declared_normpath(p, posixpath), ntpath.normpath(p)] for p in paths]))\n";
    let mut child = Command::new(exe)
        .current_dir(&root)
        .env("PYTHONPATH", &root)
        .env("PYTHONDONTWRITEBYTECODE", "1")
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
    assert!(done.status.success(), "Python: {}", String::from_utf8_lossy(&done.stderr));
    let said: Vec<Value> = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(said.len(), paths.len());
    for (path, python) in paths.iter().zip(&said) {
        // Where this Python's own `ntpath.normpath` differs from the 3.12 module `nt_normpath`
        // follows (Windows Python's C `_path_normpath`, e.g. `C:./`), that is
        // `both_flavours_answer_as_the_oracle_s_modules_do`'s question, not the declared rule's.
        if python[2] == pypath::nt_normpath(path) {
            assert_eq!(python[0], pypath::declared_normpath_on(true, path), "nt {path:?}");
        }
        assert_eq!(python[1], pypath::declared_normpath_on(false, path), "posix {path:?}");
    }
}
