//! Reads of a Brain holding permanently deleted Conversations (nperase): the same GETs asked of
//! Python's server and of the Python-free core, each over its own copy of one Brain (Python's
//! erasure test world, its two Conversations in Trash deleted), the same status and body for each.
//! Quiet's Danger Zone asks for the deleted Conversation straight after deleting it, and every
//! list that walks past an erased row has to present it as Python does.

use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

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
    c.arg(repo_root().join("crates/mentis-server/tests/support/erasure_side.py"))
        .args(args);
    ran(c)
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

/// Python's server over its copy of the Brain; ended when dropped.
struct Python {
    process: Child,
    address: SocketAddr,
}

impl Python {
    fn start(root: &Path) -> Python {
        let mut process = python()
            .arg(repo_root().join("crates/mentis-server/tests/support/mirrored_upstream.py"))
            .arg(root)
            .arg("erasure-reads")
            .arg("http://127.0.0.1:9")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut said)
            .unwrap();
        let port: u16 = said.trim().parse().expect("the port Python serves");
        Python {
            process,
            address: ([127, 0, 0, 1], port).into(),
        }
    }
}

impl Drop for Python {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

async fn get(address: SocketAddr, path: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\n\
                 Connection: close\r\n\r\n"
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
    let body = &response[split + 4..];
    (
        status,
        serde_json::from_slice(body)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(body).into_owned())),
    )
}

/// What two servers can't say alike: the clock, and what each process counts for itself.
fn alike(value: &mut Value) {
    match value {
        Value::Object(members) => {
            for key in [
                "boot",
                "now",
                "as_of",
                "elapsed_s",
                "age_s",
                "generated_at",
                "observed_at",
                "read_at",
                "measured_at",
                "availability_checked_at",
                // what is beside each copy and what each installation can do, not the record's
                "portable",
                "storage",
                "picker",
                // each copy's own path, and the process's own ledger token
                "instance",
                "token",
                "corpus_path",
                "corpus_name_why_not",
            ] {
                members.remove(key);
            }
            members.values_mut().for_each(alike);
        }
        Value::Array(items) => items.iter_mut().for_each(alike),
        _ => {}
    }
}

/// Where two answers part: each pointer with both values, cut short.
fn parts(at: &str, a: &Value, b: &Value, out: &mut Vec<String>) {
    let cut = |v: &Value| v.to_string().chars().take(300).collect::<String>();
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let keys: std::collections::BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            for k in keys {
                let missing = json!("<absent>");
                parts(
                    &format!("{at}/{k}"),
                    x.get(k).unwrap_or(&missing),
                    y.get(k).unwrap_or(&missing),
                    out,
                );
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (x, y)) in x.iter().zip(y).enumerate() {
                parts(&format!("{at}/{i}"), x, y, out);
            }
        }
        _ if a != b => out.push(format!("    {at}: python {} | native {}", cut(a), cut(b))),
        _ => {}
    }
}

/// What the first-paint form and the whole read both say: of the Conversation, and of each Turn
/// the first-paint form shows.
fn first_paint(read: &Value, shown: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in ["id", "name", "about", "participants", "topics"] {
        out.insert(key.to_owned(), read[key].clone());
    }
    let turns: Vec<Value> = shown["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|turn| {
            let held = turn_in(read, &turn["id"]).cloned().unwrap_or(Value::Null);
            let keys = [
                "id",
                "number",
                "author",
                "author_alias",
                "at",
                "parts",
                "deleted",
            ];
            keys.iter()
                .map(|key| ((*key).to_owned(), held[*key].clone()))
                .collect::<serde_json::Map<_, _>>()
                .into()
        })
        .collect();
    out.insert("turns".to_owned(), turns.into());
    out.into()
}

/// The Turn view of `id` wherever a read holds it: listed, nested under its thread, or linked.
fn turn_in<'a>(read: &'a Value, id: &Value) -> Option<&'a Value> {
    match read {
        Value::Object(members)
            if members.get("id") == Some(id) && members.contains_key("parts") =>
        {
            Some(read)
        }
        Value::Object(members) => members.values().find_map(|held| turn_in(held, id)),
        Value::Array(items) => items.iter().find_map(|held| turn_in(held, id)),
        _ => None,
    }
}

fn s<'a>(ids: &'a Value, key: &str) -> &'a str {
    ids[key].as_str().unwrap()
}

fn paths(ids: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for cid in ["c", "gone", "other", "active"] {
        let cid = s(ids, cid);
        out.extend([
            format!("/api/conversations/{cid}?fields=name,participants,topics"),
            format!("/api/conversations/{cid}?window=20&replies=20&batch=30"),
            format!("/api/conversations/{cid}"),
            format!("/api/conversations/{cid}/governs"),
            format!("/fluid/api/latest?conversation={cid}&limit=1&agent_work=1"),
            format!("/fluid/api/latest?conversation={cid}&limit=20"),
            format!("/fluid/api/conversations?ids={cid}"),
            format!("/fluid/api/conversations/{cid}/tombstone"),
            format!("/api/work?conversation={cid}"),
            format!("/fluid/api/topics?conversation={cid}"),
            format!("/api/turns?conversation={cid}"),
            format!("/fluid/api/collections/conversation?conversation={cid}"),
        ]);
    }
    for post in ["p1", "p2", "away", "g1", "said_there"] {
        let post = s(ids, post);
        out.extend([
            format!("/api/turns/{post}"),
            format!("/fluid/api/posts?ids={post}"),
            format!("/api/entries/{post}"),
            format!("/api/provenance?ref={post}"),
        ]);
    }
    for post in ["p1", "p2", "away", "g1"] {
        let post = s(ids, post);
        out.extend([
            format!("/fluid/api/objects?refs={post}"),
            format!("/fluid/api/object-refs?refs={post}"),
            format!("/fluid/api/posts/{post}/anchors"),
            format!("/api/neighborhood?ref={post}"),
            format!("/api/entries/{post}/activities"),
            format!("/fluid/api/result-ref?ref={post}"),
        ]);
    }
    out.push(format!("/api/who/{}", s(ids, "owner")));
    out.push(format!(
        "/api/turns?ids={},{}&fields=addressees,expectations",
        s(ids, "p1"),
        s(ids, "g1")
    ));
    out.push("/api/ladder/adopted".to_owned());
    out.push("/api/ladder/adoption".to_owned());
    for (cid, posts) in [("c", &["p1", "p2"][..]), ("gone", &["g1"][..])] {
        let cid = s(ids, cid);
        let posts: Vec<&str> = posts.iter().map(|post| s(ids, post)).collect();
        let posts = posts.join(",");
        out.push(format!(
            "/api/conversations/{cid}?window=secondary&ids={posts}&fields=name"
        ));
    }
    for cid in ["c", "gone", "other"] {
        let cid = s(ids, cid);
        out.extend([
            format!("/fluid/api/collections/stream?conversation={cid}"),
            format!("/fluid/api/collections/selection?conversation={cid}"),
            format!("/fluid/api/collections/thread?conversation={cid}"),
            format!("/fluid/api/changes?conversation={cid}"),
            format!("/api/governance/history?conversation={cid}"),
        ]);
    }
    for kept in ["lesson", "rule", "outcome"] {
        let kept = s(ids, kept);
        out.extend([
            format!("/api/entries/{kept}"),
            format!("/api/ladder/items/{kept}"),
            format!("/api/provenance?ref={kept}"),
        ]);
    }
    out.extend(
        [
            "/api/conversations",
            "/api/pulse",
            "/fluid/api/changes",
            "/fluid/api/collections/stream",
            "/fluid/api/collections/selection",
            "/fluid/api/decisions",
            "/api/governance/standing",
            "/api/governance/deliveries",
            "/api/operational",
            "/fluid/api/conversations?activity=1&limit=40",
            "/fluid/api/conversations?activity=1&limit=40&state=trashed",
            "/fluid/api/conversations?state=deleted",
            "/fluid/api/latest?limit=40&agent_work=1",
            "/fluid/api/participants",
            "/api/participants",
            "/fluid/api/topics",
            "/fluid/api/search?q=post",
            "/api/references?q=post",
            "/fluid/api/home/activity",
            "/fluid/api/home/needs-you",
            "/fluid/api/needs-you",
            "/api/work",
            "/fluid/api/work",
            "/api/working",
            "/api/owed",
            "/api/activity",
            "/api/turns",
            "/api/intake",
            "/api/brain?identity=1",
            "/api/brain/overview",
            "/api/context",
            "/api/operations",
            "/api/ladder/items",
            "/api/ladder/browse",
            "/api/governed",
            "/api/governance/since",
            "/api/sources",
        ]
        .map(str::to_owned),
    );
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_brain_with_deleted_conversations_reads_as_python_reads_it() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("erasure-reads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base");
    let mut made = python();
    made.arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&base);
    ran(made);
    let ids: Value =
        serde_json::from_str(&side(&["seed", base.to_str().unwrap(), "entangled"])).unwrap();
    side(&[
        "delete",
        base.to_str().unwrap(),
        s(&ids, "c"),
        s(&ids, "owner"),
    ]);

    let theirs = dir.join("python").join("brain");
    let ours = dir.join("native").join("brain");
    copy(&base, &theirs);
    copy(&base, &ours);
    let python = Python::start(&theirs);
    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    // This integration-test binary contains one test, so its launch setting cannot race another.
    let tail = dir.join("tail");
    std::fs::create_dir_all(&tail).unwrap();
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    unsafe { std::env::set_var("MENTIS_RUST_WRITES", mentis_install::runtime::CORE_WRITES) };
    unsafe { std::env::set_var("MENTIS_TAIL_DIR", &tail) };
    let reader = front::brain::open::<front::brain::Opener>(&ours).unwrap();
    let running = front::start_with(
        Config {
            brain: ours.clone(),
            workspace: ours.parent().unwrap().to_path_buf(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "erasure-reads".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["no-mars-here".into()],
            lanes: None,
            public_origin: None,
        },
        reader,
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());

    let mut differ = Vec::new();
    for path in paths(&ids) {
        let (ps, mut pb) = get(python.address, &path).await;
        let (rs, mut rb) = get(address, &path).await;
        alike(&mut pb);
        alike(&mut rb);
        // `?window=<n>` is the core's own first-paint form, which Python answers with its whole
        // read: what both say of the Conversation and of each Turn shown is compared.
        if path.contains("?window=") && !path.contains("window=secondary") {
            assert_eq!((ps, rs), (200, 200), "{path}: {rb}");
            let said = rb.to_string();
            assert!(
                !said.contains("SEEDPOST-a1Bx4"),
                "erased words in {path}: {said}"
            );
            // (a thread's replies are not listed by the whole read, so those it holds)
            if let Value::Array(turns) = &mut rb["turns"] {
                turns.retain(|turn| turn_in(&pb, &turn["id"]).is_some());
                assert!(!turns.is_empty(), "{path}: no Turn Python's read holds");
            }
            pb = first_paint(&pb, &rb);
            rb = first_paint(&rb, &rb);
        }
        if path.contains("window=secondary") {
            assert_eq!((ps, rs), (200, 200), "{path}: {rb}");
            let (_, whole) = get(python.address, path.split_once('?').unwrap().0).await;
            let rows = rb["secondary"].as_array().unwrap().clone();
            let (mut ours, mut theirs) = (Vec::new(), Vec::new());
            for row in rows {
                if let Some(held) = turn_in(&whole, &row["id"]) {
                    let row = row.as_object().unwrap();
                    theirs.push(Value::Object(
                        row.keys()
                            .map(|key| (key.clone(), held[key].clone()))
                            .collect(),
                    ));
                    ours.push(Value::Object(row.clone()));
                }
            }
            assert!(!ours.is_empty(), "{path}: no row Python's read holds");
            (pb, rb) = (Value::Array(theirs), Value::Array(ours));
        }
        // Python raises on a Turn view that walks an erased body (500 TypeError): there is no
        // answer to match. The core refuses it, or answers where it needs no erased row, either
        // way without a word of what was erased.
        let python_raises =
            ps == 500 && path.starts_with("/api/turns/") && [200, 422].contains(&rs);
        if (ps, &pb) != (rs, &rb) && !python_raises {
            let mut at = Vec::new();
            parts("", &pb, &rb, &mut at);
            at.truncate(30);
            differ.push(format!(
                "GET {path}\n  python {ps} native {rs}\n{}",
                at.join("\n")
            ));
        }
        let said = json!([rb]).to_string();
        assert!(
            !said.contains("SEEDPOST-a1Bx4"),
            "erased words in {path}: {said}"
        );
    }
    serving.abort();
    assert!(
        differ.is_empty(),
        "{} reads differ:\n{}",
        differ.len(),
        differ.join("\n")
    );
}
