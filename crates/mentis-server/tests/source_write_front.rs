//! `write_source` and the owner's public-web Source routes through a real front with no Python
//! behind it: a session's grant, its writes at the agent door and the owner's drafts, proposed
//! scopes and revisions are all answered by the front over the optional capability host, and
//! without the host each says the capability is unavailable. Nothing is sent upstream.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const FEED: &str = "https://orchard.example/feed.xml";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn support(name: &str) -> PathBuf {
    repo_root()
        .join("crates/mentis-server/tests/support")
        .join(name)
}

/// One request on its own connection: the status and the JSON body.
async fn http(
    front: SocketAddr,
    method: &str,
    path: &str,
    grant: Option<&str>,
    body: Option<Value>,
) -> (u16, Value) {
    let body = body.map_or_else(String::new, |body| body.to_string());
    let grant = grant.map_or(String::new(), |g| format!("X-Mentis-Worker: {g}\r\n"));
    let entity = if method == "POST" {
        format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        )
    } else {
        String::new()
    };
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {front}\r\nX-Mentis-Client: 1\r\n{grant}{entity}\
         Connection: close\r\n\r\n{body}"
    );
    let mut stream = TcpStream::connect(front).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let answer = String::from_utf8(answer).unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    let text = answer.split_once("\r\n\r\n").unwrap().1;
    (
        status,
        serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
    )
}

/// An owner's background Source run, followed to its end.
async fn run(front: SocketAddr, path: &str, body: Value) -> Value {
    let (status, started) = http(front, "POST", path, None, Some(body)).await;
    assert_eq!(status, 200, "{started}");
    let key = started["key"]
        .as_str()
        .unwrap_or_else(|| panic!("no run started: {started}"))
        .to_owned();
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let (status, got) =
            http(front, "GET", &format!("/api/sources/{key}/run"), None, None).await;
        assert_eq!(status, 200, "{got}");
        let view = got["run"].clone();
        if view["state"] != "running" {
            return view;
        }
        assert!(Instant::now() < deadline, "the run never ended: {view}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_front_writes_public_sources_with_no_python_behind_it() {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("source-write-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let root = scratch.join("brain");
    let pages = scratch.join("pages.json");
    std::fs::write(
        &pages,
        json!({FEED: "<rss version=\"2.0\"><channel><title>Orchard</title><item>\
            <title>Blossom</title><guid>tag:orchard.example,2026:1</guid>\
            <description>Early.</description></item></channel></rss>"})
        .to_string(),
    )
    .unwrap();
    let interpreter =
        std::env::var("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let seeded = Command::new(&interpreter)
        .arg(support("source_write_side.py"))
        .arg("seed")
        .arg(&root)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("MENTIS_STUB_PAGES", &pages)
        .output()
        .unwrap();
    assert!(
        seeded.status.success(),
        "{}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    let ids: Value = serde_json::from_slice(&seeded.stdout).unwrap();
    let id = |key: &str| ids[key].as_str().unwrap().to_owned();
    let dist = scratch.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    std::fs::write(
        scratch.join("brain.owner-auth.json"),
        r#"{"format":1,"mode":"trusted-local"}"#,
    )
    .unwrap();

    // This binary's one test: its settings can't race another's.
    let host = format!(
        "{interpreter} {}",
        support("source_write_host.py").display()
    );
    unsafe {
        std::env::set_var("MENTIS_RUST_WRITES", "session_grant,write_source");
        std::env::set_var("MENTIS_CAPABILITY_HOST", &host);
        std::env::set_var("PYTHONPATH", repo_root());
        std::env::set_var("PYTHONDONTWRITEBYTECODE", "1");
        std::env::set_var("PYTHONIOENCODING", "utf-8");
        std::env::set_var("MENTIS_STUB_PAGES", &pages);
    }
    // Where Python would be: it counts what reaches it and answers nothing.
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_at = upstream.local_addr().unwrap();
    let reached = Arc::new(AtomicUsize::new(0));
    let counting = reached.clone();
    let absent = tokio::spawn(async move {
        while let Ok((connection, _)) = upstream.accept().await {
            counting.fetch_add(1, Ordering::SeqCst);
            drop(connection);
        }
    });
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: root.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: upstream_at,
            dist,
            route_table: None,
            secret: "source-write-front".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["no-mars-here".into()],
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let front_at = running.address;
    let serving = tokio::spawn(running.serve());
    tokio::time::sleep(Duration::from_millis(500)).await;
    let at_start = reached.load(Ordering::SeqCst);

    // A hand-started session writes at the door, under the request a session recorded.
    let (status, session) = http(
        front_at,
        "POST",
        "/api/worker/session",
        None,
        Some(json!({"runtime": "claude", "host": "bench"})),
    )
    .await;
    assert_eq!(status, 200, "{session}");
    let grant = session["grant"].as_str().unwrap().to_owned();
    let write = async |args: Value| {
        let mut args = args;
        args["under"] = json!(id("request"));
        http(
            front_at,
            "POST",
            "/api/worker",
            Some(&grant),
            Some(json!({"op": "write_source", "args": args})),
        )
        .await
    };
    let preview = json!({"action": "preview", "connector": "rss-atom", "name": "Orchard",
        "options": {"feeds": [FEED]}, "op_key": "p"});
    let (status, seen) = write(preview.clone()).await;
    assert_eq!(status, 200, "{seen}");
    assert_eq!(seen["counts"]["new"], 1, "{seen}");
    let (status, made) = write(json!({"action": "acquire", "connector": "rss-atom",
        "draft": seen["draft"], "plan": seen["plan"], "op_key": "a"}))
    .await;
    assert_eq!(status, 200, "{made}");
    assert_eq!(made["admitted"].as_array().map(Vec::len), Some(1), "{made}");
    let (status, again) = write(preview.clone()).await;
    assert_eq!((status, &again["replayed"]), (200, &json!(true)), "{again}");
    let collection = made["collection"].as_str().unwrap().to_owned();
    let (status, planned) =
        write(json!({"action": "plan", "collection": collection, "op_key": "pl"})).await;
    assert_eq!(status, 200, "{planned}");
    assert_eq!(planned["unchanged"], 1, "{planned}");
    let (status, swept) = write(json!({"action": "sweep", "collection": collection,
        "plan": planned["plan"], "op_key": "sw"}))
    .await;
    assert_eq!(status, 200, "{swept}");

    // The owner's routes use the same steps.
    let drafted = run(
        front_at,
        "/api/sources/plan",
        json!({"draft": {"connector": "rss-atom", "name": "Owner feed",
            "options": {"feeds": [FEED]}}}),
    )
    .await;
    assert_eq!(drafted["state"], "done", "{drafted}");
    let draft = drafted["result"]["draft"].clone();
    let acquired = run(
        front_at,
        "/api/sources/sweep",
        json!({"draft": draft, "plan": drafted["result"]["plan"], "by": id("owner")}),
    )
    .await;
    assert_eq!(acquired["state"], "done", "{acquired}");
    let owned = acquired["result"]["collection"]
        .as_str()
        .unwrap()
        .to_owned();
    let scope = json!({"include": ["*"], "exclude": [],
        "options": {"since": "2026-01-01"}});
    let proposed = run(
        front_at,
        "/api/sources/plan",
        json!({"collection": owned, "scope": scope}),
    )
    .await;
    assert_eq!(proposed["state"], "done", "{proposed}");
    assert_eq!(
        proposed["result"]["scope"]["revision"], "proposed",
        "{proposed}"
    );
    let revised = run(
        front_at,
        "/api/sources/revise-scope",
        // The body the app sends: its own scope, then the preview's `confirm` echoed back.
        {
            let mut body = json!({"collection": owned, "by": id("owner"),
                "include": ["*"], "exclude": [], "options": {"since": "2026-01-01"},
                "because": "this year"});
            for (key, value) in proposed["result"]["confirm"].as_object().unwrap() {
                body[key] = value.clone();
            }
            body
        },
    )
    .await;
    assert_eq!(revised["state"], "done", "{revised}");
    let (status, recorded) = http(
        front_at,
        "POST",
        "/api/sources/revise-scope",
        None,
        Some(
            json!({"collection": owned, "by": id("owner"), "include": ["orchard*"],
            "options": {"since": null}}),
        ),
    )
    .await;
    assert_eq!(status, 200, "{recorded}");
    assert_eq!(
        recorded["scope"]["include"],
        json!(["orchard*"]),
        "{recorded}"
    );
    assert_eq!(
        recorded["scope"]["revised_by"],
        json!(id("owner")),
        "{recorded}"
    );
    let (status, refused) = http(
        front_at,
        "POST",
        "/api/sources/revise-scope",
        None,
        Some(json!({"collection": owned, "by": id("owner"), "include": ["orchard*"]})),
    )
    .await;
    assert_eq!(status, 200, "{refused}");
    assert_eq!(refused["refused"], true, "{refused}");

    // Without the optional host both doors say so, and record nothing.
    unsafe { std::env::remove_var("MENTIS_CAPABILITY_HOST") };
    let (status, unavailable) =
        write(json!({"action": "plan", "collection": collection, "op_key": "no-host"})).await;
    assert_eq!(status, 403, "{unavailable}");
    assert!(
        unavailable["error"]
            .as_str()
            .is_some_and(|why| why.contains("capability is unavailable")),
        "{unavailable}"
    );
    let planned = run(front_at, "/api/sources/plan", json!({"collection": owned})).await;
    assert_ne!(planned["state"], "done", "{planned}");
    assert!(
        planned.to_string().contains("capability is unavailable"),
        "{planned}"
    );
    let previewed = run(
        front_at,
        "/api/sources/plan",
        json!({"draft": {"connector": "web", "name": "Pages",
            "options": {"urls": ["https://e.example/"]}}}),
    )
    .await;
    assert!(
        previewed.to_string().contains("capability is unavailable"),
        "{previewed}"
    );

    assert_eq!(
        reached.load(Ordering::SeqCst),
        at_start,
        "a request was sent to Python"
    );
    serving.abort();
    absent.abort();
    drop(reader);
    let _ = std::fs::remove_dir_all(&scratch);
}
