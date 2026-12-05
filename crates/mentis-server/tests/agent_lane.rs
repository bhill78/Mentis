//! The agents' admission lane end to end, through a real front: agent operations the door forwards
//! take the agents' places in Python's hands; past them an agent is told, for sure, that nothing
//! was done; and the person's own requests are answered all the while.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use mentis_record::{Brain, BrainOpener, ReadClass, ReadScope, RecordError, RecordReader};
use mentis_server::front::{self, Config};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct NoRecord;

impl RecordReader for NoRecord {
    fn read_scope(&self, _class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
        Err(RecordError::Sqlite {
            detail: "not in these tests".into(),
        })
    }

    fn corpus_id(&self) -> &str {
        ""
    }
}

/// A Python that holds every `/api/worker` call for `hold`, and answers anything else at once.
async fn python(hold: Duration, worker_calls: Arc<AtomicUsize>) -> SocketAddr {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let calls = worker_calls.clone();
            tokio::spawn(async move {
                let mut got = Vec::new();
                let mut chunk = [0; 8192];
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => got.extend_from_slice(&chunk[..n]),
                    }
                }
                if got.starts_with(b"GET /private/grants") {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    return;
                }
                if got.starts_with(b"POST /api/worker") {
                    calls.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(hold).await;
                }
                let body = b"{\"ok\": true}";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let mut answer = head.into_bytes();
                answer.extend_from_slice(body);
                let _ = stream.write_all(&answer).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    address
}

async fn exchange(front: SocketAddr, request: String) -> String {
    let mut stream = TcpStream::connect(front).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer).await;
    String::from_utf8_lossy(&answer).into_owned()
}

fn worker_call(front: SocketAddr) -> String {
    let body = r#"{"op": "delegate", "args": {}}"#;
    format!(
        "POST /api/worker HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\n\
         X-Mentis-Worker: some-grant\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        front.port(),
        body.len()
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agents_past_their_places_are_told_nothing_was_done_and_the_person_is_answered() {
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = python(Duration::from_millis(1500), calls.clone()).await;
    let dir = std::env::temp_dir().join(format!("mentis-agent-lane-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::write(dir.join("dist/index.html"), "<index>").unwrap();
    let config = Config {
        brain: dir.clone(),
        workspace: dir.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream,
        dist: dir.join("dist"),
        route_table: None,
        secret: "s".into(),
        drain_limit: Duration::from_secs(2),
        mars: vec!["no-mars-here".into()],
        // Two agent places, a half-second wait: small numbers for a quick test.
        lanes: Some("agent=2/0.5/1".into()),
        public_origin: None,
    };
    let running = front::start_with(config, Arc::new(NoRecord)).await.unwrap();
    let front = running.address;
    tokio::spawn(running.serve());

    let agents: Vec<_> = (0..5)
        .map(|_| tokio::spawn(exchange(front, worker_call(front))))
        .collect();
    tokio::time::sleep(Duration::from_millis(200)).await;
    // The person, meanwhile: a route Python owns, answered while the agents' places are full.
    let began = Instant::now();
    let person = exchange(
        front,
        format!(
            "GET /api/server HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            front.port()
        ),
    )
    .await;
    assert!(person.starts_with("HTTP/1.1 200"), "{person}");
    assert!(
        began.elapsed() < Duration::from_millis(500),
        "{:?}",
        began.elapsed()
    );

    let mut answered = 0;
    let mut busy = 0;
    for agent in agents {
        let said = agent.await.unwrap();
        if said.starts_with("HTTP/1.1 200") {
            answered += 1;
        } else {
            assert!(said.starts_with("HTTP/1.1 503"), "{said}");
            assert!(said.contains("Retry-After: 2"), "{said}");
            assert!(
                said.contains("too many agent operations") && said.contains("nothing was done"),
                "{said}"
            );
            busy += 1;
        }
    }
    assert_eq!((answered, busy), (2, 3));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "Python saw only the admitted two"
    );
}

/// `docs/rust/PY-RETIREMENT.md`: with Python attached, a retired reason at the agent door met once
/// the op is one this door answers (here `orient`, a read) is answered here, terminally and with
/// nothing done, and Python hears nothing of it. This front names no write family, so a retired
/// reason met before the op is read (`content type`, `json`) could be an op Python still answers,
/// and goes to Python as before (coordinator, 12-04 09:00); so does a reason that is not retired
/// (an op no native family claims: `op`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retired_reason_is_answered_here_with_python_attached_and_a_kept_one_still_forwards() {
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = python(Duration::ZERO, calls.clone()).await;
    let dir = std::env::temp_dir().join(format!("mentis-agent-retired-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::write(dir.join("dist/index.html"), "<index>").unwrap();
    let config = Config {
        brain: dir.clone(),
        workspace: dir.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream,
        dist: dir.join("dist"),
        route_table: None,
        secret: "s".into(),
        drain_limit: Duration::from_secs(2),
        mars: vec!["no-mars-here".into()],
        lanes: None,
        public_origin: None,
    };
    let running = front::start_with(config, Arc::new(NoRecord)).await.unwrap();
    let front = running.address;
    tokio::spawn(running.serve());
    let call = |content_type: &str, body: &str| {
        format!(
            "POST /api/worker HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: {content_type}\r\n\
             X-Mentis-Worker: some-grant\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            front.port(),
            body.len()
        )
    };

    for (content_type, body, reason) in [(
        "application/json",
        r#"{"op": "orient", "args": []}"#,
        "args",
    )] {
        let said = exchange(front, call(content_type, body)).await;
        assert!(said.starts_with("HTTP/1.1 422 "), "{reason}: {said}");
        assert!(
            said.contains("\"kind\": \"UnsupportedShape\""),
            "{reason}: {said}"
        );
        assert!(
            said.contains(&format!("\"reason\": \"{reason}\"")),
            "{reason}: {said}"
        );
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "Python heard none of the retired reasons"
    );

    // A Host this front does not answer is its own security refusal, not Python compatibility.
    let body = r#"{"op": "delegate", "args": {}}"#;
    let said = exchange(
        front,
        format!(
            "POST /api/worker HTTP/1.1\r\nHost: evil.example\r\nContent-Type: application/json\r\n\
             X-Mentis-Worker: some-grant\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    )
    .await;
    assert!(
        said.starts_with("HTTP/1.1 421 Misdirected Request"),
        "{said}"
    );
    assert!(said.contains("\"kind\": \"PermissionError\""), "{said}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "the refused Host never reached Python"
    );

    // Before the op is read, with a family not named here: Python's, as before.
    for (n, (content_type, body)) in [
        ("text/plain", r#"{"op": "delegate", "args": {}}"#),
        ("application/json", "{not json"),
    ]
    .into_iter()
    .enumerate()
    {
        let said = exchange(front, call(content_type, body)).await;
        assert!(
            said.starts_with("HTTP/1.1 200"),
            "{content_type} {body}: {said}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), n + 1, "{content_type} {body}");
    }

    let said = exchange(
        front,
        call("application/json", r#"{"op": "delegate", "args": {}}"#),
    )
    .await;
    assert!(said.starts_with("HTTP/1.1 200"), "{said}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "`op` is not retired: Python answers it"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// The reference server's failure at batch B (coordinator, 12-04 09:00): with Python attached and
/// no write family, dispatcher or MARS enabled here, a retired route's case this front does not
/// answer -- a post that asks an agent, `/api/capacity` without MARS -- still reaches Python, as it
/// did before the retirement. A record-only read whose handler is retired still ends here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retired_route_whose_family_is_not_enabled_here_still_reaches_python() {
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = python(Duration::ZERO, calls.clone()).await;
    let dir = std::env::temp_dir().join(format!("mentis-retired-gated-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::write(dir.join("dist/index.html"), "<index>").unwrap();
    // The owner's own post: trusted-local, as `agent_post_front` runs it.
    let credential = dir.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        dir.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let config = Config {
        brain: dir.clone(),
        workspace: dir.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream,
        dist: dir.join("dist"),
        route_table: None,
        secret: "s".into(),
        drain_limit: Duration::from_secs(2),
        mars: Vec::new(),
        lanes: None,
        public_origin: None,
    };
    let running = front::start_with(config, Arc::new(NoRecord)).await.unwrap();
    let front = running.address;
    tokio::spawn(running.serve());
    let port = front.port();

    // Ask an agent, as npaccept's needs-you/form/activity cases do.
    let body = r#"{"action": "ask-participant", "text": "hello", "parts": [{"type": "text", "text": "hello"}]}"#;
    let said = exchange(
        front,
        format!(
            "POST /api/conversations/c-1/turns HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             Content-Type: application/json\r\nX-Mentis-Client: 1\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        ),
    )
    .await;
    assert!(said.starts_with("HTTP/1.1 200"), "{said}");
    assert!(
        said.ends_with("{\"ok\": true}"),
        "Python answered the post: {said}"
    );

    let get = |target: &str| {
        format!(
            "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Mentis-Client: 1\r\n\
             Connection: close\r\n\r\n"
        )
    };
    let said = exchange(front, get("/api/capacity")).await;
    assert!(said.starts_with("HTTP/1.1 200"), "{said}");
    assert!(
        said.ends_with("{\"ok\": true}"),
        "Python answered capacity: {said}"
    );

    // The pulse's handler needs nothing enabled: its retirement holds here.
    let said = exchange(front, get("/api/pulse?since=1%ff")).await;
    assert!(said.starts_with("HTTP/1.1 422 "), "{said}");
    assert!(said.contains("UnsupportedShape"), "{said}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "no agent-door call in this test"
    );
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_file(credential);
}

/// THE R2 BLOCKER (coordinator, 12-05 00:25): round 2 retired Python's handler for routes whose
/// native handler can still decline a case on a real record (production's front.log forwards
/// `work`, `references` and `api-conversations` cases; on the preview Brain every Brain-wide
/// `/api/work` ended "This request shape is not supported"). With Python attached, a case such a
/// route declines reaches Python again; it is never a terminal "not supported" answer. Each route
/// is asked a query only Python reads (`%ff`), which every one of these handlers declines.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_case_a_kept_route_declines_reaches_python_and_is_never_called_unsupported() {
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = python(Duration::ZERO, calls.clone()).await;
    let dir = std::env::temp_dir().join(format!("mentis-kept-routes-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::write(dir.join("dist/index.html"), "<index>").unwrap();
    let credential = dir.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        dir.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let config = Config {
        brain: dir.clone(),
        workspace: dir.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream,
        dist: dir.join("dist"),
        route_table: None,
        secret: "s".into(),
        drain_limit: Duration::from_secs(2),
        mars: Vec::new(),
        lanes: None,
        public_origin: None,
    };
    let running = front::start_with(config, Arc::new(NoRecord)).await.unwrap();
    let front = running.address;
    tokio::spawn(running.serve());
    let port = front.port();
    let get = |target: &str| {
        format!(
            "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Mentis-Client: 1\r\n\
             Connection: close\r\n\r\n"
        )
    };
    for path in [
        "/fluid/api/posts",
        "/api/artifacts/sha256/ab",
        "/api/execution",
        "/fluid/api/magnets/m-1/collection",
        "/fluid/api/magnets/m-1/perspectives",
        "/fluid/api/magnets/m-1/perspectives/p-1",
        "/fluid/api/magnets/m-1/perspectives/p-1/history",
        "/fluid/api/magnets/m-1/perspectives/p-1/intents/i-1",
        "/api/references",
        "/api/conversations",
        "/fluid/api/needs-you/brain",
        "/fluid/api/needs-you/about",
        "/fluid/api/runs",
        "/api/work",
        "/api/who/ent-1",
    ] {
        let said = exchange(front, get(&format!("{path}?x=%ff"))).await;
        assert!(!said.contains("UnsupportedShape"), "{path}: {said}");
        assert!(!said.starts_with("HTTP/1.1 422 "), "{path}: {said}");
    }
    // Two of production's forwards are Python's answer (the Work read's need a readable record:
    // `the_work_read_s_declines_on_a_real_record_reach_python`).
    for path in ["/api/references?x=%ff", "/api/conversations?x=%ff"] {
        let said = exchange(front, get(path)).await;
        assert!(said.starts_with("HTTP/1.1 200"), "{path}: {said}");
        assert!(said.ends_with("{\"ok\": true}"), "Python answered {path}: {said}");
    }
    // A read retired with nothing left to decline still ends here.
    let said = exchange(front, get("/api/pulse?since=1%ff")).await;
    assert!(said.starts_with("HTTP/1.1 422 "), "{said}");
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_file(credential);
}

/// The same on a readable record (a Brain made as `mentis brain create` makes it): the Work read's
/// declines -- another viewer, a limit Python refuses -- are cases this front reads the record for
/// and leaves to Python. With Python attached Python answers them (on the preview Brain every
/// Brain-wide `/api/work` declined this way ended 422). A read retired with nothing to decline
/// (`/api/presentation`) is still answered here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_work_read_s_declines_on_a_real_record_reach_python() {
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = python(Duration::ZERO, calls.clone()).await;
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("kept-routes-brain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::write(dir.join("dist/index.html"), "<index>").unwrap();
    let root = dir.join("brain");
    Brain::create(&root).unwrap();
    mentis_install::initialize_new_brain(&root).unwrap();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        r#"{"format":1,"install":"native","mode":"trusted-local","sessions":[]}"#,
    )
    .unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let brain = front::brain::key(&root, &*reader).unwrap().unwrap();
    let config = Config {
        brain: root.clone(),
        workspace: root.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream,
        dist: dir.join("dist"),
        route_table: None,
        secret: "s".into(),
        drain_limit: Duration::from_secs(2),
        mars: Vec::new(),
        lanes: None,
        public_origin: None,
    };
    let running = front::start_with(config, reader).await.unwrap();
    let front = running.address;
    tokio::spawn(running.serve());
    let port = front.port();
    let get = |target: &str| {
        format!(
            "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Mentis-Client: 1\r\n\
             X-Mentis-Brain: {brain}\r\nConnection: close\r\n\r\n"
        )
    };
    // The owner's own read is never called unsupported (here or by Python, as the model stands).
    let said = exchange(front, get("/api/work")).await;
    assert!(!said.contains("UnsupportedShape"), "{said}");
    for target in ["/api/work?viewer=someone-else", "/api/work?limit=-1"] {
        let said = exchange(front, get(target)).await;
        assert!(!said.contains("UnsupportedShape"), "{target}: {said}");
        assert!(said.starts_with("HTTP/1.1 200"), "{target}: {said}");
        assert!(said.ends_with("{\"ok\": true}"), "Python answered {target}: {said}");
    }
    let said = exchange(front, get("/api/presentation")).await;
    assert!(said.starts_with("HTTP/1.1 200"), "{said}");
    assert!(!said.ends_with("{\"ok\": true}"), "answered here: {said}");
    let _ = std::fs::remove_dir_all(&dir);
}
