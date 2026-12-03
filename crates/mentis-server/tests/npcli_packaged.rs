//! N5 on a packaged installation with nothing on PATH: a package of the built programs and the
//! Python-free route table is installed, its Brain created and set up, the owner's console and the
//! Brain checks run, and the server `mentis start` launches says what it runs. Every command has
//! an empty environment but the passphrase it is handed.
//!
//! It needs the `mentis` program beside `mentis-server`: run it with both packages selected
//! (`-p mentis-install -p mentis-server`).
#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const PASSPHRASE: &str = "a sufficiently long packaged passphrase";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn package(top: &Path, built: &Path) -> PathBuf {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let package = top.join("package");
    let mut files = serde_json::Map::new();
    let mut put = |name: &str, bytes: Vec<u8>, program: bool| {
        let path = package.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &bytes).unwrap();
        if program {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        files.insert(name.to_owned(), json!(digest(&bytes)));
    };
    for program in ["mentis", "mentis-server"] {
        put(
            &format!("bin/{program}"),
            fs::read(built.join(program)).unwrap(),
            true,
        );
    }
    put(
        "share/route-table.json",
        fs::read(repo.join("crates/mentis-server/route-table.no-python.json")).unwrap(),
        false,
    );
    put("share/fluid/index.html", b"<index>".to_vec(), false);
    put(
        "BUILD.json",
        json!({"version": "npcli.1", "commit": COMMIT})
            .to_string()
            .into_bytes(),
        false,
    );
    fs::write(
        package.join("MENTIS-PACKAGE.json"),
        json!({"format": 1, "version": "npcli.1", "files": files}).to_string(),
    )
    .unwrap();
    package
}

/// The installed program, with no PATH and nothing else of this process's environment.
fn mentis(program: &Path, args: &[&str]) -> (i32, String, String) {
    let output = Command::new(program)
        .env_clear()
        .env("NPCLI_PASS", PASSPHRASE)
        .args(args)
        .output()
        .unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn get(port: u16, path: &str, token: &str) -> Option<(u16, String)> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .ok()?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Mentis-Client: 1\r\n\
         Authorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).ok()?;
    let response = String::from_utf8_lossy(&response);
    let (head, body) = response.split_once("\r\n\r\n")?;
    Some((
        head.split_whitespace().nth(1)?.parse().ok()?,
        body.to_owned(),
    ))
}

#[test]
fn a_packaged_installation_does_the_owner_s_work_with_an_empty_path() {
    let built = Path::new(env!("CARGO_BIN_EXE_mentis-server"))
        .parent()
        .unwrap();
    if !built.join("mentis").is_file() {
        eprintln!("skipped: no `mentis` beside mentis-server; select -p mentis-install too");
        return;
    }
    let top = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("npcli-packaged-{}", std::process::id()));
    let _ = fs::remove_dir_all(&top);
    fs::create_dir_all(&top).unwrap();
    let top = fs::canonicalize(top).unwrap();
    let package = package(&top, built);
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let install = top.join("installed");
    let packaged = package.join("bin/mentis");
    let ran = |program: &Path, args: &[&str]| {
        let (code, out, err) = mentis(program, args);
        assert_eq!(code, 0, "{args:?}: {out}{err}");
        out
    };
    ran(
        &packaged,
        &[
            "install",
            "--package",
            package.to_str().unwrap(),
            "--root",
            install.to_str().unwrap(),
            "--mode",
            "standalone",
            "--port",
            &port.to_string(),
        ],
    );
    let program = install.join("app/bin/mentis");
    let config = install.join("config/mentis.json");
    let config = config.to_str().unwrap();
    let run = |args: &[&str]| {
        let mut all = args.to_vec();
        all.extend(["--config", config]);
        ran(&program, &all)
    };
    run(&["brain", "create"]);
    run(&["owner", "set", "--passphrase-env", "NPCLI_PASS"]);
    assert!(run(&["brain", "bootstrap", "--owner", "@owner"]).contains("\"action\": \"install\""));
    assert!(run(&["brain", "verify"]).contains("\"ok\": true"));
    assert!(run(&["brain", "status"]).contains("\"writable\": true"));
    assert!(run(&["brain", "inspect"]).contains("a Mentis Brain this release uses as it is"));
    assert!(run(&["owner", "status"]).contains("\"mode\": \"authenticated\""));
    assert!(run(&["owner", "scheduled", "revoke"]).contains("\"allowed\": false"));
    assert!(run(&["owner", "scheduled", "allow"]).contains("\"allowed\": true"));
    assert!(run(&["owner", "mfa", "status"]).contains("\"enabled\": false"));
    let token = run(&["owner", "token", "--passphrase-env", "NPCLI_PASS"]);
    let token = token.trim();

    let log = fs::File::create(top.join("server.log")).unwrap();
    let server = Server(
        Command::new(&program)
            .env_clear()
            .args(["start", "--config", config])
            .stdout(Stdio::from(log.try_clone().unwrap()))
            .stderr(Stdio::from(log))
            .spawn()
            .unwrap(),
    );
    let started = Instant::now();
    let said = loop {
        if let Some((200, body)) = get(port, "/api/server", token) {
            break body;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the installed server did not answer: {}",
            fs::read_to_string(top.join("server.log")).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    let said: Value = serde_json::from_str(&said).unwrap();
    assert_eq!(said["code"]["commit"], COMMIT, "{said}");
    assert_eq!(said["release"]["version"], "npcli.1", "{said}");
    assert_eq!(said["process"]["python"], Value::Null, "{said}");
    assert_eq!(said["process"]["port"], port, "{said}");

    let (status, body) = get(port, "/api/personas", token).unwrap();
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("Caretaker"), "{body}");
    let (status, body) = get(port, "/api/owner/sessions", token).unwrap();
    assert_eq!(status, 200, "{body}");
    assert!(run(&["owner", "revoke"]).contains("session(s) ended"));
    let (status, body) = get(port, "/api/owner/sessions", token).unwrap();
    assert_eq!(status, 401, "{body}");
    run(&["owner", "trust-local"]);
    let (status, body) = get(port, "/api/owner/session", "none").unwrap();
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("trusted-local"), "{body}");

    drop(server);
    let _ = fs::remove_dir_all(&top);
}
