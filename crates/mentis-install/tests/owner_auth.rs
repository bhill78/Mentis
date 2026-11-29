use mentis_install::owner_auth::{Credential, credential_path};
use serde_json::Value;
use std::fs;
use std::process::Command;

fn path(name: &str) -> std::path::PathBuf {
    let top = std::env::temp_dir().join(format!("mentis-m7-auth-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&top);
    fs::create_dir_all(&top).unwrap();
    top.join("brain.owner-auth.json")
}

#[test]
fn rust_passphrases_and_sessions_are_the_existing_file_contract() {
    let file = path("roundtrip");
    let credential = Credential::new(file.clone());
    credential
        .set_passphrase("a sufficiently long owner passphrase")
        .unwrap();
    assert!(
        credential
            .verify_passphrase("a sufficiently long owner passphrase")
            .unwrap()
    );
    assert!(
        !credential
            .verify_passphrase("the wrong passphrase")
            .unwrap()
    );
    let token = credential
        .login("a sufficiently long owner passphrase", "bearer", "test")
        .unwrap();
    assert!(credential.admits(&token).unwrap());
    let document: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(document["format"], 1);
    assert_eq!(document["passphrase"]["scheme"], "scrypt");
    assert_eq!(document["passphrase"]["n"], 32768);
    assert_ne!(document["sessions"][0]["sha256"], token);
}

#[test]
fn changing_a_passphrase_ends_devices_but_keeps_nodes_and_owner_policy() {
    let file = path("preserve");
    let credential = Credential::new(file.clone());
    credential
        .set_passphrase("first sufficiently long passphrase")
        .unwrap();
    let old = credential.issue("cookie", "browser").unwrap();
    let mut document: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    document["scheduled"] = serde_json::json!({"allowed": false});
    document["sessions"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "kind": "node", "sha256": "node-digest", "expires": 4102444800.0
        }));
    fs::write(&file, serde_json::to_vec_pretty(&document).unwrap()).unwrap();
    credential
        .set_passphrase("second sufficiently long passphrase")
        .unwrap();
    assert!(!credential.admits(&old).unwrap());
    let changed: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(changed["scheduled"]["allowed"], false);
    assert_eq!(changed["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(changed["sessions"][0]["kind"], "node");
}

#[test]
fn credential_is_beside_not_inside_the_brain() {
    let brain = path("location").parent().unwrap().join("brain");
    assert_eq!(
        credential_path(&brain, None),
        brain.parent().unwrap().join("brain.owner-auth.json")
    );
}

#[test]
fn python_and_rust_owner_credentials_are_interchangeable() {
    let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        eprintln!("skipped: MENTIS_PARITY_PYTHON is not set");
        return;
    };
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let file = path("python-parity");
    let credential = Credential::new(file.clone());
    credential
        .set_passphrase("the Rust-created owner passphrase")
        .unwrap();
    let token = credential.issue("bearer", "Rust").unwrap();
    let check = Command::new(&python)
        .current_dir(repo)
        .args([
            "-c",
            "import pathlib,sys; from mentis.owner_auth import Credential; c=Credential(pathlib.Path(sys.argv[1])); raise SystemExit(0 if c._verify(sys.argv[2]) and c.check(sys.argv[3]) else 1)",
        ])
        .arg(&file)
        .args(["the Rust-created owner passphrase", &token])
        .status()
        .unwrap();
    assert!(check.success(), "Python refused Rust's credential contract");

    let make = Command::new(python)
        .current_dir(repo)
        .args([
            "-c",
            "import pathlib,sys; from mentis.owner_auth import Credential; c=Credential(pathlib.Path(sys.argv[1])); c.set_passphrase(sys.argv[2]); print(c.issue(kind='bearer')[0])",
        ])
        .arg(&file)
        .arg("the Python-created owner passphrase")
        .output()
        .unwrap();
    assert!(
        make.status.success(),
        "{}",
        String::from_utf8_lossy(&make.stderr)
    );
    let python_token = String::from_utf8(make.stdout).unwrap();
    assert!(
        credential
            .verify_passphrase("the Python-created owner passphrase")
            .unwrap()
    );
    assert!(credential.admits(python_token.trim()).unwrap());
}
