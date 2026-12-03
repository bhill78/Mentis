//! `mentis owner ...` against `python -m mentis.owner_auth` on the same credential file: the
//! same answers, exit codes and resulting file. The native command runs with an empty
//! environment, so nothing on PATH can be helping it.

use mentis_install::owner_auth::Credential;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PASSPHRASE: &str = "a sufficiently long console passphrase";
const RECOVERY: &str = "abcd-efgh-jkmn-pqrs";

fn scratch(name: &str) -> PathBuf {
    let top =
        std::env::temp_dir().join(format!("mentis-npcli-owner-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&top);
    fs::create_dir_all(&top).unwrap();
    fs::canonicalize(&top)
        .unwrap()
        .join("brain.owner-auth.json")
}

fn recovery_digest() -> String {
    let mut hash = Sha256::new();
    hash.update(b"mentis-recovery\0abcdefghjkmnpqrs");
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A credential with a device session, an expired one and an execution node; with MFA if asked.
fn fixture(file: &Path, mfa: bool) {
    let credential = Credential::new(file.to_path_buf());
    credential.set_passphrase(PASSPHRASE).unwrap();
    credential.issue("cookie", "browser").unwrap();
    let mut document: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    let rows = document["sessions"].as_array_mut().unwrap();
    rows.push(
        json!({"kind": "node", "sha256": "n".repeat(64), "label": "legion",
                     "node": "node-1", "expires": 4102444800.5_f64}),
    );
    rows.push(json!({"kind": "bearer", "sha256": "e".repeat(64), "expires": 5}));
    document["bindings"] = json!([{"provider": "oidc:corp", "subject": "u", "identity": "owner"}]);
    if mfa {
        document["mfa"] = json!({
            "totp": {"secret": "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", "algorithm": "SHA1",
                     "digits": 6, "period": 30, "enrolled": "2026-11-01T10:00:00+00:00",
                     "last_step": 0},
            "recovery": [recovery_digest(), "f".repeat(64)]
        });
    }
    fs::write(file, serde_json::to_vec_pretty(&document).unwrap()).unwrap();
}

fn native(file: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mentis"));
    command
        .env_clear()
        .env("NPCLI_PASS", PASSPHRASE)
        .env("NPCLI_WRONG", "not the owner's passphrase")
        .env("NPCLI_CODE", RECOVERY)
        .env("NPCLI_BADCODE", "zzzz-zzzz-zzzz-zzzz")
        .env("NPCLI_NOCODE", " ")
        .arg("owner")
        .args(args)
        .arg("--file")
        .arg(file);
    // Windows will not start a process without its system root.
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    command.output().unwrap()
}

fn python(interpreter: &std::ffi::OsStr, file: &Path, args: &[&str]) -> Output {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    Command::new(interpreter)
        .current_dir(repo)
        .env("NPCLI_PASS", PASSPHRASE)
        .env("NPCLI_WRONG", "not the owner's passphrase")
        .env("NPCLI_CODE", RECOVERY)
        .env("NPCLI_BADCODE", "zzzz-zzzz-zzzz-zzzz")
        .env("NPCLI_NOCODE", " ")
        .env_remove("MENTIS_OWNER_AUTH_FILE")
        .args(["-m", "mentis.owner_auth"])
        .args(args)
        .arg("--file")
        .arg(file)
        .output()
        .unwrap()
}

/// Times and new random values differ between two runs; everything else may not.
fn settled(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (name, field) in fields.iter_mut() {
                if matches!(name.as_str(), "at" | "set_at") && !field.is_null() {
                    *field = json!("<time>");
                } else if name == "recovery" {
                    *field = json!(field.as_array().map(Vec::len));
                } else {
                    settled(field);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(settled),
        _ => {}
    }
}

fn answer(output: &Output) -> (Option<i32>, Vec<String>, String) {
    let lines = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| match serde_json::from_str::<Value>(line) {
            Ok(mut value) if value.is_object() => {
                settled(&mut value);
                value.to_string()
            }
            // A new recovery code.
            _ if line.starts_with("  ") && line.len() == 21 => "  <code>".into(),
            _ => line.to_owned(),
        })
        .collect();
    (
        output.status.code(),
        lines,
        String::from_utf8_lossy(&output.stderr)
            .replace("\r\n", "\n")
            .trim_end()
            .to_owned(),
    )
}

fn document(file: &Path) -> Option<Value> {
    let mut value: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    settled(&mut value);
    Some(value)
}

#[derive(Clone, Copy)]
enum Start {
    Missing,
    Plain,
    Enrolled,
}

#[test]
fn every_console_answer_matches_python_on_the_same_credential() {
    let Some(interpreter) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        eprintln!("skipped: MENTIS_PARITY_PYTHON is not set");
        return;
    };
    use Start::{Enrolled, Missing, Plain};
    let pass = ["--passphrase-from-env", "NPCLI_PASS"];
    let wrong = ["--passphrase-from-env", "NPCLI_WRONG"];
    let with = |base: &[&'static str], more: &[&'static str]| -> Vec<&'static str> {
        base.iter().chain(more).copied().collect()
    };
    let cases: Vec<(Start, Vec<&str>)> = vec![
        (Missing, vec!["status"]),
        (Plain, vec!["status"]),
        (Enrolled, vec!["status"]),
        (Missing, vec!["scheduled"]),
        (Plain, vec!["scheduled", "status"]),
        (
            Plain,
            vec![
                "scheduled",
                "revoke",
                "--why",
                "going away \u{e9} \u{1f600}",
            ],
        ),
        (Plain, vec!["scheduled", "revoke"]),
        (Plain, vec!["scheduled", "allow", "--why", "back"]),
        (Missing, vec!["revoke"]),
        (Plain, vec!["revoke"]),
        (Missing, vec!["trust-local"]),
        (Plain, vec!["trust-local"]),
        (Enrolled, vec!["trust-local", "--accept", "  I accept it  "]),
        (Missing, vec!["mfa"]),
        (Plain, vec!["mfa", "status"]),
        (Enrolled, vec!["mfa", "status"]),
        (Plain, with(&["mfa", "off"], &pass)),
        (
            Enrolled,
            with(
                &with(&["mfa", "off"], &pass),
                &["--code-from-env", "NPCLI_CODE"],
            ),
        ),
        (
            Enrolled,
            with(
                &with(&["mfa", "off"], &pass),
                &["--code-from-env", "NPCLI_BADCODE"],
            ),
        ),
        (
            Enrolled,
            with(
                &with(&["mfa", "off"], &pass),
                &["--code-from-env", "NPCLI_NOCODE"],
            ),
        ),
        (
            Enrolled,
            with(
                &with(&["mfa", "off"], &wrong),
                &["--code-from-env", "NPCLI_CODE"],
            ),
        ),
        (Plain, with(&["mfa", "recovery"], &pass)),
        (
            Enrolled,
            with(
                &with(&["mfa", "recovery"], &pass),
                &["--code-from-env", "NPCLI_CODE"],
            ),
        ),
        (
            Enrolled,
            with(&["mfa", "off"], &["--passphrase-from-env", "NPCLI_UNSET"]),
        ),
    ];
    for (at, (start, args)) in cases.iter().enumerate() {
        let file = scratch(&format!("case-{at}"));
        match start {
            Missing => {}
            Plain => fixture(&file, false),
            Enrolled => fixture(&file, true),
        }
        let before = fs::read(&file).ok();
        let theirs = python(&interpreter, &file, args);
        let theirs_file = document(&file);
        match &before {
            Some(bytes) => fs::write(&file, bytes).unwrap(),
            None => {
                let _ = fs::remove_file(&file);
            }
        }
        let ours = native(&file, args);
        let (code, lines, error) = answer(&theirs);
        let (our_code, our_lines, our_error) = answer(&ours);
        assert_eq!(our_code, code, "{args:?}: {error} / {our_error}");
        let mut lines = lines;
        let mut our_lines = our_lines;
        // trust-local on no file makes a new install id.
        let mut our_file = document(&file);
        let mut theirs_file = theirs_file;
        if before.is_none() {
            for value in [&mut our_file, &mut theirs_file].into_iter().flatten() {
                value["install"] = json!("<new>");
            }
        }
        lines
            .iter_mut()
            .chain(our_lines.iter_mut())
            .for_each(|line| {
                *line = line.replace(&file.display().to_string(), "<file>");
            });
        assert_eq!(our_lines, lines, "{args:?}");
        // The command a refusal tells the owner to run is the native one here.
        if error.contains("set a passphrase first") {
            assert!(our_error.contains("set a passphrase first (mentis owner set --file"));
        } else {
            assert_eq!(our_error, error, "{args:?}");
        }
        assert_eq!(our_file, theirs_file, "{args:?}");
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }
}

#[test]
fn the_owner_console_needs_no_python() {
    let file = scratch("flow");
    fixture(&file, true);
    let run = |args: &[&str]| {
        let output = native(&file, args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let credential = Credential::new(file.clone());
    assert!(run(&["status"]).contains("\"mode\": \"authenticated\""));
    assert!(run(&["scheduled", "revoke", "--why", "away"]).contains("\"allowed\": false"));
    assert!(run(&["status"]).contains("\"scheduled_activity\": false"));
    run(&[
        "mfa",
        "off",
        "--passphrase-env",
        "NPCLI_PASS",
        "--code-env",
        "NPCLI_CODE",
    ]);
    assert!(run(&["mfa"]).contains("\"enabled\": false"));
    // Both device sessions, the expired one among them; the node is not the owner's login.
    assert_eq!(run(&["revoke"]).trim(), "2 session(s) ended");
    run(&["trust-local"]);
    assert!(credential.trusted_local());
    // A revocation outlives a change of how the owner signs in.
    assert!(run(&["scheduled"]).contains("\"allowed\": false"));
    assert!(run(&["scheduled", "allow"]).contains("\"allowed\": true"));
    // A new passphrase at the console switches back.
    run(&["set", "--passphrase-env", "NPCLI_PASS"]);
    assert!(!credential.trusted_local());
    assert!(run(&["status"]).contains("\"set_at\": \"2"));
    let usage = native(&file, &["mfa", "sideways"]);
    assert_eq!(usage.status.code(), Some(2));
    fs::remove_dir_all(file.parent().unwrap()).unwrap();
}
