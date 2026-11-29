//! M1: the front is MARS's parent, relays it to Python, and holds live run state from what passes.
//!
//! MARS here is `tests/fakes/mars_acp_agent.py`, the scripted ACP agent Python's own MARS tests
//! use, run by the oracle's interpreter (`MENTIS_PARITY_PYTHON`, else the R1 fixtures' venv). Python's
//! side is the real `MarsExecution`, through `tests/support/relay_side.py`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mentis_record::{ReadClass, ReadScope, RecordError, RecordReader};
use mentis_server::front::{self, Config, Running, Shared};
use mentis_server::mars::Mars;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

const SECRET: &str = "the-relay-secret";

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

/// The oracle's interpreter, which has `acp`: these tests fail without one, they never skip.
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

fn fake_mars() -> Vec<String> {
    vec![
        python().to_string_lossy().into_owned(),
        repo_root()
            .join("tests")
            .join("fakes")
            .join("mars_acp_agent.py")
            .to_string_lossy()
            .into_owned(),
    ]
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mentis-relay-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::write(dir.join("dist/index.html"), "<index>").unwrap();
    dir
}

struct Up {
    address: SocketAddr,
    shared: Arc<Shared>,
    _serving: tokio::task::JoinHandle<()>,
}

impl Up {
    fn mars(&self) -> &Arc<Mars> {
        self.shared.mars()
    }
}

async fn up(name: &str, mars: Vec<String>) -> Up {
    let dir = scratch(name);
    let config = Config {
        brain: dir.clone(),
        workspace: dir.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream: "127.0.0.1:9".parse().unwrap(),
        dist: dir.join("dist"),
        route_table: None,
        secret: SECRET.into(),
        drain_limit: Duration::from_secs(2),
        mars,
        lanes: None,
        public_origin: None,
    };
    let running: Running = match front::start_with(config, Arc::new(NoRecord)).await {
        Ok(running) => running,
        Err(front::Refused(why)) => panic!("{why}"),
    };
    Up {
        address: running.address,
        shared: running.shared.clone(),
        _serving: tokio::spawn(running.serve()),
    }
}

/// The relay's upgrade, as `MarsExecution._open_relay` sends it. The head's status line, and the
/// connection when it switched.
async fn upgrade(
    address: SocketAddr,
    secret: &str,
) -> (String, Option<(BufReader<OwnedReadHalf>, OwnedWriteHalf)>) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let head = format!(
        "POST /private/mars HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Mentis-Boot-Secret: {secret}\r\n\
         Upgrade: mentis-acp\r\nConnection: Upgrade\r\nContent-Length: 0\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut got = Vec::new();
    let mut byte = [0u8; 1];
    while !got.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).await.unwrap() == 0 {
            break;
        }
        got.push(byte[0]);
    }
    let status = String::from_utf8_lossy(&got)
        .lines()
        .next()
        .unwrap_or("")
        .to_owned();
    if !status.contains(" 101 ") {
        return (status, None);
    }
    let (read, write) = stream.into_split();
    (status, Some((BufReader::new(read), write)))
}

struct Client {
    lines: BufReader<OwnedReadHalf>,
    write: OwnedWriteHalf,
}

impl Client {
    async fn open(address: SocketAddr) -> Client {
        let (status, switched) = upgrade(address, SECRET).await;
        let (lines, write) = switched.unwrap_or_else(|| panic!("not switched: {status}"));
        Client { lines, write }
    }

    async fn send(&mut self, message: Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.write.write_all(line.as_bytes()).await.unwrap();
    }

    /// The next message, or `None` at the end of the connection.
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
}

async fn eventually(what: &str, check: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < until, "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn dispatch_text(run: &str, instance: &str) -> String {
    json!({
        "instances": [[instance, "busy"]],
        "runs": [{"run": run, "instance": instance, "opened_at": 1.0, "performing_since": 2.0,
                  "ended_at": null, "stop": null, "outcome": null, "permissions": []}],
        "active": [{"reference": "x-1", "participant": "ent-p", "conversation": "ent-c",
                    "runtime": "mentis-test", "persona": null, "for_expectation": null}],
    })
    .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_front_holds_what_mars_reports_of_an_open_run_and_lets_it_go_with_its_client() {
    let front = up("holds", fake_mars()).await;
    let runs = front.mars().runs().clone();
    let empty = runs.hash();
    let mut client = Client::open(front.address).await;
    let init = client
        .ask(1, "initialize", json!({"protocolVersion": 1}))
        .await;
    assert!(init.get("result").is_some(), "{init}");
    client
        .send(json!({"jsonrpc": "2.0", "method": "_mentis/live",
                     "params": {"text": dispatch_text("opr-1", "inst-1")}}))
        .await;
    let opened = client
        .ask(
            2,
            "session/new",
            json!({"cwd": scratch("holds-ws").to_string_lossy(), "mcpServers": [],
                   "_meta": {"mars/backend": "mentis-test", "mentis/instance": "inst-1"}}),
        )
        .await;
    let session = opened["result"]["sessionId"].as_str().unwrap().to_owned();
    client
        .send(json!({"jsonrpc": "2.0", "id": 3, "method": "session/prompt",
                     "params": {"sessionId": session, "prompt": [{"type": "text", "text": "slow"}]}}))
        .await;
    let update = client
        .until(|m| m.get("method") == Some(&json!("session/update")))
        .await;
    assert_eq!(update["params"]["sessionId"], json!(session));
    eventually("the update is held", || {
        runs.observed()
            .1
            .get("opr-1")
            .is_some_and(|row| row.activity.as_deref() == Some("Writing"))
    })
    .await;
    let (active, observed) = runs.observed();
    let row = observed.get("opr-1").unwrap();
    assert!(row.running, "MARS has the session open");
    assert!(row.last_event.text().contains("the agent is writing"));
    assert_eq!(active.len(), 1);
    assert_ne!(runs.hash(), empty, "the pulse's live half moved");
    assert_eq!(runs.running(), ["inst-1"]);

    // The client goes with its run open: the front cancels the session, and what it said goes.
    drop(client);
    eventually("the session is let go", || runs.running().is_empty()).await;
    eventually("the dispatcher's word goes with it", || {
        runs.observed().1.0.is_empty()
    })
    .await;
    assert_eq!(runs.hash(), empty);

    // Another client is served by the same MARS: nothing was restarted.
    let mut again = Client::open(front.address).await;
    let init = again
        .ask(7, "initialize", json!({"protocolVersion": 1}))
        .await;
    assert!(init.get("result").is_some(), "the cached initialize is answered: {init}");
    assert_eq!(front.mars().starts(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_permission_goes_to_the_client_that_holds_the_session_and_its_answer_back_to_mars() {
    let front = up("permission", fake_mars()).await;
    let runs = front.mars().runs().clone();
    let mut client = Client::open(front.address).await;
    client
        .ask(1, "initialize", json!({"protocolVersion": 1}))
        .await;
    client
        .send(json!({"jsonrpc": "2.0", "method": "_mentis/live",
                     "params": {"text": dispatch_text("opr-2", "inst-2")}}))
        .await;
    let opened = client
        .ask(
            2,
            "session/new",
            json!({"cwd": scratch("permission-ws").to_string_lossy(), "mcpServers": [],
                   "_meta": {"mentis/instance": "inst-2"}}),
        )
        .await;
    let session = opened["result"]["sessionId"].as_str().unwrap().to_owned();
    client
        .send(json!({"jsonrpc": "2.0", "id": 3, "method": "session/prompt",
                     "params": {"sessionId": session,
                                "prompt": [{"type": "text", "text": "permission"}]}}))
        .await;
    let asked = client
        .until(|m| m.get("method") == Some(&json!("session/request_permission")))
        .await;
    let id = asked["id"].clone();
    client
        .send(json!({"jsonrpc": "2.0", "id": id,
                     "result": {"outcome": {"outcome": "selected", "optionId": "no"}}}))
        .await;
    let said = client
        .until(|m| {
            m["params"]["update"]["content"]["text"]
                .as_str()
                .is_some_and(|text| text.starts_with("permission:"))
        })
        .await;
    assert_eq!(
        said["params"]["update"]["content"]["text"],
        "permission:selected:no"
    );
    let ended = client
        .until(|m| m.get("id") == Some(&json!(3)))
        .await;
    assert_eq!(ended["result"]["stopReason"], "end_turn");
    let (_, observed) = runs.observed();
    assert!(
        observed
            .get("opr-2")
            .unwrap()
            .last_event
            .text()
            .contains("the agent is writing")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_relay_is_only_for_this_machine_s_holder_of_the_secret() {
    let front = up("refused", fake_mars()).await;
    let (status, switched) = upgrade(front.address, "a-guess").await;
    assert!(switched.is_none());
    assert!(status.contains(" 404 "), "{status}");
    assert_eq!(front.mars().starts(), 0, "nothing was started for it");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mars_that_cannot_start_refuses_the_relay_in_words() {
    let front = up("cannot", vec!["/no/such/mars-binary".into(), "stdio".into()]).await;
    let mut stream = TcpStream::connect(front.address).await.unwrap();
    let head = format!(
        "POST /private/mars HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Mentis-Boot-Secret: {SECRET}\r\n\
         Upgrade: mentis-acp\r\nConnection: Upgrade\r\nContent-Length: 0\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 503"), "{answer}");
    assert!(answer.contains("could not start MARS"), "{answer}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mars_exiting_ends_every_relay_and_the_next_connection_starts_it_once_more() {
    // A MARS that reads one line and exits.
    let exits = vec![
        python().to_string_lossy().into_owned(),
        "-c".into(),
        "import sys; sys.stdin.readline()".into(),
    ];
    let front = up("exits", exits).await;
    let mut client = Client::open(front.address).await;
    client
        .send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}))
        .await;
    assert!(client.next().await.is_none(), "the relay ends with MARS");
    assert_eq!(front.mars().starts(), 1);
    let _again = Client::open(front.address).await;
    assert_eq!(front.mars().starts(), 2, "one start for the new connection, none before it");
}

/// Python's own `MarsExecution`, through the relay and as it ran MARS itself before M1: the same
/// scenario comes to the same results.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn python_through_the_relay_answers_as_python_running_mars_itself_did() {
    let fake = fake_mars();
    let front = up("parity", fake.clone()).await;
    let runs = front.mars().runs().clone();
    let workspace = scratch("parity-ws");
    let script = repo_root()
        .join("crates")
        .join("mentis-server")
        .join("tests")
        .join("support")
        .join("relay_side.py");
    let side = |args: Vec<String>| {
        let mut command = Command::new(python());
        command
            .arg(&script)
            .args(args)
            .current_dir(repo_root())
            .env("PYTHONPATH", repo_root())
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("RELAY_SIDE_WORKSPACE", &workspace)
            .env("MENTIS_BOOT_SECRET", SECRET);
        command
    };
    let direct = tokio::task::spawn_blocking({
        let mut command = side(vec!["direct".into(), fake[1].clone()]);
        move || command.output().unwrap()
    })
    .await
    .unwrap();
    assert!(
        direct.status.success(),
        "{}",
        String::from_utf8_lossy(&direct.stderr)
    );
    let url = format!("http://{}/private/mars", front.address);
    let relayed = tokio::task::spawn_blocking({
        let mut command = side(vec!["relay".into(), url]);
        move || command.output().unwrap()
    })
    .await
    .unwrap();
    assert!(
        relayed.status.success(),
        "{}",
        String::from_utf8_lossy(&relayed.stderr)
    );
    let direct: Value = serde_json::from_slice(&direct.stdout).unwrap();
    let relayed: Value = serde_json::from_slice(&relayed.stdout).unwrap();
    assert_eq!(relayed, direct);
    assert_eq!(direct["run"]["text"], "hello from fake");
    assert_eq!(direct["cancelled"]["stop_reason"], "cancelled");
    assert_eq!(direct["refused"]["text"], "permission:selected:no");
    assert_eq!(front.mars().starts(), 1);
    // Python closed its connection: nothing of it is held, and no session stays open.
    eventually("Python's going is heard", || {
        runs.observed().1.0.is_empty() && runs.running().is_empty()
    })
    .await;
}

/// A front in a runtime of its own, so that it can be killed: dropping the runtime ends every task
/// it had (its listener, every relay, MARS's pipes) as the process ending would.
struct Killable {
    address: SocketAddr,
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Killable {
    fn start(name: &str, port: u16) -> Killable {
        let dir = scratch(name);
        let (said, heard) = std::sync::mpsc::channel();
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap();
            let running = runtime.block_on(async {
                let config = Config {
                    brain: dir.clone(),
                    workspace: dir.clone(),
                    host: "127.0.0.1".into(),
                    port,
                    upstream: "127.0.0.1:9".parse().unwrap(),
                    dist: dir.join("dist"),
                    route_table: None,
                    secret: SECRET.into(),
                    drain_limit: Duration::from_secs(1),
                    mars: fake_mars(),
                    lanes: None,
                    public_origin: None,
                };
                front::start_with(config, Arc::new(NoRecord)).await.unwrap()
            });
            said.send(running.address).unwrap();
            runtime.spawn(running.serve());
            let _ = stopped.recv();
            runtime.shutdown_background();
        });
        let address = heard.recv().unwrap();
        Killable {
            address,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    fn kill(&mut self) {
        let _ = self.stop.take().map(|stop| stop.send(()));
        let _ = self.thread.take().map(std::thread::JoinHandle::join);
    }
}

impl Drop for Killable {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The front dies with a run open in MARS: the run ends `interrupted` (never as a failure of its
/// work), the next front on the same port is reached on Python's next call, which starts MARS once,
/// and Python's recovery is asked once.
#[test]
fn a_run_cut_off_with_a_killed_front_ends_interrupted_and_recovery_is_asked_once() {
    use std::io::{BufRead, Write};
    let mut first = Killable::start("killed", 0);
    let port = first.address.port();
    let script = repo_root()
        .join("crates")
        .join("mentis-server")
        .join("tests")
        .join("support")
        .join("relay_interrupt.py");
    let mut python_side = Command::new(python())
        .arg(&script)
        .arg(format!("http://{}/private/mars", first.address))
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("MENTIS_BOOT_SECRET", SECRET)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(python_side.stdout.take().unwrap());
    let mut line = String::new();
    lines.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "performing");
    first.kill();
    let _second = Killable::start("killed-again", port);
    writeln!(python_side.stdin.as_mut().unwrap()).unwrap();
    line.clear();
    lines.read_line(&mut line).unwrap();
    assert!(python_side.wait().unwrap().success());
    let said: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line}"));
    assert_eq!(said["slow"]["error_kind"], "interrupted", "{said}");
    assert_eq!(said["after"]["text"], "hello from fake", "{said}");
    assert_eq!(said["after"]["error_kind"], Value::Null, "{said}");
    assert_eq!(said["relinked"], 1, "{said}");
}
