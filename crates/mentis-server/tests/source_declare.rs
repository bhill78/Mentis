//! `POST /api/sources/declare` (npsources item 4): on a fresh Brain `mentis brain create` makes,
//! each body the native front answers with no Python behind it is answered with the bytes of
//! `web/sources.py`'s `routes` on a copy of the same Brain, and records the same declaration act.
//! `support/source_declare_side.py` is Python's side. What differs by construction -- a new
//! collection's id, its act's id and the clock -- is named, not compared.
//!
//! A public-web connector's options are its capability host's to check: with none here, its
//! declaration says that the optional capability is unavailable, and records nothing.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TOKEN: &str = "source-declare-owner-token";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn side(args: &[&str]) -> Value {
    let script = repo_root().join("crates/mentis-server/tests/support/source_declare_side.py");
    let done = support::python().arg(script).args(args).output().expect("Python starts");
    assert!(
        done.status.success(),
        "Python failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&done.stdout).expect("Python prints JSON")
}

async fn send(address: std::net::SocketAddr, path: &str, body: &Value) -> (u16, String) {
    send_text(address, path, &body.to_string()).await
}

/// A body sent as written, its keys in that order.
async fn send_text(address: std::net::SocketAddr, path: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "POST {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\n\
                 Authorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let split = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    let status = std::str::from_utf8(&response[..split])
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, String::from_utf8(response[split + 4..].to_vec()).unwrap())
}

/// `text` with what differs by construction named: a collection's and an act's id, and the clock.
fn named(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let hex = |s: &str| s.len() >= 12 && s[..12].bytes().all(|b| b.is_ascii_hexdigit());
        if let Some(after) = rest.strip_prefix("col-").filter(|s| hex(s)) {
            out.push_str("col-ID");
            rest = &after[12..];
        } else if let Some(after) = rest.strip_prefix("opr-").filter(|s| hex(s)) {
            out.push_str("opr-ID");
            rest = &after[12..];
        } else if let Some(after) = rest
            .strip_prefix("\"declared_at\": ")
            .or_else(|| rest.strip_prefix("\"declared_at\":"))
            .or_else(|| rest.strip_prefix("\"at\": "))
            .or_else(|| rest.strip_prefix("\"at\":"))
        {
            out.push_str("\"<clock>\": T");
            let end = after
                .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-')))
                .unwrap_or(after.len());
            rest = &after[end..];
        } else {
            let c = rest.chars().next().unwrap();
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn declare_answers_and_records_as_python_does() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("source-declare-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    mentis_record::Brain::create(&root).unwrap();
    let (owner, _welcome) = mentis_install::initialize_new_brain(&root).unwrap();
    let python_brain = dir.join("python").join("brain");
    copy(&root, &python_brain);
    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let digest: String = Sha256::digest(TOKEN.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({"format": 1, "install": "newbrain", "passphrase": {},
               "sessions": [{"sha256": digest, "expires": 4_000_000_000_u64, "kind": "bearer"}]})
        .to_string(),
    )
    .unwrap();

    let by = |more: Value| {
        let mut body = json!({"by": owner});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        body
    };
    let cases = vec![
        by(json!({"name": "Notes"})),
        by(json!({"name": "  Spaced  ", "include": ["docs\\*", " *.md "], "exclude": ["tmp"]})),
        by(json!({"name": "Plain", "connector": "", "options": {}})),
        by(json!({"name": "Repo", "connector": "git", "options": {"ref": "main"}})),
        by(json!({"name": "Release", "connector": "git",
                  "options": {"ref": " release/1.0 ", "commits": "25"}})),
        by(json!({"name": "Counted", "connector": "git", "options": {"commits": 0, "ref": "v1"}})),
        by(json!({"name": "Unset", "connector": "git", "options": {"ref": null, "commits": 3}})),
        by(json!({"name": "Repo", "connector": "git"})),
        by(json!({"name": "Repo", "connector": "git", "options": {"ref": "a b"}})),
        by(json!({"name": "Repo", "connector": "git", "options": {"ref": "-x"}})),
        by(json!({"name": "Repo", "connector": "git", "options": {"ref": "main", "commits": 1001}})),
        by(json!({"name": "Repo", "connector": "git", "options": {"ref": "main", "commits": "x"}})),
        by(json!({"name": "Repo", "connector": "git", "options": {"depth": 1}})),
        by(json!({"name": "Repo", "connector": "git", "options": {"ref": ["main"]}})),
        // A database's table rules (`relational.checked_options`).
        by(json!({"name": "Ledger", "connector": "sqlite"})),
        by(json!({"name": "People", "connector": "sqlite", "options": {"tables": {
            "people": {"omit": ["b", "a"], "rows": [
                {"column": "age", "op": "after", "value": ["integer", "+07"]},
                {"column": "name", "op": "contains", "value": ["text", "caf\u{e9}"]},
                {"column": "note", "op": "is_empty"},
                {"column": "w", "op": "before", "value": ["real", "1.5"]},
                {"column": "x", "op": "equals", "value": ["real", "0x1.8p1"]},
                {"column": "y", "op": "not_equals", "value": ["real", " 1_0.5e-1 "]},
                {"column": "z", "op": "starts_with", "value": ["text", ""]},
                {"column": "n", "op": "equals", "value": ["integer", "-9223372036854775808"]},
                {"column": "m", "op": "equals", "value": ["real", "-0.0"]},
                {"column": "t", "op": "equals", "value": ["real", "1e-320"]}]},
            "empty": {},
            "kept": {"omit": [], "rows": []}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"sql": "SELECT 1"}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": null}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": []}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": []}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"cols": []}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"omit": "a"}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"omit": null}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"omit": [1]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"omit": ["a\u{0}"]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t\u{0}": {"omit": ["a"]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"omit": ["User_API-Key"]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"omit": ["Passwd2"]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"omit": ["a", "a"]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": {}}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [1]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "equals", "value": ["text", "x"], "and": 1}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "token_id", "op": "equals", "value": ["text", "x"]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "like", "value": ["text", "x"]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "not_empty", "value": null}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "contains", "value": ["integer", "1"]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "equals"}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "equals", "value": ["text", 5]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "equals", "value": ["integer", "9223372036854775808"]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "equals", "value": ["integer", "1.0"]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "equals", "value": ["real", "inf"]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "equals", "value": ["real", "1e400"]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "equals", "value": ["real", "1__0"]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "equals", "value": ["real", "0x1p99999"]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "equals", "value": ["real", "0xg"]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "equals", "value": ["blob", "x"]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "equals", "value": ["text", "x".repeat(1001)]}]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "options": {"tables": {"t": {"rows":
            vec![json!({"column": "a", "op": "is_empty"}); 21]}}}})),
        by(json!({"name": "Rows", "connector": "sqlite", "include": [" "],
                  "options": {"tables": {"t": {"omit": 5}}}})),
        by(json!({"name": "Chat", "connector": "slack"})),
        by(json!({"name": "Odd", "connector": "nope"})),
        by(json!({"name": "Notes", "options": {"a": 1}})),
        by(json!({"name": "Notes", "options": {"a": [1]}})),
        by(json!({"name": "Notes", "options": {"a": 1.5}})),
        by(json!({"name": "Notes", "options": "x"})),
        by(json!({"name": "   "})),
        by(json!({})),
        by(json!({"name": 5})),
        by(json!({"name": "Notes", "include": "x"})),
        by(json!({"name": "Notes", "include": [" "]})),
        by(json!({"name": "Notes", "exclude": ["a", ""]})),
        by(json!({"name": "Notes", "draft": {}})),
        by(json!({"name": "Notes", "within": 3})),
        json!({"name": "Notes"}),
        json!({"name": "Notes", "by": "  "}),
        json!({"name": "Notes", "by": 7}),
        json!({"name": "Notes", "by": "ent-000000000000"}),
    ];
    let cases_file = dir.join("cases.json");
    std::fs::write(&cases_file, serde_json::to_string(&cases).unwrap()).unwrap();
    let python = side(&[
        "declare",
        python_brain.to_str().unwrap(),
        cases_file.to_str().unwrap(),
    ]);

    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "source-declare".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["no-mars-here".into()],
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());

    let mut failures = Vec::new();
    let mut declared = 0;
    let mut first_collection: Option<String> = None;
    let mut first_git: Option<String> = None;
    let mut first_sqlite: Option<String> = None;
    for (case, said) in cases.iter().zip(python.as_array().unwrap()) {
        let (status, got) = send(address, "/api/sources/declare", case).await;
        let made = serde_json::from_str::<Value>(&got)
            .ok()
            .and_then(|got| got["collection"].as_str().map(str::to_owned));
        if first_collection.is_none() {
            first_collection = made.clone();
        }
        if first_git.is_none() && case["connector"] == "git" {
            first_git = made;
        } else if first_sqlite.is_none() && case["connector"] == "sqlite" {
            first_sqlite = made;
        }
        let Some(body) = said["body"].as_str() else {
            failures.push(format!("{case}: Python raised {}", said["raises"]));
            continue;
        };
        if status != 200 || named(&got) != named(body) {
            failures.push(format!("{case}:\n  python {body}\n  rust   {status} {got}"));
        }
        if body.contains("\"declaration\": \"opr-") {
            declared += 1;
        }
    }

    // A public-web declaration needs its capability host, which isn't here: said, and nothing
    // recorded.
    let (status, web) = send(
        address,
        "/api/sources/declare",
        &by(json!({"name": "News", "connector": "rss-atom",
                   "options": {"feeds": ["https://example.com/feed.xml"]}})),
    )
    .await;
    assert_eq!(status, 200, "{web}");
    let web: Value = serde_json::from_str(&web).unwrap();
    assert_eq!(web["refused"], true, "{web}");
    assert!(
        web["error"]
            .as_str()
            .unwrap()
            .starts_with("the optional rss-atom capability is unavailable"),
        "{web}"
    );

    // A folder's scope revised without a sweep (`revise-scope` with no `plan`), each side's first
    // collection named `COLLECTION`.
    let revisions = vec![
        by(json!({"collection": "COLLECTION", "include": ["*.md"], "exclude": ["drafts"],
                  "because": "only the notes"})),
        by(json!({"collection": "COLLECTION", "include": ["*.md"], "exclude": ["drafts"]})),
        by(json!({"collection": "COLLECTION", "include": [" *.md "], "exclude": [],
                  "because": ""})),
        by(json!({"collection": "COLLECTION"})),
        by(json!({"collection": "COLLECTION", "options": {"a": 1}})),
        by(json!({"collection": "COLLECTION", "include": [" "]})),
        by(json!({"collection": "COLLECTION", "include": ["docs\\*"], "options": {}})),
        // A Git collection's (`GIT`, declared following `main`, 10 commits): its options checked
        // over the ones in force, after the patterns, and kept in Python's order.
        by(json!({"collection": "GIT", "include": ["src/*"]})),
        by(json!({"collection": "GIT", "options": {"commits": 5}})),
        by(json!({"collection": "GIT", "options": {"ref": " dev ", "commits": null}})),
        by(json!({"collection": "GIT", "options": {}})),
        by(json!({"collection": "GIT", "options": {"depth": 1}})),
        by(json!({"collection": "GIT", "options": {"ref": ["x"]}})),
        by(json!({"collection": "GIT", "options": {"ref": "a b"}})),
        by(json!({"collection": "GIT", "options": {"commits": 2000}})),
        by(json!({"collection": "GIT", "options": {"commits": -1}})),
        by(json!({"collection": "GIT", "options": {"ref": ""}})),
        by(json!({"collection": "GIT", "options": {"ref": false}})),
        by(json!({"collection": "GIT", "options": {"commits": 1.5}})),
        by(json!({"collection": "GIT", "include": ["*"], "options": {"commits": "7"},
                  "because": "fewer"})),
        by(json!({"collection": "GIT", "include": ["*"], "options": {"commits": 7}})),
        by(json!({"collection": "GIT", "include": [" "]})),
        by(json!({"collection": "GIT", "include": [" "], "options": {"depth": 1}})),
        by(json!({"collection": "GIT", "exclude": ["vendor"], "because": "no vendored code"})),
        // A database's (`SQLITE`, declared with no rules): rules checked when given, the base not
        // read; none given keeps the ones in force.
        by(json!({"collection": "SQLITE", "include": ["people"]})),
        by(json!({"collection": "SQLITE", "options": {"tables": {"people": {"omit": ["note"]}}}})),
        by(json!({"collection": "SQLITE", "include": ["*"], "because": "all tables"})),
        by(json!({"collection": "SQLITE", "options": {}})),
        by(json!({"collection": "SQLITE", "options": {"tables": {"t": {"omit": ["secret"]}}}})),
        by(json!({"collection": "SQLITE", "options": {"depth": 1}})),
        by(json!({"collection": "SQLITE", "include": [" "], "options": {"tables": 5}})),
        by(json!({"collection": "SQLITE", "options": {"tables": {"t": {"rows": [
            {"column": "a", "op": "after", "value": ["real", "2.5"]}]}}}})),
    ];
    let revisions_file = dir.join("revisions.json");
    std::fs::write(&revisions_file, serde_json::to_string(&revisions).unwrap()).unwrap();
    let python_revised = side(&[
        "revise",
        python_brain.to_str().unwrap(),
        revisions_file.to_str().unwrap(),
    ]);
    let ours = first_collection.expect("the first case declares a folder");
    let git = first_git.expect("a case declares a Git collection");
    let sqlite = first_sqlite.expect("a case declares a SQLite collection");
    let mut revised = 0;
    for (case, said) in revisions.iter().zip(python_revised.as_array().unwrap()) {
        let mut body = case.clone();
        body["collection"] = Value::String(if case["collection"] == "GIT" {
            git.clone()
        } else if case["collection"] == "SQLITE" {
            sqlite.clone()
        } else {
            ours.clone()
        });
        let (status, got) = send(address, "/api/sources/revise-scope", &body).await;
        let Some(body) = said["body"].as_str() else {
            failures.push(format!("{case}: Python raised {}", said["raises"]));
            continue;
        };
        if status != 200 || named(&got) != named(body) {
            failures.push(format!("{case}:\n  python {body}\n  rust   {status} {got}"));
        }
        if body.contains("\"revision\": \"opr-") {
            revised += 1;
        }
    }

    // `_malformed` runs before a plan or revise-and-sweep starts. These used to reach the native
    // capability run: a non-whole SQLite table rule and a non-whole Git commit count.
    let malformed_posts = [
        (
            "/api/sources/plan",
            json!({"collection": "SQLITE", "scope": {"include": ["*"], "exclude": [],
                   "options": {"tables": 1.5}}}),
        ),
        (
            "/api/sources/revise-scope",
            by(json!({"collection": "GIT", "plan": "plan-never-started",
                      "options": {"commits": 1.5}})),
        ),
    ];
    for (path, case) in malformed_posts {
        let file = dir.join("malformed-post.json");
        std::fs::write(&file, serde_json::to_string(&[&case]).unwrap()).unwrap();
        let said = side(&["post", python_brain.to_str().unwrap(), path, file.to_str().unwrap()]);
        let mut body = case;
        body["collection"] = Value::String(if body["collection"] == "GIT" {
            git.clone()
        } else {
            sqlite.clone()
        });
        let (status, got) = send(address, path, &body).await;
        let expected = said[0]["body"].as_str().expect("Python refuses in the route");
        if status != 200 || got != expected {
            failures.push(format!("{path} malformed:\n  python {expected}\n  rust   {status} {got}"));
        }
    }

    // What bind and unbind refuse before any binding is touched (nothing here is bound: each
    // case is a refusal on both sides).
    for (path, bodies) in [
        (
            "/api/sources/bind",
            vec![
                json!({}),
                json!({"collection": "col-000000000000", "root": "/nowhere"}),
                json!({"collection": 5}),
                json!({"collection": "COLLECTION", "remote": "https://example.org/r.git"}),
                json!({"collection": "COLLECTION", "root": 7}),
                json!({"collection": "GIT", "root": "/nowhere",
                       "remote": "https://example.org/r.git"}),
            ],
        ),
        (
            "/api/sources/unbind",
            vec![json!({}), json!({"collection": "col-000000000000"}), json!({"collection": []})],
        ),
    ] {
        let file = dir.join("binding.json");
        std::fs::write(&file, serde_json::to_string(&bodies).unwrap()).unwrap();
        let said = side(&[
            "post",
            python_brain.to_str().unwrap(),
            path,
            file.to_str().unwrap(),
        ]);
        for (case, said) in bodies.iter().zip(said.as_array().unwrap()) {
            let mut body = case.clone();
            if body["collection"] == "COLLECTION" {
                body["collection"] = Value::String(ours.clone());
            } else if body["collection"] == "GIT" {
                body["collection"] = Value::String(git.clone());
            }
            let (status, got) = send(address, path, &body).await;
            let Some(expected) = said["body"].as_str() else {
                failures.push(format!("{path} {case}: Python raised {}", said["raises"]));
                continue;
            };
            if status != 200 || named(&got) != named(expected) {
                failures.push(format!("{path} {case}:\n  python {expected}\n  rust   {status} {got}"));
            }
        }
    }

    // Table rules in the order they were sent (the fixtures above reach both sides key-sorted):
    // the declaration keeps that order, and the first wrong table is the one said.
    let raw = [
        format!(r#"{{"by": "{owner}", "name": "Ordered", "connector": "sqlite", "options": {{"tables": {{"zeta": {{"rows": [{{"op": "is_empty", "column": "q"}}], "omit": ["x"]}}, "alpha": {{"omit": ["y"]}}}}}}}}"#),
        format!(r#"{{"by": "{owner}", "name": "Ordered", "connector": "sqlite", "options": {{"tables": {{"zeta": {{"bad": 1}}, "alpha": {{"omit": 5}}}}}}}}"#),
        format!(r#"{{"by": "{owner}", "name": "Twice", "connector": "sqlite", "options": {{"tables": {{"b": {{"omit": ["x"]}}, "a": {{"omit": ["y"]}}, "b": {{"omit": ["z"]}}}}}}}}"#),
    ];
    let raw_file = dir.join("raw.json");
    std::fs::write(&raw_file, format!("[{}]", raw.join(","))).unwrap();
    let said = side(&["declare", python_brain.to_str().unwrap(), raw_file.to_str().unwrap()]);
    for (case, said) in raw.iter().zip(said.as_array().unwrap()) {
        let (status, got) = send_text(address, "/api/sources/declare", case).await;
        let Some(body) = said["body"].as_str() else {
            failures.push(format!("{case}: Python raised {}", said["raises"]));
            continue;
        };
        if status != 200 || named(&got) != named(body) {
            failures.push(format!("{case}:\n  python {body}\n  rust   {status} {got}"));
        }
        if body.contains("\"declaration\": \"opr-") {
            declared += 1;
        }
    }

    // The new collections are the overview's.
    serving.abort();
    drop(reader);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(declared >= 6, "too few declarations compared: {declared}");
    let rust_acts = side(&["acts", root.to_str().unwrap()]);
    let python_acts = side(&["acts", python_brain.to_str().unwrap()]);
    assert_eq!(
        rust_acts.as_array().unwrap().len(),
        declared,
        "one act per declaration, none for a refusal: {rust_acts}"
    );
    let columns = |acts: &Value| -> Vec<Vec<String>> {
        acts.as_array()
            .unwrap()
            .iter()
            .map(|row| {
                row.as_array()
                    .unwrap()
                    .iter()
                    .map(|column| named(column.as_str().unwrap_or("null")))
                    .collect()
            })
            .collect()
    };
    assert_eq!(columns(&rust_acts), columns(&python_acts));
    assert!(revised >= 8, "too few revisions compared: {revised}");
    let rust_revisions = side(&["acts", root.to_str().unwrap(), "source-scope-revised"]);
    let python_revisions = side(&["acts", python_brain.to_str().unwrap(), "source-scope-revised"]);
    assert_eq!(rust_revisions.as_array().unwrap().len(), revised);
    assert_eq!(columns(&rust_revisions), columns(&python_revisions));
}
