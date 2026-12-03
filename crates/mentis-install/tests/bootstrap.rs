//! `mentis brain bootstrap` against `python -m mentis.bootstrap` on two copies of one new Brain:
//! the same rows, held files and answer, but for ids and times. The native command runs with an
//! empty environment.

use mentis_install::initialize_new_brain;
use mentis_record::{Brain, brain_verify};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn scratch(name: &str) -> PathBuf {
    let top = std::env::temp_dir().join(format!("mentis-npcli-boot-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&top);
    fs::create_dir_all(&top).unwrap();
    if cfg!(windows) {
        top
    } else {
        fs::canonicalize(&top).unwrap()
    }
}

fn born(root: &Path) {
    Brain::create(root).unwrap();
    initialize_new_brain(root).unwrap();
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to.join(entry.file_name()));
        } else {
            fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }
}

fn native(root: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mentis"));
    command
        .env_clear()
        .args(["brain", "bootstrap", "--brain"])
        .arg(root)
        .args(args);
    // Windows will not start a process without its system root.
    if let Some(system) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", system);
    }
    command.output().unwrap()
}

fn side(interpreter: &OsStr, what: &str, root: &Path, args: &[&OsStr]) -> Output {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    Command::new(interpreter)
        .current_dir(repo)
        .env("PYTHONPATH", repo)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(repo.join("crates/mentis-install/tests/bootstrap_side.py"))
        .arg(what)
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn dump(interpreter: &OsStr, root: &Path, answer: &[u8]) -> String {
    let file = root.with_extension("answer");
    fs::write(&file, answer).unwrap();
    let output = side(interpreter, "dump", root, &[file.as_os_str()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .replace("\r\n", "\n")
}

fn first_difference(ours: &str, theirs: &str) -> String {
    let (ours, theirs): (Vec<&str>, Vec<&str>) = (ours.lines().collect(), theirs.lines().collect());
    let at = (0..ours.len().max(theirs.len()))
        .find(|&at| ours.get(at) != theirs.get(at))
        .unwrap_or(0);
    format!(
        "line {at} of {} / {}:\nrust   {:?}\npython {:?}",
        ours.len(),
        theirs.len(),
        ours.get(at),
        theirs.get(at)
    )
}

#[test]
fn every_setup_writes_what_python_writes() {
    let Some(interpreter) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        eprintln!("skipped: MENTIS_PARITY_PYTHON is not set");
        return;
    };
    let top = scratch("parity");
    // Each case: the runs made one after another on the same pair of Brains.
    let cases: [(&str, &[&[&str]]); 5] = [
        ("whole", &[&["--owner", "@owner"]]),
        ("runtime", &[&["--owner", "@owner", "--runtime", " codex "]]),
        ("checked", &[&["--owner", "@someone", "--check"]]),
        (
            "baseline-then-tour",
            &[&["--owner", "@owner", "--no-tour"], &["--owner", "@owner"]],
        ),
        ("refused", &[&["--owner", "@owner", "--update-tour"]]),
    ];
    for (name, runs) in cases {
        let theirs = top.join(name).join("python");
        born(&theirs);
        let ours = top.join(name).join("rust");
        copy(&theirs, &ours);
        for args in runs {
            let extra: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
            let python = side(&interpreter, "setup", &theirs, &extra);
            let rust = native(&ours, args);
            assert_eq!(
                rust.status.code(),
                python.status.code(),
                "{name} {args:?}: {} / {}",
                String::from_utf8_lossy(&rust.stderr),
                String::from_utf8_lossy(&python.stderr)
            );
            if !python.status.success() {
                assert_eq!(
                    String::from_utf8_lossy(&rust.stderr)
                        .lines()
                        // The writer's own line on closing, as every native writing command says it.
                        .filter(|line| !line.starts_with("mentis-writer:"))
                        .collect::<Vec<_>>()
                        .join(
                            "
"
                        ),
                    String::from_utf8_lossy(&python.stderr).trim_end(),
                    "{name} {args:?}"
                );
                continue;
            }
            // The one thing this core says of an applied baseline that Python does not.
            let answer = |output: &Output| {
                let mut said: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                if said["baseline"]["action"] == "unchanged" {
                    said["baseline"]["notes"] = serde_json::Value::Null;
                }
                serde_json::to_vec(&said).unwrap()
            };
            let rust_dump = dump(&interpreter, &ours, &answer(&rust));
            let python_dump = dump(&interpreter, &theirs, &answer(&python));
            assert!(
                rust_dump == python_dump,
                "{name} {args:?}: {}",
                first_difference(&rust_dump, &python_dump)
            );
        }
        let rust_dump = dump(&interpreter, &ours, b"{}");
        let python_dump = dump(&interpreter, &theirs, b"{}");
        assert!(
            rust_dump == python_dump,
            "{name}: {}",
            first_difference(&rust_dump, &python_dump)
        );
    }
    fs::remove_dir_all(top).unwrap();
}

#[test]
fn a_new_brain_is_set_up_without_python_once() {
    let top = scratch("flow");
    let root = top.join("brain");
    born(&root);
    let first = native(&root, &["--owner", "@owner"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let said: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(said["baseline"]["action"], "install");
    assert_eq!(said["tour"]["turns"], 36);
    let (_, sound) = brain_verify(&root).unwrap();
    assert!(sound, "the seeded Brain does not verify");
    let again = native(&root, &["--owner", "@owner"]);
    assert!(again.status.success());
    let again: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(again["baseline"]["action"], "unchanged");
    assert_eq!(again["tour"], serde_json::Value::Null);
    let missing = native(&top.join("nowhere"), &["--owner", "@owner"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(!top.join("nowhere").exists());
    fs::remove_dir_all(top).unwrap();
}
