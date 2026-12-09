//! `POST /api/anchors` (`mentis_server::anchors::run_create_anchor` and the front door) against
//! Python's `/api/anchors` (`web._routes` -> `anchors.create_anchor`):
//!
//! 1. Byte-for-byte parity on one seeded script across two copies of a Brain — answers, statuses,
//!    and every row of every table (chain hashes included), covering refusals, UTF-16 surrogate
//!    pairs, grapheme boundaries, edited versions, opkey replay/collision, soft deletion (including
//!    replay after deletion never leaking words), Trash (409), and permanent erasure (409/withheld).
//! 2. Python-free end-to-end flow on a fresh `Brain::create` with `route-table.no-python.json`:
//!    security/door checks (missing client header, cross-origin CSRF, worker grant, 415, wrong
//!    Brain 409, owner cookie + Bearer auth) plus Quiet's real annotate & send-to-agent flow
//!    (`POST /fluid/api/posts` -> `POST /api/anchors` -> anchored reply -> `GET /fluid/api/posts/<id>/anchors`).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use mentis_record::pyjson;
use mentis_record::write::{WriteError, Writer, WriterConfig};
use mentis_server::anchors::{self, ApiDecision};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const T0: f64 = 1_900_000_500.25;
const BEARER_TOKEN: &str = "npanno-anchor-bearer-token";
const COOKIE_TOKEN: &str = "npanno-anchor-cookie-token";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut c = Command::new(exe);
    c.current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    c
}

fn ran(mut command: Command) -> String {
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn side(args: &[&str]) -> String {
    let mut c = python();
    c.arg(repo_root().join("crates/mentis-server/tests/support/api_anchors_side.py"))
        .args(args);
    ran(c)
}

fn seeded(name: &str) -> (PathBuf, Value) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("api-anchors-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("base");
    let mut made = python();
    made.arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root);
    ran(made);
    let ids = serde_json::from_str(&side(&["seed", root.to_str().unwrap()])).unwrap();
    (root, ids)
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let t = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), t).unwrap();
        }
    }
}

fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let mut c = python();
    c.arg("-c")
        .arg(
            "import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\nout = {}\n\
             def enc(x): return {'$bytes': x.hex()} if isinstance(x, bytes) else str(x)\n\
             for (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n\
             \x20   out[t] = sorted(json.dumps(list(r), default=enc) for r in c.execute(f'SELECT * FROM \"{t}\"'))\n\
             print(json.dumps(out))",
        )
        .arg(root.join(mentis_record::CORPUS_DB));
    serde_json::from_str(&ran(c)).unwrap()
}

fn same_rows(a: &Path, b: &Path) {
    let (pr, rr) = (rows(a), rows(b));
    assert_eq!(pr.keys().collect::<Vec<_>>(), rr.keys().collect::<Vec<_>>());
    for (t, p) in &pr {
        let r = &rr[t];
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {t} row, column for column");
        }
        assert_eq!(p.len(), r.len(), "the same number of {t} rows");
    }
}

fn steps(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, coach) = (s("owner"), s("coach"));
    let c1 = s("c1");
    let (p1, p_edited, p_del, p_del_after) =
        (s("p1"), s("p_edited"), s("p_del"), s("p_del_after"));
    let (p_trash, p_erased) = (s("p_trash"), s("p_erased"));

    // part 2 of p1: " world 👍🏽 flag 🇺🇸!"
    // UTF-16 indices:
    //   " world " = 7 units (0..7)
    //   "👍🏽" = U+1F44D (2) + U+1F3FD (2) = 4 units (7..11)
    //   " flag " = 6 units (11..17)
    //   "🇺🇸" = U+1F1FA (2) + U+1F1F8 (2) = 4 units (17..21)
    //   "!" = 1 unit (21..22)
    let raw: Vec<(&str, Value)> = vec![
        // Attribution & participant refusals
        ("missing-author", json!({"version": p1, "type": "version"})),
        (
            "blank-author",
            json!({"author": "   ", "version": p1, "type": "version"}),
        ),
        (
            "unknown-author",
            json!({"author": "ent-no-such-person", "version": p1, "type": "version"}),
        ),
        (
            "non-participant-author",
            json!({"author": c1, "version": p1, "type": "version"}),
        ),
        // Selector refusals
        (
            "unknown-version",
            json!({"author": owner, "version": "ent-missing-turn", "type": "version"}),
        ),
        (
            "non-contribution-version",
            json!({"author": owner, "version": c1, "type": "version"}),
        ),
        (
            "reserved-region",
            json!({"author": owner, "version": p1, "type": "region"}),
        ),
        (
            "reserved-artifact",
            json!({"author": owner, "version": p1, "type": "artifact"}),
        ),
        (
            "bad-type",
            json!({"author": owner, "version": p1, "type": "fuzzy"}),
        ),
        (
            "bad-part-index",
            json!({
                "author": owner, "version": p1, "type": "text-range",
                "part": 9, "start": 0, "end": 1, "unit": "utf16", "expected_excerpt": "x"
            }),
        ),
        (
            "non-text-part",
            json!({
                "author": owner, "version": p1, "type": "text-range",
                "part": 1, "start": 0, "end": 1, "unit": "utf16", "expected_excerpt": "#"
            }),
        ),
        (
            "non-int-range",
            json!({
                "author": owner, "version": p1, "type": "text-range",
                "part": 0, "start": true, "end": 2, "unit": "utf16", "expected_excerpt": "He"
            }),
        ),
        (
            "bad-unit",
            json!({
                "author": owner, "version": p1, "type": "text-range",
                "part": 0, "start": 0, "end": 2, "unit": "bytes", "expected_excerpt": "He"
            }),
        ),
        (
            "utf16-surrogate-split",
            json!({
                "author": owner, "version": p1, "type": "text-range",
                "part": 2, "start": 8, "end": 11, "unit": "utf16", "expected_excerpt": "👍🏽"
            }),
        ),
        (
            "grapheme-cluster-split",
            json!({
                "author": owner, "version": p1, "type": "text-range",
                "part": 2, "start": 9, "end": 11, "unit": "utf16", "expected_excerpt": "🏽"
            }),
        ),
        (
            "out-of-bounds-range",
            json!({
                "author": owner, "version": p1, "type": "text-range",
                "part": 0, "start": 4, "end": 4, "unit": "codepoint", "expected_excerpt": ""
            }),
        ),
        (
            "excerpt-mismatch",
            json!({
                "author": owner, "version": p1, "type": "text-range",
                "part": 0, "start": 0, "end": 5, "unit": "utf16", "expected_excerpt": "Wrong"
            }),
        ),
        // Invalid op key
        (
            "bad-op-blank",
            json!({"author": owner, "version": p1, "type": "version", "op": "   "}),
        ),
        (
            "bad-op-int",
            json!({"author": owner, "version": p1, "type": "version", "op": 42}),
        ),
        // Valid version anchor + deduplication (same selector -> created: false)
        (
            "create-version-anchor",
            json!({"author": owner, "version": p1, "type": "version"}),
        ),
        (
            "find-existing-version-anchor",
            json!({"author": coach, "version": p1, "type": "version"}),
        ),
        // Valid UTF-16 passage anchor (Quiet passage.ts / SendToAgent.tsx shape) with opkey
        (
            "create-passage-utf16",
            json!({
                "author": owner, "version": p1, "type": "text-range",
                "part": 2, "start": 7, "end": 21, "unit": "utf16",
                "expected_excerpt": "👍🏽 flag 🇺🇸",
                "op": "anchor-op-1"
            }),
        ),
        // Exact replay under same opkey
        (
            "replay-passage-utf16",
            json!({
                "author": owner, "version": p1, "type": "text-range",
                "part": 2, "start": 7, "end": 21, "unit": "utf16",
                "expected_excerpt": "👍🏽 flag 🇺🇸",
                "op": "anchor-op-1"
            }),
        ),
        // Same opkey with different request -> collision refusal
        (
            "collision-op",
            json!({
                "author": owner, "version": p1, "type": "text-range",
                "part": 0, "start": 0, "end": 5, "unit": "utf16",
                "expected_excerpt": "Hello",
                "op": "anchor-op-1"
            }),
        ),
        // Deduplication WITH opkey (anchor exists, new opkey records created: false)
        (
            "dedup-passage-with-op",
            json!({
                "author": coach, "version": p1, "type": "text-range",
                "part": 2, "start": 7, "end": 11, "unit": "utf16",
                "expected_excerpt": "👍🏽",
                "op": "anchor-op-coach-1"
            }),
        ),
        (
            "dedup-passage-same-place-new-op",
            json!({
                "author": coach, "version": p1, "type": "text-range",
                "part": 2, "start": 7, "end": 11, "unit": "utf16",
                "expected_excerpt": "👍🏽",
                "op": "anchor-op-coach-2"
            }),
        ),
        // Anchoring an earlier version of an edited Turn -> likeness_in_current
        (
            "anchor-earlier-edited-version",
            json!({
                "author": owner, "version": p_edited, "type": "text-range",
                "part": 0, "start": 0, "end": 5, "unit": "codepoint",
                "expected_excerpt": "alpha"
            }),
        ),
        // Soft-deleted Turn -> inert refusal
        (
            "anchor-soft-deleted",
            json!({"author": owner, "version": p_del, "type": "version"}),
        ),
        // Anchor before soft-delete, then soft-delete, then replay opkey -> excerpt withheld!
        (
            "anchor-before-delete",
            json!({
                "author": owner, "version": p_del_after, "type": "text-range",
                "part": 0, "start": 0, "end": 6, "unit": "utf16",
                "expected_excerpt": "Secret",
                "op": "anchor-before-del-op"
            }),
        ),
        (
            "soft-delete-anchored-post",
            json!({"__action": "soft_delete", "target": p_del_after, "by": owner, "because": "remove secret"}),
        ),
        (
            "replay-after-soft-delete",
            json!({
                "author": owner, "version": p_del_after, "type": "text-range",
                "part": 0, "start": 0, "end": 6, "unit": "utf16",
                "expected_excerpt": "Secret",
                "op": "anchor-before-del-op"
            }),
        ),
        // Trashed Conversation -> 409 ConversationNotWritable
        (
            "anchor-in-trash",
            json!({"author": owner, "version": p_trash, "type": "version"}),
        ),
        // Permanently deleted (erased) Conversation -> 409 / refused, never re-materialises
        (
            "anchor-erased-version",
            json!({"author": owner, "version": p_erased, "type": "version"}),
        ),
        (
            "anchor-erased-text-range",
            json!({
                "author": owner, "version": p_erased, "type": "text-range",
                "part": 0, "start": 0, "end": 5, "unit": "utf16",
                "expected_excerpt": "Perma"
            }),
        ),
    ];

    raw.into_iter()
        .enumerate()
        .map(|(i, (name, body))| {
            if body.get("__action").and_then(Value::as_str) == Some("soft_delete") {
                json!({
                    "name": name,
                    "action": "soft_delete",
                    "target": body["target"],
                    "by": body["by"],
                    "because": body["because"],
                    "at": T0 + i as f64,
                    "ids": (0..8).map(|j| format!("del{i:05}{j:04}")).collect::<Vec<_>>(),
                })
            } else {
                json!({
                    "name": name,
                    "body": body,
                    "at": T0 + i as f64,
                    "ids": (0..8).map(|j| format!("anc{i:05}{j:04}")).collect::<Vec<_>>(),
                })
            }
        })
        .collect()
}

fn pin_ids(step: &Value) -> Vec<String> {
    step["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn api_anchors_parity_with_python() {
    let (base, ids) = seeded("parity");
    let dir = base.parent().unwrap();
    let py_root = dir.join("py");
    let rs_root = dir.join("rs");
    copy(&base, &py_root);
    copy(&base, &rs_root);

    let script = steps(&ids);
    let steps_path = dir.join("steps.json");
    std::fs::write(&steps_path, serde_json::to_string_pretty(&script).unwrap()).unwrap();

    let py_out: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        py_root.to_str().unwrap(),
        steps_path.to_str().unwrap(),
    ]))
    .unwrap();

    let (writer, task) = Writer::open(&rs_root, WriterConfig::default()).unwrap();
    for (i, (step, expected)) in script.iter().zip(py_out.iter()).enumerate() {
        let name = step["name"].as_str().unwrap();
        let stems = pin_ids(step);
        let at = step["at"].as_f64().unwrap();
        if step.get("action").and_then(Value::as_str) == Some("soft_delete") {
            let target = step["target"].as_str().unwrap().to_owned();
            let by = step["by"].as_str().unwrap().to_owned();
            let because = step["because"].as_str().unwrap().to_owned();
            let mut it = stems.into_iter();
            let res = mentis_server::fluid_commands::run(
                &writer,
                mentis_server::fluid_commands::Command::Delete(target),
                json!({"attributed_to": by, "because": because}),
                rs_root.clone(),
                at,
                Box::new(move |prefix| format!("{prefix}-{}", it.next().unwrap())),
                None,
                None,
                None,
                None,
            )
            .unwrap();
            assert!(
                matches!(res, mentis_server::fluid_commands::Decision::Done(_)),
                "step {i} ({name}) soft-delete failed: {res:?}"
            );
            continue;
        }
        let body = pyjson::loads(&step["body"].to_string()).unwrap();
        let mut it = stems.into_iter();
        let got = match anchors::run_create_anchor(
            &writer,
            body,
            rs_root.clone(),
            at,
            Box::new(move |prefix| format!("{prefix}-{}", it.next().unwrap())),
        ) {
            Ok(ApiDecision::Answered { status, body }) => json!({
                "status": status,
                "body": serde_json::from_str::<Value>(&body.dumps()).unwrap(),
            }),
            Ok(ApiDecision::Forward(why)) => panic!("step {i} ({name}) forwarded: {why}"),
            Err(WriteError::NotWritable {
                code,
                conversation,
                error,
                ..
            }) => json!({
                "status": 409,
                "body": {
                    "error": error,
                    "code": code,
                    "conversation": conversation,
                    "refused": true,
                    "kind": "ConversationNotWritable",
                },
            }),
            Err(error) => panic!("step {i} ({name}) write error: {error}"),
        };
        assert_eq!(got, *expected, "step {i} ({name}) diverged from Python");
    }
    drop(writer);
    task.join();

    same_rows(&py_root, &rs_root);
    let _ = std::fs::remove_dir_all(dir);
}

async fn http_call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> (u16, Value) {
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("Connection: close\r\n\r\n");
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    if let Some(b) = body {
        stream.write_all(b).await.unwrap();
    }
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.unwrap();
    let split = resp.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let status = std::str::from_utf8(&resp[..split])
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let json = serde_json::from_slice(&resp[split + 4..]).unwrap_or(Value::Null);
    (status, json)
}

fn sha256_hex(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn api_anchors_no_python_end_to_end_and_security() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("api-anchors-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    mentis_record::Brain::create(&root).unwrap();
    let (owner, welcome) = mentis_install::initialize_new_brain(&root).unwrap();

    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    std::fs::write(
        dist.join("render-check.js"),
        "var MentisRenderCheck = {\
         extractPost: function () { return {objects: []} },\
         checkRendering: function () { return {blocks: 0, errors: 0, warnings: 0, \
                                                problems: [], types: [], about: []} }};",
    )
    .unwrap();

    // Passphrase-protected Brain with both a Bearer token and a browser Cookie session.
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({
            "format": 1,
            "install": "npanno",
            "passphrase": {},
            "sessions": [
                {"sha256": sha256_hex(BEARER_TOKEN), "expires": 4_000_000_000_u64, "kind": "bearer"},
                {"sha256": sha256_hex(COOKIE_TOKEN), "expires": 4_000_000_000_u64, "kind": "cookie"}
            ]
        })
        .to_string(),
    )
    .unwrap();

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
            secret: "npanno-anchor-e2e".into(),
            drain_limit: Duration::from_secs(2),
            mars: Vec::new(),
            lanes: None,
            public_origin: None,
        },
        reader,
    )
    .await
    .unwrap();
    let addr = running.address;
    let serving = tokio::spawn(running.serve());

    let bearer = format!("Bearer {BEARER_TOKEN}");
    let cookie = format!("mentis_owner_npanno={COOKIE_TOKEN}");

    // 1. Post a Turn into Welcome Conversation via native POST /fluid/api/posts (with Bearer)
    let post_body = json!({
        "conversation": welcome,
        "author": owner,
        "text": "Review 👍🏽 passage carefully!",
        "action": "record-only",
    })
    .to_string();
    let (status, posted) = http_call(
        addr,
        "POST",
        "/fluid/api/posts",
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", &bearer),
            ("Content-Type", "application/json"),
        ],
        Some(post_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 200, "post failed: {posted}");
    let post_id = posted["post"].as_str().unwrap().to_owned();

    // Quiet's passage.ts / SendToAgent.tsx payload (UTF-16 offsets covering "👍🏽 passage")
    // "Review " = 7 UTF-16 units; "👍🏽" = 4 UTF-16 units; " passage" = 8 UTF-16 units -> 7..19
    let anchor_body = json!({
        "author": owner,
        "version": post_id,
        "type": "text-range",
        "part": 0,
        "start": 7,
        "end": 19,
        "unit": "utf16",
        "expected_excerpt": "👍🏽 passage",
    })
    .to_string();

    // 2. Door & security checks (exact Python rules)
    // Unauthenticated (no cookie, no bearer) -> 401
    let (status, body) = http_call(
        addr,
        "POST",
        "/api/anchors",
        &[("X-Mentis-Client", "1"), ("Content-Type", "application/json")],
        Some(anchor_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 401, "expected 401 without owner auth: {body}");

    // Missing X-Mentis-Client -> 403
    let (status, body) = http_call(
        addr,
        "POST",
        "/api/anchors",
        &[("Authorization", &bearer), ("Content-Type", "application/json")],
        Some(anchor_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 403, "expected 403 without client header: {body}");

    // Cross-origin CSRF -> 403
    let (status, body) = http_call(
        addr,
        "POST",
        "/api/anchors",
        &[
            ("X-Mentis-Client", "1"),
            ("Cookie", &cookie),
            ("Origin", "http://evil.example"),
            ("Content-Type", "application/json"),
        ],
        Some(anchor_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 403, "expected 403 for cross-origin: {body}");

    // Worker grant header -> 403 Api wording
    let (status, body) = http_call(
        addr,
        "POST",
        "/api/anchors",
        &[
            ("X-Mentis-Client", "1"),
            ("X-Mentis-Worker", "some-grant"),
            ("Authorization", &bearer),
            ("Content-Type", "application/json"),
        ],
        Some(anchor_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 403, "expected 403 for worker grant: {body}");
    assert_eq!(
        body["error"].as_str(),
        Some("a worker grant authorises the four reads at /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only")
    );

    // Wrong Content-Type -> 415
    let (status, body) = http_call(
        addr,
        "POST",
        "/api/anchors",
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", &bearer),
            ("Content-Type", "text/plain"),
        ],
        Some(anchor_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 415, "expected 415 for text/plain: {body}");

    // Wrong X-Mentis-Brain -> 409 BrainChanged
    let (status, body) = http_call(
        addr,
        "POST",
        "/api/anchors",
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", &bearer),
            ("X-Mentis-Brain", "wrong-brain-key"),
            ("Content-Type", "application/json"),
        ],
        Some(anchor_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 409, "expected 409 for wrong brain: {body}");
    assert_eq!(body["kind"].as_str(), Some("BrainChanged"));

    // 3. Create passage anchor via browser Cookie session (Quiet's real browser path)
    let (status, created) = http_call(
        addr,
        "POST",
        "/api/anchors",
        &[
            ("X-Mentis-Client", "1"),
            ("Cookie", &cookie),
            ("Content-Type", "application/json"),
        ],
        Some(anchor_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 200, "create anchor via cookie failed: {created}");
    assert_eq!(created["created"], json!(true));
    assert_eq!(created["excerpt"], json!("👍🏽 passage"));
    assert_eq!(created["utf16"], json!({"start": 7, "end": 19}));
    assert_eq!(created["version_is_current"], json!(true));
    let anchor_id = created["anchor"].as_str().unwrap().to_owned();

    // 4. Same passage via Bearer token -> finds existing anchor (`created: false`)
    let (status, again) = http_call(
        addr,
        "POST",
        "/api/anchors",
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", &bearer),
            ("Content-Type", "application/json"),
        ],
        Some(anchor_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 200, "re-find anchor via bearer failed: {again}");
    assert_eq!(again["created"], json!(false));
    assert_eq!(again["anchor"].as_str(), Some(anchor_id.as_str()));

    // 5. Quiet SendToAgent.tsx flow: post an anchored reply, then read GET /fluid/api/posts/<id>/anchors
    let reply_body = json!({
        "conversation": welcome,
        "author": owner,
        "replies_to": post_id,
        "parts": [
            {"type": "anchor", "ref": anchor_id},
            {"type": "text", "text": "Please double-check this exact passage."},
        ],
        "action": "record-only",
    })
    .to_string();
    let (status, replied) = http_call(
        addr,
        "POST",
        "/fluid/api/posts",
        &[
            ("X-Mentis-Client", "1"),
            ("Cookie", &cookie),
            ("Content-Type", "application/json"),
        ],
        Some(reply_body.as_bytes()),
    )
    .await;
    assert_eq!(status, 200, "anchored reply failed: {replied}");
    let reply_id = replied["post"].as_str().unwrap().to_owned();

    let (status, post_anchors) = http_call(
        addr,
        "GET",
        &format!("/fluid/api/posts/{post_id}/anchors"),
        &[("X-Mentis-Client", "1"), ("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(status, 200, "GET post anchors failed: {post_anchors}");
    let listed = post_anchors["anchors"].as_array().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["anchor"].as_str(), Some(anchor_id.as_str()));
    assert_eq!(listed[0]["excerpt"].as_str(), Some("👍🏽 passage"));
    assert_eq!(
        listed[0]["replies"],
        json!([reply_id]),
        "SendToAgent.tsx expects the anchored reply in GET /fluid/api/posts/<id>/anchors"
    );

    serving.abort();
    // 6. Verify Brain chain integrity (including erasure check) after all Python-free writes!
    let report: Value = serde_json::from_str(
        &front::brain::verify_record_report::<front::brain::Opener, _>(
            &root,
            &front::brain::verifier(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(report["intact"], json!(true), "chain verify: {report}");
    let _ = std::fs::remove_dir_all(dir);
}
