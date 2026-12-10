//! Execution nodes, increment 1 (`C:\Work\evidence\rust-first-2026-11-28\DEPLOYMENT-TOPOLOGIES.md`):
//! a node dials the front's `POST /api/node/link` with a node token it got by pairing, and runs
//! dispatched to it through the relay reach its MARS.
//!
//! The node here is the real node side (`mars::node::serve`) in this process, and its MARS is
//! `tests/fakes/mars_node_stand_in.py` (the relay tests' scripted ACP agent, which also answers
//! `_mars/capacity`), run by the oracle's interpreter. The relay client is a harness speaking ACP
//! the way Python's `MarsExecution` does: remote dispatch from Python is M4's.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use mentis_ops::overlay::ActiveExecution;
use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, Writer, WriterConfig};
use mentis_record::{ReadClass, ReadScope, RecordError, RecordReader};
use mentis_server::front::{self, Config, Running, Shared};
use mentis_server::mars::auth;
use mentis_server::mars::control::Control;
use mentis_server::mars::coordinator;
use mentis_server::mars::drain::{Admission, Drain};
use mentis_server::mars::durable::DurableStart;
use mentis_server::mars::evidence::{Boundary, EndIdentity};
use mentis_server::mars::links::{self, Links};
use mentis_server::mars::node::{self, NodeConfig, Stopped};
use mentis_server::mars::policy::NativeStartPolicy;
use mentis_server::mars::selection::{self, Request};
use mentis_server::mars::{
    Cancellation, DeliveryState, LOCAL, Mars, NativeErrorKind, NativeOpen, NativeOutcome,
    NodeOffer, PermissionDecision, Placement, PromptSpec, RunSpec,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::watch;

const SECRET: &str = "the-node-secret";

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

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> PathBuf {
    if let Some(named) = std::env::var_os("MENTIS_PARITY_PYTHON") {
        return PathBuf::from(named);
    }
    let venv = PathBuf::from(
        std::env::var("MENTIS_R1_FIXTURES").expect("MENTIS_PARITY_PYTHON or MENTIS_R1_FIXTURES"),
    )
    .join("venv");
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    }
}

fn fake(name: &str) -> Vec<String> {
    vec![
        python().to_string_lossy().into_owned(),
        repo_root()
            .join("tests")
            .join("fakes")
            .join(name)
            .to_string_lossy()
            .into_owned(),
    ]
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mentis-nodes-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::write(dir.join("dist/index.html"), "<index>").unwrap();
    dir
}

struct Up {
    address: SocketAddr,
    shared: Arc<Shared>,
    dir: PathBuf,
    _serving: tokio::task::JoinHandle<()>,
}

impl Up {
    fn mars(&self) -> &Arc<Mars> {
        self.shared.mars()
    }

    fn origin(&self) -> String {
        format!("http://{}", self.address)
    }

    fn links(&self) -> Links {
        Links::new(self.dir.join("brain.owner-auth.json"))
    }
}

/// A front with its local MARS the relay tests' fake, and node links on (`links`) or off.
async fn up(name: &str, links: bool) -> Up {
    let dir = scratch(name);
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        r#"{"format": 1, "install": "t", "mode": "trusted-local", "sessions": []}"#,
    )
    .unwrap();
    let config = Config {
        brain: dir.join("brain"),
        workspace: dir.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream: "127.0.0.1:9".parse().unwrap(),
        dist: dir.join("dist"),
        route_table: None,
        secret: SECRET.into(),
        drain_limit: Duration::from_secs(2),
        mars: fake("mars_acp_agent.py"),
        lanes: None,
        public_origin: None,
    };
    let running: Running = match front::start_with(config, Arc::new(NoRecord)).await {
        Ok(running) => running,
        Err(front::Refused(why)) => panic!("{why}"),
    };
    if links {
        running
            .shared
            .mars()
            .enable_links(Links::new(dir.join("brain.owner-auth.json")));
    }
    Up {
        address: running.address,
        shared: running.shared.clone(),
        dir,
        _serving: tokio::spawn(running.serve()),
    }
}

/// A paired node's token, through the real `node join` over HTTP.
async fn paired(front: &Up) -> (String, String) {
    let (id, secret) = front.links().pair("test-node").unwrap();
    let file = front.dir.join("node-token.json");
    let said = node::join(&links::join_code(&front.origin(), &secret), &file)
        .await
        .unwrap();
    assert_eq!(said["node"], id);
    (id, node::read_token(&file).unwrap())
}

/// The node side, serving until told or refused, with short redial waits.
fn node_side(
    front: &Up,
    token: &str,
    first: Duration,
) -> (watch::Sender<bool>, tokio::task::JoinHandle<Stopped>) {
    node_side_with(front, token, first, None)
}

/// [`node_side`] taking bounded jobs as `jobs` says (`--job-root` and the other `--job-` flags).
fn node_side_with(
    front: &Up,
    token: &str,
    first: Duration,
    jobs: Option<mentis_server::mars::node_jobs::JobsConfig>,
) -> (watch::Sender<bool>, tokio::task::JoinHandle<Stopped>) {
    let config = NodeConfig {
        server: front.origin(),
        token: token.to_owned(),
        mars: fake("mars_node_stand_in.py"),
        workspaces: vec!["/srv/work".into()],
        capabilities: Vec::new(),
        jobs,
        binaries_root: None,
        external_root: None,
        first_redial: first,
        most_redial: first * 4,
        attempts: Default::default(),
        dial_timeout: Duration::from_secs(10),
        dialled_at: Default::default(),
    };
    let (stop, stopped) = watch::channel(false);
    (stop, tokio::spawn(node::serve(config, stopped)))
}

async fn eventually(what: &str, check: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !check() {
        assert!(Instant::now() < until, "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

struct Client {
    lines: BufReader<OwnedReadHalf>,
    write: OwnedWriteHalf,
}

impl Client {
    async fn open(address: SocketAddr) -> Client {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let head = format!(
            "POST /private/mars HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Mentis-Boot-Secret: {SECRET}\r\n\
             Upgrade: mentis-acp\r\nConnection: Upgrade\r\nContent-Length: 0\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        let mut got = Vec::new();
        let mut byte = [0u8; 1];
        while !got.ends_with(b"\r\n\r\n") {
            assert_ne!(stream.read(&mut byte).await.unwrap(), 0);
            got.push(byte[0]);
        }
        assert!(String::from_utf8_lossy(&got).contains(" 101 "));
        let (read, write) = stream.into_split();
        let mut client = Client {
            lines: BufReader::new(read),
            write,
        };
        let init = client
            .ask(1, "initialize", json!({"protocolVersion": 1}))
            .await;
        assert!(init.get("result").is_some(), "{init}");
        client
    }

    async fn send(&mut self, message: Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.write.write_all(line.as_bytes()).await.unwrap();
    }

    async fn next(&mut self) -> Option<Value> {
        let mut line = String::new();
        match tokio::time::timeout(Duration::from_secs(20), self.lines.read_line(&mut line)).await {
            Ok(Ok(0)) | Ok(Err(_)) => None,
            Ok(Ok(_)) => Some(serde_json::from_str(&line).unwrap()),
            Err(_) => panic!("nothing came within 20 s"),
        }
    }

    async fn until(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let message = self.next().await.expect("the relay is still open");
            if wanted(&message) {
                return message;
            }
        }
    }

    async fn ask(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        self.until(|m| m.get("id") == Some(&json!(id)) && m.get("method").is_none())
            .await
    }

    /// A run on node `node`: `session/new` naming it, then a `slow` prompt (id `prompt`) that runs
    /// until cancelled. The session's id.
    async fn slow_run_on(&mut self, node: &str, instance: &str, prompt: u64) -> String {
        let opened = self
            .ask(
                prompt - 1,
                "session/new",
                json!({"cwd": "/srv/work", "mcpServers": [],
                       "_meta": {"mentis/instance": instance, "mentis/node": node}}),
            )
            .await;
        let session = opened["result"]["sessionId"]
            .as_str()
            .unwrap_or_else(|| panic!("{opened}"))
            .to_owned();
        self.send(
            json!({"jsonrpc": "2.0", "id": prompt, "method": "session/prompt",
                         "params": {"sessionId": session,
                                    "prompt": [{"type": "text", "text": "slow"}]}}),
        )
        .await;
        let update = self
            .until(|m| m.get("method") == Some(&json!("session/update")))
            .await;
        assert_eq!(update["params"]["sessionId"], json!(session));
        assert_eq!(update["params"]["update"]["content"]["text"], "waiting");
        session
    }
}

/// An unauthenticated link, a wrong token and a node link where links are off are all refused
/// before `101`, and nothing is linked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_without_a_live_node_token_is_refused() {
    let front = up("refused", true).await;
    let (_stop, side) = node_side(&front, "not-a-token", Duration::from_millis(20));
    match tokio::time::timeout(Duration::from_secs(20), side)
        .await
        .unwrap()
        .unwrap()
    {
        Stopped::Refused(status, why) => {
            assert_eq!(status, 401);
            assert!(why.contains("no live node token"), "{why}");
        }
        other => panic!("{other:?}"),
    }
    // No Authorization at all.
    let mut stream = TcpStream::connect(front.address).await.unwrap();
    stream
        .write_all(
            b"POST /api/node/link HTTP/1.1\r\nHost: x\r\nUpgrade: mentis-acp\r\n\
              Connection: Upgrade\r\nContent-Length: 0\r\n\r\n",
        )
        .await
        .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
    // An owner session's token is no node token.
    assert!(front.links().admit("owner-session-token").is_none());
    assert!(front.mars().linked().is_empty());

    // Links off (the default): the path is not taken as a link at all.
    let off = up("off", false).await;
    let mut stream = TcpStream::connect(off.address).await.unwrap();
    stream
        .write_all(
            b"POST /api/node/link HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer x\r\n\
              Upgrade: mentis-acp\r\nConnection: Upgrade\r\nContent-Length: 0\r\n\r\n",
        )
        .await
        .unwrap();
    let mut answer = String::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), stream.read_to_string(&mut answer)).await;
    assert!(!answer.contains(" 101 "), "{answer}");
    assert!(off.mars().node_links().is_none());
}

/// Pairing, a run dispatched to the node through the relay, its capacity tagged with the node, and
/// a cancel from the server reaching the node's MARS.
/// A bounded job on a paired node (`docs/node-jobs.md`): the node, not the server, places it in a
/// slot workspace under its own job root, with the checkout first; refuses what it may not run;
/// and says where it ran. A node started without `--job-root` refuses every job itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_on_a_paired_node_is_placed_by_the_node_and_said_back() {
    let front = up("job", true).await;
    let (id, token) = paired(&front).await;
    let root = front.dir.join("node-jobs");
    let jobs = mentis_server::mars::node_jobs::JobsConfig {
        root: root.clone(),
        slots: 2,
        cpus: 4,
        memory_mb: 8192,
        disk_floor_gb: 0,
        repos: [("mentis".to_owned(), "https://example.invalid/mentis.git".to_owned())].into(),
        env: Default::default(),
    };
    let (stop, side) = node_side_with(&front, &token, Duration::from_millis(50), Some(jobs));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;
    eventually("its hello declares its jobs, and no path", || {
        mars.remote(&id).and_then(|link| link.facts()).is_some_and(|facts| {
            facts["jobs"]["slots"] == 2
                && facts["jobs"]["repos"] == json!(["mentis"])
                && !facts.to_string().contains("node-jobs")
        })
    })
    .await;
    let asked = |id: &str, repo: &str, cwd: &str| {
        json!({
            "jobId": id,
            "steps": [{"name": "test", "argv": ["cargo", "test"], "cwd": cwd}],
            "env": {"RUSTFLAGS": "-Dwarnings"},
            "limits": {"wallClockSeconds": 60},
            "_meta": {"mentis/job": {"workspace": {"repo": repo, "commit": "551f5be8"},
                                     "artifacts": ["Cargo.toml"]}},
        })
    };
    let done = mars
        .ask_job(&id, asked("opr-job1", "mentis", "crates"), Duration::from_secs(30))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done["outcome"], "succeeded", "{done}");
    let names: Vec<&str> = done["steps"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["workspace: clone", "workspace: fetch", "workspace: commit reachable", "workspace: checkout", "workspace: clean", "test"]);
    let handed: Value = serde_json::from_str(done["steps"][5]["stdout"]["tail"].as_str().unwrap()).unwrap();
    let ws = root.join("slot-0").join("ws").join("mentis");
    assert_eq!(handed["cwd"], json!(ws.join("crates").display().to_string()));
    let env: Vec<&str> = handed["env"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(env.contains(&"CARGO_TARGET_DIR") && env.contains(&"RUSTFLAGS"), "{env:?}");
    assert_eq!(handed["logFile"], json!(root.join("logs").join("opr-job1.log").display().to_string()));
    assert_eq!(done["node"]["slot"], 0);
    assert_eq!(done["node"]["artifacts"][0]["missing"], "not found", "nothing really ran: {done}");

    // What the node may not run is refused by the node, and never reaches its MARS.
    let refused = mars
        .ask_job(&id, asked("opr-job2", "secrets", "."), Duration::from_secs(30))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(refused["data"]["mentis/job"], "unplaceable", "{refused}");
    let outside = mars
        .ask_job(&id, asked("opr-job3", "mentis", "../.."), Duration::from_secs(30))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(outside["data"]["mentis/job"], "invalid", "{outside}");
    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
    eventually("the link ends with the node", || mars.linked().is_empty()).await;

    // The same node without --job-root takes none.
    let (stop, side) = node_side(&front, &token, Duration::from_millis(50));
    eventually("the node links again", || mars.linked() == [id.clone()]).await;
    let none = mars
        .ask_job(&id, asked("opr-job4", "mentis", "."), Duration::from_secs(30))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(none["data"]["mentis/job"], "unplaceable", "{none}");
    assert!(none["message"].as_str().unwrap().contains("--job-root"), "{none}");
    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_nodes_external_activity_rides_its_hello_and_carries_no_path() {
    let front = up("external", true).await;
    let (id, token) = paired(&front).await;
    // The machine's exports, as `mentis-server external-export` writes them.
    let root = front.dir.join("external-exports");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("lanes-v1.json"),
        json!({"format":1,"schema":"lane-index-v1","producer":"mentis_export_v1","records":[
            {"id":"coord","branch":null,"head":"de6a506453b242c14a031301a6b5eb68e5b3e64e",
             "detached":true,"moved_at":1796522974,"last_action":"checkout"}]})
        .to_string(),
    )
    .unwrap();
    let mut config = NodeConfig {
        server: front.origin(),
        token: token.clone(),
        mars: fake("mars_node_stand_in.py"),
        workspaces: vec!["/srv/work".into()],
        capabilities: Vec::new(),
        jobs: None,
        binaries_root: None,
        external_root: Some(root.clone()),
        first_redial: Duration::from_millis(50),
        most_redial: Duration::from_millis(200),
        attempts: Default::default(),
        dial_timeout: Duration::from_secs(10),
        dialled_at: Default::default(),
    };
    let (stop, stopped) = watch::channel(false);
    let side = tokio::spawn(node::serve(config.clone(), stopped));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;
    eventually("its hello carries its lanes, held whole and validated", || {
        mars.remote(&id).and_then(|link| link.facts()).is_some_and(|facts| {
            let lanes = &facts["external"]["sources"][0];
            lanes["source_id"] == "lanes"
                && lanes["state"] == "ready"
                && lanes["records"][0]["id"] == "coord"
                && facts["external"]["sources"][1]["state"] == "unavailable"
                && facts["received_at"].is_number()
        })
    })
    .await;
    let facts = mars.remote(&id).and_then(|link| link.facts()).unwrap();
    assert!(!facts.to_string().contains("external-exports"), "no path of the node in its facts");
    let row = json!({"node": id, "machine": facts["label"], "linked": true,
        "received_at": facts["received_at"], "external": facts["external"]});
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let view = mentis_server::handlers::ops_board::external_view(Some(&[row]), now);
    assert_eq!(view["machines"][0]["state"], "reported");
    assert_eq!(view["machines"][0]["freshness"], "fresh");
    assert_eq!(view["sources"][0]["report"]["records"][0]["head"], "de6a506453b242c14a031301a6b5eb68e5b3e64e");
    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
    eventually("the link ends with the node", || mars.linked().is_empty()).await;

    // Without --external-root the hello says none is configured: null, not an empty report.
    config.external_root = None;
    let (stop, stopped) = watch::channel(false);
    let side = tokio::spawn(node::serve(config, stopped));
    eventually("the node links again, saying it has no external root", || {
        mars.remote(&id)
            .and_then(|link| link.facts())
            .is_some_and(|facts| facts.get("external") == Some(&Value::Null))
    })
    .await;
    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_on_a_paired_node_is_relayed_and_its_cancel_reaches_the_node() {
    let front = up("run", true).await;
    let (id, token) = paired(&front).await;
    assert!(front.links().redeem("0".repeat(64).as_str()).is_err());
    let (stop, side) = node_side(&front, &token, Duration::from_millis(50));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;
    eventually("its hello is held", || {
        mars.remote(&id)
            .and_then(|link| link.facts())
            .is_some_and(|facts| facts["workspaces"] == json!(["/srv/work"]))
    })
    .await;

    let mut client = Client::open(front.address).await;
    let capacity = client
        .ask(5, "_mars/capacity", json!({"mentis/node": id}))
        .await;
    assert_eq!(
        capacity["result"]["capacity"]["mentis-test"]["node"],
        json!(id),
        "{capacity}"
    );
    let asked = mars
        .ask_node(&id, "_mars/backends", json!({}))
        .await
        .unwrap();
    assert_eq!(asked["backends"][0]["node"], json!(id));

    let session = client.slow_run_on(&id, "inst-remote", 11).await;
    let held = mars.runs().sessions_on(&id);
    assert_eq!(held.len(), 1);
    assert!(held[0].open && held[0].session == session);
    assert!(
        mars.runs().sessions_on(LOCAL).is_empty(),
        "nothing ran on the local MARS"
    );
    assert_eq!(mars.runs().running(), ["inst-remote"]);

    client
        .send(json!({"jsonrpc": "2.0", "method": "session/cancel",
                     "params": {"sessionId": session}}))
        .await;
    let ended = client.until(|m| m.get("id") == Some(&json!(11))).await;
    assert_eq!(ended["result"]["stopReason"], "cancelled", "{ended}");
    let closed = client
        .ask(12, "session/close", json!({"sessionId": session}))
        .await;
    assert!(closed.get("result").is_some(), "{closed}");
    eventually("the run is let go", || mars.runs().running().is_empty()).await;

    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
    eventually("the link ends with the node", || mars.linked().is_empty()).await;
}

fn native_spec(placement: Placement, instance: &str) -> RunSpec {
    RunSpec {
        instance: instance.into(),
        placement,
        cwd: "/srv/work".into(),
        mcp_servers: Vec::new(),
        meta: serde_json::Map::new(),
        open_timeout: Duration::from_secs(20),
        cleanup_timeout: Duration::from_secs(2),
    }
}

fn disposable_brain(root: &Path) {
    let made = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(root)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
}

fn detail(names: &[&str]) -> Vec<(String, Py)> {
    names
        .iter()
        .map(|name| ((*name).into(), Py::None))
        .collect()
}

fn coordinated_start(node: &str) -> ActRecord {
    let mut fields = detail(&[
        "instance",
        "authority",
        "reused",
        "continuity",
        "requested_runtime",
        "requested_model",
        "selected_model",
        "requested_effort",
        "selected_effort",
        "effective_model",
        "provider",
        "runtime_chosen_by_caller",
        "runtime_source",
        "runtime_binding",
        "model_chosen_by_caller",
        "selected_runtime",
        "selection_inputs",
        "selection_because",
    ]);
    for (key, value) in &mut fields {
        match key.as_str() {
            "instance" => *value = Py::str("coordinated-instance"),
            "authority" => {
                *value = Py::Dict(vec![
                    ("scope".into(), Py::str("worker")),
                    ("organising".into(), Py::List(Vec::new())),
                ])
            }
            "selected_runtime" => *value = Py::str("mentis-test"),
            _ => {}
        }
    }
    fields.push(("node".into(), Py::str(node)));
    ActRecord {
        id: "opr-coordinated-start".into(),
        at: 1_796_000_200.0,
        actor: "ent-participant".into(),
        act: "execution-started".into(),
        conversation: Some("ent-conversation".into()),
        turn: Some("ent-request-turn".into()),
        execution: Some("coordinated-instance".into()),
        runtime: Some("mentis-test".into()),
        caused_by: Some("opr-work".into()),
        detail: Some(Py::Dict(fields)),
        ..ActRecord::default()
    }
}

fn coordinated_end(identity: &EndIdentity, outcome: &NativeOutcome) -> ActRecord {
    identity
        .returned(
            Boundary {
                id: "opr-coordinated-end".into(),
                at: 1_796_000_201.0,
            },
            "ent-reply-turn",
            "dispatch-completion",
            outcome,
            None,
        )
        .unwrap()
}

fn prompt_spec(prompt: &str, timeout: Option<Duration>) -> PromptSpec {
    PromptSpec {
        prompt: prompt.into(),
        reservation: Some(json!({"test": "reservation"})),
        turn_timeout: timeout,
        permission: Box::new(|_| PermissionDecision {
            result: json!({"outcome": {"outcome": "cancelled"}}),
            reason: "the execution-node test refuses permissions".into(),
        }),
        on_update: Box::new(|_| {}),
        gate: Some(Box::new(|| Ok(()))),
        on_delivery: Box::new(|_| {}),
    }
}

async fn native_turn(
    mars: &Mars,
    spec: RunSpec,
    prompt: &str,
    timeout: Option<Duration>,
    cancel: Cancellation,
) -> NativeOutcome {
    let NativeOpen::Ready(session) = mars.open(spec, cancel).await else {
        panic!("native session did not open")
    };
    session.prompt(prompt_spec(prompt, timeout)).finish().await
}

/// M4's first transport slice has no relay client: Rust selects the remote node/runtime and owns
/// the ACP turn itself. Choosing remote must not start the front's local MARS.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_native_turn_runs_on_the_chosen_remote_without_starting_local_mars() {
    let front = up("native-run", true).await;
    let (id, token) = paired(&front).await;
    let (stop, side) = node_side(&front, &token, Duration::from_millis(50));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;

    let placement = mars.place(&id, "mentis-test").await.unwrap();
    let result = native_turn(
        &mars,
        native_spec(placement, "native-instance"),
        "run",
        Some(Duration::from_secs(20)),
        Cancellation::default(),
    )
    .await;
    assert_eq!(result.placement.node, id);
    assert_eq!(result.placement.runtime, "mentis-test");
    assert!(result.opened.as_ref().unwrap()["result"]["sessionId"].is_string());
    assert_eq!(
        result.answer.as_ref().unwrap()["result"]["stopReason"],
        "end_turn"
    );
    assert_eq!(result.delivery.state, DeliveryState::Supplied);
    assert!(result.updates.iter().any(|update| {
        update.message["params"]["update"]["content"]["text"] == "hello from fake"
    }));
    assert_eq!(
        mars.starts(),
        0,
        "remote execution did not start local MARS"
    );
    assert!(mars.runs().sessions_on(LOCAL).is_empty());
    eventually("the native session closes", || {
        mars.runs()
            .sessions_on(&id)
            .iter()
            .all(|session| !session.open)
    })
    .await;

    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
}

/// A run on a node that needs the secret-file read deny gets it from the node, over the node's
/// own files, in the options the node's MARS is handed, and the node says what it applied.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_applies_the_secret_read_deny_over_its_own_files() {
    let front = up("native-deny", true).await;
    let (id, token) = paired(&front).await;
    let (stop, side) = node_side(&front, &token, Duration::from_millis(50));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;
    // A link is admitted before the node's hello arrives (it says hello once its MARS has
    // started), so "linked" is not yet "has said what it can do". Wait for what this test reads:
    // the node's own facts in its offer. (A run placed before the hello is refused, not run
    // unprotected: `tooling::node_cannot_deny`.)
    let until = Instant::now() + Duration::from_secs(20);
    let offer = loop {
        let offers = mars.offers().await;
        if let Some(offer) = offers.into_iter().find(|offer| offer.node == id && offer.facts.is_some()) {
            break offer;
        }
        assert!(Instant::now() < until, "never: the node says hello");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(offer.facts.as_ref().unwrap()["secret_deny"], json!(true));

    let workspace =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("node-deny-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&workspace);
    std::fs::create_dir_all(workspace.join("node_modules")).unwrap();
    for file in [".env", "notes.txt", "node_modules/.env"] {
        std::fs::write(workspace.join(file), b"x").unwrap();
    }
    let placement = mars.place(&id, "mentis-test").await.unwrap();
    let mut spec = native_spec(placement, "native-deny");
    spec.meta
        .insert("mars/options".into(), json!({"model": "m"}));
    spec.meta.insert(
        "mentis/secret_deny".into(),
        json!({"option": "deny_read", "roots": [workspace, "/nowhere/at/all"]}),
    );
    let result = native_turn(
        &mars,
        spec,
        "run",
        Some(Duration::from_secs(20)),
        Cancellation::default(),
    )
    .await;
    let meta = &result.opened.as_ref().unwrap()["result"]["_meta"];
    assert_eq!(
        meta["mentis/secret_deny"],
        json!({"option": "deny_read", "refused": 1, "complete": true}),
        "{meta}"
    );
    assert_eq!(
        meta["mentis-test/options"],
        json!({"model": "m", "deny_read": [workspace.join(".env")]}),
        "{meta}"
    );
    assert_eq!(
        meta["mentis-test/asked"],
        json!(false),
        "the node keeps its own marker"
    );
    assert_eq!(result.delivery.state, DeliveryState::Supplied);

    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
    let _ = std::fs::remove_dir_all(workspace);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_coordinator_owns_remote_transport_start_end_and_live_order() {
    let front = up("native-coordinated", true).await;
    let (id, token) = paired(&front).await;
    let (stop, side) = node_side(&front, &token, Duration::from_millis(50));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;

    let root = front.dir.join("coordinated-brain");
    disposable_brain(&root);
    let (writer, writer_task) = Writer::open(&root, WriterConfig::default()).unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-work".into(),
            at: 1_796_000_190.0,
            actor: "ent-owner".into(),
            act: "expectation-recorded".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-request-turn".into()),
            detail: Some(Py::Dict(vec![("expects".into(), Py::str("result"))])),
            ..ActRecord::default()
        })
        .unwrap();

    let placement = mars.place(&id, "mentis-test").await.unwrap();
    let cancellation = Cancellation::default();
    let NativeOpen::Ready(session) = mars
        .open(
            native_spec(placement.clone(), "coordinated-instance"),
            cancellation.clone(),
        )
        .await
    else {
        panic!("native session did not open")
    };
    let start_record = coordinated_start(&id);
    // THE SENT RECEIPT ON A REMOTE LINK (delivery observability, A-1): the hook the production
    // hand-off sets, here set directly, fires when the prompt is handed to the node's link.
    let mut session = session;
    let mut traced = mentis_server::mars::manifest::Traced::new();
    traced.push("task", "run");
    session.set_on_sent(mentis_server::mars::observe::receipt_hook(
        writer.clone(),
        &start_record,
        "full",
        Some(traced.manifest.clone()),
        None,
        id.clone(),
        vec!["ent-governs".into()],
    ));
    let end_identity = EndIdentity::from_start(&start_record).unwrap();
    let policy = NativeStartPolicy::from_start(&root, &start_record).unwrap();
    let control = Control::default();
    let controlled = control
        .register("opr-coordinated-start", "opr-work", cancellation)
        .unwrap();
    let drain = Drain::default();
    let admission = match drain.admit(Some("opr-work".into()), &[], false) {
        Admission::Accepted(admission) => admission,
        Admission::Held { .. } => unreachable!("a new drain admits work"),
    };
    let coordinated = coordinator::perform(
        controlled,
        admission,
        session,
        DurableStart {
            writer: writer.clone(),
            runs: mars.runs().clone(),
            record: start_record,
            active: ActiveExecution {
                reference: "coordinated-instance".into(),
                participant: "ent-participant".into(),
                conversation: Some("ent-conversation".into()),
                runtime: Some("mentis-test".into()),
                persona: None,
                for_expectation: Some("opr-work".into()),
            },
            placement,
            check: policy.check(),
            after_start: None,
            on_refusal: None,
            grant: None,
        },
        PromptSpec {
            prompt: "run".into(),
            reservation: Some(json!({"test": "coordinated"})),
            turn_timeout: Some(Duration::from_secs(20)),
            permission: Box::new(|_| PermissionDecision {
                result: json!({"outcome": {"outcome": "cancelled"}}),
                reason: "the coordinator test refuses permissions".into(),
            }),
            on_update: Box::new(|_| {}),
            gate: None,
            on_delivery: Box::new(|_| {}),
        },
        Box::new(move |outcome| Ok(coordinated_end(&end_identity, outcome))),
    )
    .await;
    assert_eq!(coordinated.outcome.delivery.state, DeliveryState::Supplied);
    assert!(coordinated.start.is_some(), "{coordinated:#?}");
    assert!(coordinated.end.is_some(), "{coordinated:#?}");
    assert!(coordinated.record_error.is_none(), "{coordinated:#?}");
    let sent = coordinated.outcome.sent.clone().expect("the prompt was handed over");
    assert_eq!(sent["receipt"], "written", "{sent}");
    assert_eq!(sent["transport"], "written", "{sent}");
    let receipts = writer
        .run(|tx| {
            let mut got = Vec::new();
            tx.query(
                "SELECT caused_by, detail FROM operational WHERE act = 'prompt-sent'",
                &[],
                &mut |row| {
                    got.push((
                        row.value(0)?.text().unwrap_or("").to_owned(),
                        serde_json::from_str::<Value>(row.value(1)?.text().unwrap_or("null"))
                            .unwrap_or(Value::Null),
                    ));
                    Ok(mentis_record::Flow::Continue)
                },
            )?;
            Ok(got)
        })
        .unwrap();
    assert_eq!(receipts.len(), 1, "{receipts:?}");
    assert_eq!(receipts[0].0, "opr-coordinated-start");
    let receipt = &receipts[0].1;
    assert_eq!(
        receipt["sha256"],
        mentis_server::mars::manifest::sha256_hex("run")
    );
    assert_eq!(receipt["bytes"], 3);
    assert_eq!(receipt["manifest_ok"], true);
    assert_eq!(receipt["node"], id.as_str());
    // A-1: the receipt says which governing ids the sent composition delivered.
    assert_eq!(receipt["delivered"], json!(["ent-governs"]));
    assert_eq!(sent["sha256"], receipt["sha256"]);
    assert_eq!(
        drain.read().0.admitted,
        0,
        "the coordinator released drain ownership"
    );
    assert!(
        control.active().is_empty(),
        "the coordinator released stop control"
    );
    let observed = mars.runs().observed();
    let ended = observed.1.get("opr-coordinated-start").unwrap();
    assert_eq!(ended.ended_at, Some(1_796_000_201.0));
    assert!(
        observed
            .0
            .iter()
            .all(|active| active.reference != "coordinated-instance")
    );
    assert_eq!(mars.starts(), 0, "the remote turn never started local MARS");

    drop(writer);
    writer_task.join();
    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn native_permissions_and_updates_are_explicit_and_retained() {
    let front = up("native-callbacks", true).await;
    let (id, token) = paired(&front).await;
    let (stop, side) = node_side(&front, &token, Duration::from_millis(50));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;
    let placement = mars.place(&id, "mentis-test").await.unwrap();
    let NativeOpen::Ready(session) = mars
        .open(
            native_spec(placement, "native-permission-instance"),
            Cancellation::default(),
        )
        .await
    else {
        panic!("native session did not open")
    };
    let permissions = Arc::new(AtomicUsize::new(0));
    let updates = Arc::new(AtomicUsize::new(0));
    let permission_count = permissions.clone();
    let update_count = updates.clone();
    let outcome = session
        .prompt(PromptSpec {
            prompt: "permission".into(),
            reservation: Some(json!({"opkey": "permission-test"})),
            turn_timeout: Some(Duration::from_secs(20)),
            permission: Box::new(move |_| {
                permission_count.fetch_add(1, Ordering::SeqCst);
                PermissionDecision {
                    result: json!({"outcome": {"outcome": "cancelled"}}),
                    reason: "test policy denied this permission".into(),
                }
            }),
            on_update: Box::new(move |_| {
                update_count.fetch_add(1, Ordering::SeqCst);
            }),
            gate: Some(Box::new(|| Ok(()))),
            on_delivery: Box::new(|_| panic!("audit observer unavailable")),
        })
        .finish()
        .await;
    assert_eq!(permissions.load(Ordering::SeqCst), 1);
    assert!(updates.load(Ordering::SeqCst) >= 2);
    assert!(outcome.updates.iter().any(|update| {
        update.message["method"] == "_mentis/native_permission"
            && update.message["params"]["reason"] == "test policy denied this permission"
    }));
    assert_eq!(
        outcome.delivery.reservation.unwrap()["opkey"],
        "permission-test"
    );

    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
}

/// Offers preserve the node dimension before a runtime is chosen. The local catalogue may fail,
/// but it cannot erase the linked node's same-named runtime or capacity.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn offers_are_aggregated_by_node_and_place_a_runtime_after_its_node() {
    let front = up("native-offers", true).await;
    let (id, token) = paired(&front).await;
    let (stop, side) = node_side(&front, &token, Duration::from_millis(50));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;

    let offers = mars.offers().await;
    assert_eq!(offers.first().unwrap().node, LOCAL);
    let remote = offers.iter().find(|offer| offer.node == id).unwrap();
    assert_eq!(remote.backends[0]["id"], "mentis-test");
    assert_eq!(remote.capacity["mentis-test"]["node"], id);
    assert_eq!(remote.place("mentis-test").unwrap().node, id);

    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
}

/// A chosen node going away ends this turn as interrupted. Native dispatch neither retries nor
/// starts local MARS as a fallback.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_native_turn_interrupted_on_its_node_does_not_fall_back_local() {
    let front = up("native-cut", true).await;
    let (id, token) = paired(&front).await;
    let (_stop, _side) = node_side(&front, &token, Duration::from_millis(100));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;

    let running = tokio::spawn({
        let mars = mars.clone();
        let placement = mars.place(&id, "mentis-test").await.unwrap();
        let spec = native_spec(placement, "native-cut-instance");
        async move { native_turn(&mars, spec, "slow", None, Cancellation::default()).await }
    });
    eventually("the remote session opens", || {
        mars.runs()
            .sessions_on(&id)
            .iter()
            .any(|session| session.open)
    })
    .await;
    assert!(mars.cut_node(&id));
    let result = running.await.unwrap();
    assert_eq!(
        result.answer.as_ref().unwrap()["error"]["data"]["mars"]["kind"],
        "interrupted"
    );
    assert_eq!(
        result.answer.as_ref().unwrap()["error"]["data"]["mentis/node"],
        id
    );
    assert_eq!(result.error.unwrap().kind, NativeErrorKind::Interrupted);
    assert_eq!(mars.starts(), 0, "interruption did not fall back to local");
}

/// Cancellation is an explicit transport outcome during a prompt; callers do not need to abort a
/// task and lose the evidence accumulated before cancellation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancellation_handle_returns_evidence_and_closes_its_remote_session() {
    let front = up("native-cancel", true).await;
    let (id, token) = paired(&front).await;
    let (stop, side) = node_side(&front, &token, Duration::from_millis(100));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;

    let cancel = Cancellation::default();
    let running = tokio::spawn({
        let mars = mars.clone();
        let placement = mars.place(&id, "mentis-test").await.unwrap();
        let spec = native_spec(placement, "native-cancel-instance");
        let cancel = cancel.clone();
        async move { native_turn(&mars, spec, "slow", None, cancel).await }
    });
    eventually("the remote session opens", || {
        mars.runs()
            .sessions_on(&id)
            .iter()
            .any(|session| session.open)
    })
    .await;
    cancel.cancel();
    let outcome = running.await.unwrap();
    assert_eq!(outcome.error.unwrap().kind, NativeErrorKind::Cancelled);
    assert_eq!(
        outcome.delivery.state,
        DeliveryState::Supplied,
        "the update acknowledged delivery before cancellation"
    );
    eventually("the cancelled native session closes", || {
        mars.runs()
            .sessions_on(&id)
            .iter()
            .all(|session| !session.open)
            && mars.runs().running().is_empty()
    })
    .await;
    assert_eq!(mars.starts(), 0);

    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
}

/// A turn deadline is a bounded cancellation and takes the same cleanup path.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_native_turn_deadline_cancels_and_closes_its_remote_session() {
    let front = up("native-deadline", true).await;
    let (id, token) = paired(&front).await;
    let (stop, side) = node_side(&front, &token, Duration::from_millis(100));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;

    let placement = mars.place(&id, "mentis-test").await.unwrap();
    let outcome = native_turn(
        &mars,
        native_spec(placement, "native-deadline-instance"),
        "slow",
        Some(Duration::from_secs(1)),
        Cancellation::default(),
    )
    .await;
    assert_eq!(outcome.error.unwrap().kind, NativeErrorKind::Timeout);
    assert_eq!(
        outcome.delivery.state,
        DeliveryState::Supplied,
        "the update acknowledged delivery before timeout"
    );
    eventually("the timed-out native session closes", || {
        let sessions = mars.runs().sessions_on(&id);
        !sessions.is_empty()
            && sessions.iter().all(|session| !session.open)
            && mars.runs().running().is_empty()
    })
    .await;

    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
}

/// The link drops with a run in it: the run's prompt is answered `interrupted` (as Python reads
/// one), its holder is told the node went, the front holds the session as interrupted, and the
/// node redials; when it is back, clients are told it returned with recovery owed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_link_marks_its_runs_interrupted_and_the_node_redials() {
    let front = up("dropped", true).await;
    let (id, token) = paired(&front).await;
    let (stop, side) = node_side(&front, &token, Duration::from_millis(100));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;
    let old_placement = mars.place(&id, "mentis-test").await.unwrap();
    let mut client = Client::open(front.address).await;
    let session = client.slow_run_on(&id, "inst-cut", 21).await;
    let first = mars.known()[0].1.links;

    assert!(
        mars.cut_node(&id),
        "the link is cut, as a network drop would"
    );
    let ended = client.until(|m| m.get("id") == Some(&json!(21))).await;
    assert_eq!(
        ended["error"]["data"]["mars"]["kind"], "interrupted",
        "{ended}"
    );
    assert_eq!(ended["error"]["data"]["mentis/node"], json!(id));
    let gone = client
        .until(|m| m.get("method") == Some(&json!("_mentis/node")))
        .await;
    assert_eq!(gone["params"]["state"], "gone");
    assert_eq!(gone["params"]["sessions"], json!([session]));
    let held = mars.runs().sessions_on(&id);
    assert!(held[0].interrupted && !held[0].open);
    assert!(mars.runs().running().is_empty());
    // What is said to the cut-off session after is refused, never sent to the local MARS.
    let late = client
        .ask(22, "session/close", json!({"sessionId": session}))
        .await;
    assert!(
        late["error"]["message"]
            .as_str()
            .unwrap()
            .contains("went away"),
        "{late}"
    );

    let back = client
        .until(|m| m.get("method") == Some(&json!("_mentis/node")))
        .await;
    assert_eq!(back["params"]["state"], "linked");
    assert_eq!(
        back["params"]["recover"], true,
        "its cut-off runs are owed recovery"
    );
    eventually("it is linked again", || mars.linked() == [id.clone()]).await;
    assert_eq!(mars.known()[0].1.links, first + 1);
    let NativeOpen::Ended(stale) = mars
        .open(
            native_spec(old_placement, "stale-after-redial"),
            Cancellation::default(),
        )
        .await
    else {
        panic!("an offer from the cut link executed on its replacement")
    };
    assert_eq!(stale.error.unwrap().kind, NativeErrorKind::StalePlacement);
    // A run on it works again.
    let again = client.slow_run_on(&id, "inst-again", 31).await;
    assert_ne!(again, "");
    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
}

/// A revoked token: the link is cut at once, the node's redial is refused, and it stops dialling.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_revoked_token_cuts_the_link_and_is_refused_on_redial() {
    let front = up("revoked", true).await;
    let (id, token) = paired(&front).await;
    let (_stop, side) = node_side(&front, &token, Duration::from_millis(50));
    let mars = front.mars().clone();
    eventually("the node links", || mars.linked() == [id.clone()]).await;

    let mut stream = TcpStream::connect(front.address).await.unwrap();
    let head = format!(
        "POST /private/node/revoke?node={id} HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         X-Mentis-Boot-Secret: {SECRET}\r\nContent-Length: 0\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains("\"tokens_ended\":1"), "{answer}");

    match tokio::time::timeout(Duration::from_secs(20), side)
        .await
        .unwrap()
        .unwrap()
    {
        Stopped::Refused(status, _) => assert_eq!(status, 401),
        other => panic!("{other:?}"),
    }
    assert!(mars.linked().is_empty());
    assert!(front.links().admit(&token).is_none());

    // Revoked in the file alone (the console command): a link opened with it is cut on its next
    // line.
    let (id2, token2) = paired(&front).await;
    let (_stop2, side2) = node_side(&front, &token2, Duration::from_millis(50));
    eventually("the second node links", || mars.linked() == [id2.clone()]).await;
    assert_eq!(front.links().revoke(&id2).unwrap(), 1);
    let mut client = Client::open(front.address).await;
    let refused = client
        .ask(41, "_mars/capacity", json!({"mentis/node": id2}))
        .await;
    assert!(
        refused.get("error").is_some() || refused.get("result").is_none(),
        "{refused}"
    );
    eventually("the second link is cut", || mars.linked().is_empty()).await;
    match tokio::time::timeout(Duration::from_secs(20), side2)
        .await
        .unwrap()
        .unwrap()
    {
        Stopped::Refused(status, _) => assert_eq!(status, 401),
        other => panic!("{other:?}"),
    }
}

/// Redial: when a transient endpoint answers nothing, each attempt follows a wait doubled to the most.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redial_backs_off_doubling_to_its_bound() {
    // A transient endpoint: it takes each connection and ends it before answering.
    let transient = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = transient.local_addr().unwrap().port();
    let ending = tokio::spawn(async move {
        while let Ok((stream, _)) = transient.accept().await {
            drop(stream);
        }
    });
    let config = NodeConfig {
        server: format!("http://127.0.0.1:{port}"),
        token: "t".into(),
        mars: vec!["true".into()],
        workspaces: vec![],
        capabilities: Vec::new(),
        jobs: None,
        binaries_root: None,
        external_root: None,
        first_redial: Duration::from_millis(100),
        most_redial: Duration::from_millis(400),
        attempts: Default::default(),
        dial_timeout: Duration::from_secs(10),
        dialled_at: Default::default(),
    };
    let attempts = config.attempts.clone();
    let (stop, stopped) = watch::channel(false);
    let side = tokio::spawn(node::serve(config, stopped));
    // Attempts at 0, 0.1, 0.3, 0.7, 1.1, 1.5 and 1.9 s: waits of 100, 200, 400 ms, then 400 ms
    // each. Unbounded doubling would make 5 by 2 s, and no backoff 20.
    tokio::time::sleep(Duration::from_millis(2000)).await;
    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
    ending.abort();
    let made = attempts.load(std::sync::atomic::Ordering::Relaxed);
    assert!((6..=7).contains(&made), "{made} attempts");
}

/// A dial that times out (a server that takes the connection and never answers, as a blocked or
/// black-holed path does) backs off exactly as a refused one: waits of 100, 200, 400, 400 ms
/// between the end of one attempt and the start of the next.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timed_out_dial_backs_off_as_a_refused_one_does() {
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = silent.local_addr().unwrap().port();
    let holding = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = silent.accept().await {
            held.push(stream); // taken, never answered
        }
    });
    let timeout = Duration::from_millis(250);
    let config = NodeConfig {
        server: format!("http://localhost:{port}"),
        token: "t".into(),
        mars: vec!["true".into()],
        workspaces: vec![],
        capabilities: Vec::new(),
        jobs: None,
        binaries_root: None,
        external_root: None,
        first_redial: Duration::from_millis(100),
        most_redial: Duration::from_millis(400),
        attempts: Default::default(),
        dial_timeout: timeout,
        dialled_at: Default::default(),
    };
    let dialled = config.dialled_at.clone();
    let (stop, stopped) = watch::channel(false);
    let side = tokio::spawn(node::serve(config, stopped));
    tokio::time::sleep(Duration::from_millis(2900)).await;
    stop.send_replace(true);
    assert_eq!(side.await.unwrap(), Stopped::Asked);
    holding.abort();
    let at = dialled.lock().unwrap().clone();
    assert!(at.len() >= 5, "{} dials", at.len());
    let waits: Vec<u128> = at
        .windows(2)
        .map(|w| (w[1] - w[0]).saturating_sub(timeout).as_millis())
        .collect();
    for (wait, want) in waits.iter().zip([100u128, 200, 400, 400]) {
        assert!(
            *wait + 30 >= want && *wait <= want + 150,
            "waits after timed-out dials {waits:?}, wanted 100, 200, 400, 400"
        );
    }
}

fn test_node_offer(node: &str, backends: Value, capacity: Value) -> NodeOffer {
    NodeOffer {
        node: node.into(),
        generation: 0,
        facts: None,
        backends: serde_json::from_value(backends).unwrap(),
        capacity: serde_json::from_value(capacity).unwrap(),
        backends_error: None,
        capacity_error: None,
    }
}

/// A host runtime reporting unauthenticated is skipped, and selection lands on the ready linked node.
#[test]
fn node_selection_skips_unauthenticated_host_and_lands_on_ready_linked_node() {
    let offers = vec![
        test_node_offer(
            LOCAL,
            json!([{"id": "claude", "available": true, "authenticated": false}]),
            json!({"claude": {"state": "available"}}),
        ),
        test_node_offer(
            "node-devbox",
            json!([{"id": "claude", "available": true, "authenticated": true}]),
            json!({"claude": {"state": "available"}}),
        ),
    ];
    let selected = selection::select(&offers, &Request::default()).unwrap();
    assert_eq!(selected.placement.node, "node-devbox");
    assert_eq!(selected.placement.runtime, "claude");
}

/// When neither host nor linked node is authenticated, selection returns a clear refusal naming each failure.
#[test]
fn node_selection_refuses_when_neither_host_nor_node_is_authenticated() {
    let offers = vec![
        test_node_offer(
            LOCAL,
            json!([{"id": "claude", "available": true, "authenticated": false}]),
            json!({"claude": {"state": "available"}}),
        ),
        test_node_offer(
            "node-devbox",
            json!([{"id": "claude", "available": true, "authenticated": false}]),
            json!({"claude": {"state": "available"}}),
        ),
    ];
    let err = selection::select(&offers, &Request::default()).unwrap_err();
    assert!(
        err.contains("no execution node offers an eligible available runtime"),
        "{err}"
    );
    assert!(
        err.contains("claude on node local: the runtime is not signed in"),
        "{err}"
    );
    assert!(
        err.contains("claude on node node-devbox: the runtime is not signed in"),
        "{err}"
    );
}

/// Record-derived auth holds hold a node/runtime for 60m and are cleared by a later reported_done start.
#[test]
fn auth_holds_persist_and_clear_on_reported_done() {
    let root = scratch("auth-holds");
    disposable_brain(&root);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();

    let now = 1_000.0;
    // start-1 and delivery-failed with auth_required on node-devbox
    writer
        .run(|tx| {
            tx.append_act(&ActRecord {
                id: "opr-start-1".into(),
                at: 900.0,
                actor: "ent-participant".into(),
                act: "execution-started".into(),
                runtime: Some("claude".into()),
                detail: Some(mentis_record::pyjson::dict([(
                    "node",
                    Py::str("node-devbox"),
                )])),
                ..ActRecord::default()
            })
        })
        .unwrap();

    writer
        .run(|tx| {
            tx.append_act(&ActRecord {
                id: "opr-fail-1".into(),
                at: 910.0,
                actor: "ent-participant".into(),
                act: "delivery-failed".into(),
                runtime: Some("claude".into()),
                caused_by: Some("opr-start-1".into()),
                detail: Some(mentis_record::pyjson::dict([
                    ("run", Py::str("opr-start-1")),
                    (
                        "runtime_evidence",
                        mentis_record::pyjson::dict([
                            ("error_kind", Py::str("auth_required")),
                            ("error", Py::str("Authentication required")),
                        ]),
                    ),
                ])),
                ..ActRecord::default()
            })
        })
        .unwrap();

    let holds = writer.run(move |tx| auth::read(tx, now)).unwrap();

    assert_eq!(holds.len(), 1);
    assert_eq!(holds[0].node, "node-devbox");
    assert_eq!(holds[0].runtime, "claude");
    assert_eq!(holds[0].basis, "opr-fail-1");
    assert_eq!(holds[0].until, 910.0 + mentis_server::mars::quota::COOLDOWN);

    // Later successful start & reported_done on node-devbox clears the hold
    writer
        .run(|tx| {
            tx.append_act(&ActRecord {
                id: "opr-start-2".into(),
                at: 920.0,
                actor: "ent-participant".into(),
                act: "execution-started".into(),
                runtime: Some("claude".into()),
                detail: Some(mentis_record::pyjson::dict([(
                    "node",
                    Py::str("node-devbox"),
                )])),
                ..ActRecord::default()
            })
        })
        .unwrap();

    writer
        .run(|tx| {
            tx.append_act(&ActRecord {
                id: "opr-ret-2".into(),
                at: 930.0,
                actor: "ent-participant".into(),
                act: "result-returned".into(),
                runtime: Some("claude".into()),
                caused_by: Some("opr-start-2".into()),
                detail: Some(mentis_record::pyjson::dict([(
                    "terminal",
                    Py::str("reported_done"),
                )])),
                ..ActRecord::default()
            })
        })
        .unwrap();

    let holds2 = writer.run(|tx| auth::read(tx, 950.0)).unwrap();

    assert!(
        holds2.is_empty(),
        "success on node-devbox cleared the auth hold"
    );

    drop(writer);
    task.join();
}
