//! `delegate` naming a runtime, or to a Participant with a declared default runtime, through a
//! real front whose MARS is a real process, with nothing of Python behind it: the door's first job
//! asks for the catalogues (`turns::NEEDS_OFFERS`, a signal that writes nothing and never leaves
//! the door), the front reads them from MARS (`mars.offers()`, again for each delegation), and the
//! second job judges the runtime against them -- recorded as named, refused where it lacks what
//! the work requires, warned where MARS says it can't take work; a declared default binds only
//! while MARS says it can take the work. Nothing is sent upstream. (Every answer's parity with Python's door, over many more cases:
//! `tests/delegate_runtime.rs`.)

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> PathBuf {
    std::env::var_os("MENTIS_PARITY_PYTHON")
        .map(PathBuf::from)
        .expect("MENTIS_PARITY_PYTHON names the oracle")
}

fn dist() -> PathBuf {
    if let Some(dist) = std::env::var_os("MENTIS_FLUID_DIST") {
        return PathBuf::from(dist);
    }
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"))
        .join("py-b8e324c")
        .join("apps")
        .join("fluid-web")
        .join("dist")
}

fn run_python(args: &[&std::ffi::OsStr]) -> Vec<u8> {
    let done = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("MENTIS_FLUID_DIST", dist())
        .args(args)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    done.stdout
}

/// One request on its own connection: the status and the JSON body.
async fn http(front: SocketAddr, path: &str, grant: Option<&str>, body: Value) -> (u16, Value) {
    let body = body.to_string();
    let grant = grant.map_or(String::new(), |g| format!("X-Mentis-Worker: {g}\r\n"));
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {front}\r\nX-Mentis-Client: 1\r\n{grant}\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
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

/// The detail of the act `id` (the `work-delegated` act a delegation answers with).
fn detail(reader: &dyn RecordReader, id: &str) -> Option<Value> {
    let mut scope = reader.read_scope(ReadClass::Foreground).ok()?;
    let mut got = None;
    scope
        .query(
            "SELECT detail FROM operational WHERE id = ?1",
            &[Param::Text(id)],
            &mut |row| {
                got = row
                    .value(0)?
                    .text()
                    .and_then(|t| serde_json::from_str(t).ok());
                Ok(Flow::Stop)
            },
        )
        .ok()?;
    got
}

fn backend(id: &str, extra: Value) -> Value {
    let mut b = json!({"id": id, "available": true, "authenticated": true,
                       "supports": {"mcp": ["stdio"]}, "capabilities": ["invoke_headless"]});
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delegation_naming_a_runtime_is_judged_against_mars_with_no_python_behind_the_front() {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("delegate-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let root = scratch.join("brain");
    run_python(&[
        "-c".as_ref(),
        "import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()"
            .as_ref(),
        root.as_os_str(),
    ]);
    let script = repo_root().join("crates/mentis-server/tests/support/turns_side.py");
    let ids: Value = serde_json::from_slice(&run_python(&[
        script.as_os_str(),
        "seed".as_ref(),
        root.as_os_str(),
    ]))
    .unwrap();
    let id = |k: &str| ids[k].as_str().unwrap().to_owned();
    // The default Participant a first `claude` session on `bench` binds, as Python creates it,
    // in the Conversation the work is in; and the reviewer's declared default runtime, codex.
    run_python(&[
        "-c".as_ref(),
        "import sys\nfrom mentis.api import open_corpus\nfrom mentis import worker, session_identity\n\
         corpus = open_corpus(sys.argv[1])\ncv = worker.Surface(sys.argv[1], corpus=corpus).cv\n\
         pid = session_identity.resolve(cv, runtime='claude', host='bench', participant=None)\n\
         cv.join(pid, sys.argv[2], attributed_to=sys.argv[3])\n\
         cv.declare_runtime_default(sys.argv[4], 'codex', by=sys.argv[3])\ncorpus.close()"
            .as_ref(),
        root.as_os_str(),
        id("c1").as_ref(),
        id("owner").as_ref(),
        id("reviewer").as_ref(),
    ]);
    std::fs::write(
        scratch.join("brain.owner-auth.json"),
        r#"{"format":1,"mode":"trusted-local"}"#,
    )
    .unwrap();
    // claude lacks the UI build; codex has it, and is signed out for the last calls (MARS is
    // asked again for each delegation that names a runtime).
    let catalogue = scratch.join("catalogue.json");
    let write_catalogue = |codex: Value| {
        std::fs::write(
            &catalogue,
            json!({"backends": [
                backend("claude", json!({"lacks": {"build_ui": "no UI toolchain on this host"}})),
                backend("codex", codex)],
                "capacity": {}})
            .to_string(),
        )
        .unwrap();
    };
    write_catalogue(json!({"capabilities": ["invoke_headless", "build_ui"]}));

    // This binary's one test: its settings can't race another's.
    unsafe {
        std::env::set_var("MENTIS_RUST_WRITES", "session_grant,record_request,delegation");
        std::env::set_var("MENTIS_DISPATCH", "rust");
        std::env::set_var("MENTIS_STAND_IN_CATALOGUE", &catalogue);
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
            dist: dist(),
            route_table: None,
            secret: "delegate-front".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec![
                python().to_string_lossy().into_owned(),
                repo_root()
                    .join("tests/fakes/mars_catalogue_stand_in.py")
                    .to_string_lossy()
                    .into_owned(),
            ],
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

    // A hand-started session records its request, then hands pieces of it on.
    let (status, session) = http(
        front_at,
        "/api/worker/session",
        None,
        json!({"runtime": "claude", "host": "bench"}),
    )
    .await;
    assert_eq!(status, 200, "{session}");
    let grant = session["grant"].as_str().unwrap().to_owned();
    let call = async |op: &str, args: Value| {
        http(front_at, "/api/worker", Some(&grant), json!({"op": op, "args": args})).await
    };
    let (status, recorded) = call(
        "record_request",
        json!({"conversation": id("c1"), "text": "Build the settings page", "op_key": "rq"}),
    )
    .await;
    assert_eq!(status, 200, "{recorded}");
    let under = recorded["expectation"].as_str().unwrap().to_owned();
    let delegate = async |key: &str, extra: Value| {
        let mut args = json!({"participant": id("builder"), "work": "a piece of the page",
                              "under": under, "op_key": key});
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        call("delegate", args).await
    };

    // Named and able: recorded as named, with its basis.
    let (status, named) = delegate("named", json!({"runtime": "codex",
        "requires": ["build_ui"]}))
    .await;
    assert_eq!(status, 200, "{named}");
    assert!(named["expectation"].is_string(), "{named}");
    let act = detail(reader.as_ref(), named["delegation"].as_str().unwrap())
        .expect("the delegation is recorded");
    assert_eq!(act["constraints"]["runtime"], "codex", "{act}");
    assert_eq!(act["constraints"]["field_sources"]["runtime"], "named", "{act}");

    // Named but lacking what the work requires: refused before anything is written, in the
    // words MARS's catalogue gives.
    let (status, lacking) = delegate("lacking", json!({"runtime": "claude",
        "requires": ["build_ui"]}))
    .await;
    assert_eq!(status, 403, "{lacking}");
    assert_eq!(lacking["kind"], "PermissionError", "{lacking}");
    assert!(
        lacking.to_string().contains("no UI toolchain on this host"),
        "{lacking}"
    );
    assert!(lacking["expectation"].is_null(), "{lacking}");

    // Named and signed out, as MARS now reports it, or not listed at all: a preference, so
    // warned in MARS's words and still recorded.
    write_catalogue(json!({"available": false, "reason": "signed out of its account"}));
    for (key, runtime, words) in [
        ("down", "codex", "codex is not available: signed out of its account"),
        ("ghost", "ghost", "ghost is not a runtime MARS lists"),
    ] {
        let (status, warned) = delegate(key, json!({"runtime": runtime})).await;
        assert_eq!(status, 200, "{warned}");
        assert!(
            warned["warnings"]
                .as_array()
                .is_some_and(|w| w.iter().any(|w| w.as_str().is_some_and(|w| w.contains(words)))),
            "{key}: {warned}"
        );
        assert!(warned["expectation"].is_string(), "{warned}");
    }

    // The reviewer's declared default (codex), nothing named: it binds while MARS says codex can
    // take the work, and gives way (nothing recorded of a runtime) while it can't.
    for (key, codex, binds) in [
        ("default-down", json!({"available": false, "reason": "signed out"}), false),
        ("default-up", json!({"capabilities": ["invoke_headless", "build_ui"]}), true),
    ] {
        write_catalogue(codex);
        let (status, handed) = delegate(key, json!({"participant": id("reviewer")})).await;
        assert_eq!(status, 200, "{handed}");
        let act = detail(reader.as_ref(), handed["delegation"].as_str().unwrap())
            .expect("the delegation is recorded");
        if binds {
            assert_eq!(act["constraints"]["runtime"], "codex", "{key}: {act}");
            assert_eq!(
                act["constraints"]["field_sources"]["runtime"], "participant-default",
                "{key}: {act}"
            );
        } else {
            assert!(act["constraints"].is_null(), "{key}: {act}");
        }
    }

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
