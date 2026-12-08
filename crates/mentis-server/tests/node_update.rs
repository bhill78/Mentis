//! A linked node brings its own binaries up to the server's release (`mars/node_update.rs`).
//!
//! The server's side through the real front: a node of another build whose hello says it takes
//! updates is offered the serving release's binaries for its platform, and downloads them only
//! with a live node token. The node's side through the real `node::serve` against a stand-in
//! server: an offer whose bytes do not check is not installed and the link stays; one that checks
//! is installed, made current, and the node ends as `Updated` for its supervisor.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mentis_record::{ReadClass, ReadScope, RecordError, RecordReader};
use mentis_server::front::{self, Config, Running, Shared};
use mentis_server::mars::links::{self, Links};
use mentis_server::mars::node::{self, NodeConfig, Stopped};
use mentis_server::mars::{node_jobs, node_update};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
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
    let dir = std::env::temp_dir().join(format!("mentis-node-update-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::write(dir.join("dist/index.html"), "<index>").unwrap();
    dir
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .as_slice()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

const OLD: &str = "0000000000000000000000000000000000000001";

struct Up {
    address: SocketAddr,
    _shared: Arc<Shared>,
    dir: PathBuf,
    _serving: tokio::task::JoinHandle<()>,
}

async fn up(name: &str) -> Up {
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
    running
        .shared
        .mars()
        .enable_links(Links::new(dir.join("brain.owner-auth.json")));
    Up {
        address: running.address,
        _shared: running.shared.clone(),
        dir,
        _serving: tokio::spawn(running.serve()),
    }
}

/// A release folder carrying `files` as `platform`'s node binaries of `commit`.
fn release(root: &Path, platform: &str, commit: &str, files: &[(&str, Vec<u8>)]) {
    let dir = root.join("nodes").join(platform);
    std::fs::create_dir_all(&dir).unwrap();
    let mut listed = serde_json::Map::new();
    for (name, bytes) in files {
        std::fs::write(dir.join(name), bytes).unwrap();
        listed.insert((*name).into(), json!(sha256_hex(bytes)));
    }
    std::fs::write(
        root.join("RELEASE.json"),
        json!({"id": "test-release", "nodes": {platform: {
            "commit": commit, "dir": format!("nodes/{platform}"), "files": listed}}})
        .to_string(),
    )
    .unwrap();
}

async fn http(address: SocketAddr, request: String) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut answer))
        .await
        .unwrap()
        .unwrap();
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&answer[..end]).into_owned();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, answer[end + 4..].to_vec())
}

fn get(path: &str, token: Option<&str>) -> String {
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth}Connection: close\r\n\r\n")
}

/// The server's side: an older node that takes updates is offered the release's binaries of the
/// server's own build, and fetches each listed file with its node token, nothing else.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_of_another_build_is_offered_the_releases_binaries_and_downloads_them_with_its_token() {
    let server_commit = mentis_server::mars::build_commit()
        .expect("this test's build knows its commit (a checkout)")
        .to_owned();
    let front = up("server").await;
    let platform = "linux-x86_64";
    let release_root = front.dir.join("release");
    let binary = format!("server {server_commit}").into_bytes();
    release(
        &release_root,
        platform,
        &server_commit,
        &[("mentis-server", binary.clone()), ("mars", b"mars".to_vec())],
    );
    // A file in the platform's folder that RELEASE.json does not list is never served.
    std::fs::write(release_root.join("nodes").join(platform).join("unlisted"), b"x").unwrap();
    node_update::serve_from(Some(release_root.clone()));

    let links = Links::new(front.dir.join("brain.owner-auth.json"));
    let (_, secret) = links.pair("updating-node").unwrap();
    let file = front.dir.join("node-token.json");
    node::join(
        &links::join_code(&format!("http://{}", front.address), &secret),
        &file,
    )
    .await
    .unwrap();
    let token = node::read_token(&file).unwrap();

    // The node: a link, and a hello of an older build that takes updates.
    let mut stream = TcpStream::connect(front.address).await.unwrap();
    stream
        .write_all(
            format!(
                "POST /api/node/link HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\n\
                 Upgrade: mentis-acp\r\nConnection: Upgrade\r\nContent-Length: 0\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        if line == "\r\n" {
            break;
        }
    }
    let hello = json!({"jsonrpc": "2.0", "method": "_mentis/node", "params": {
        "commit": OLD, "platform": platform, "updates": true, "workspaces": []}});
    reader
        .get_mut()
        .write_all(format!("{hello}\n").as_bytes())
        .await
        .unwrap();
    let offer = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).await.unwrap() > 0, "the link ended");
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["method"] == node_update::UPDATE_METHOD {
                return message;
            }
        }
    })
    .await
    .expect("the server offered the release's binaries");
    assert_eq!(offer["params"]["commit"], server_commit.as_str());
    assert_eq!(offer["params"]["platform"], platform);
    assert_eq!(offer["params"]["files"]["mentis-server"], sha256_hex(&binary));
    assert_eq!(offer["params"]["files"]["mars"], sha256_hex(b"mars"));

    // Each listed file, with the token.
    let path = format!("{}{platform}/mentis-server", node_update::BINARIES_PREFIX);
    let (status, body) = http(front.address, get(&path, Some(&token))).await;
    assert_eq!(status, 200);
    assert_eq!(body, binary);
    // Without a token, with another, a file not listed, a path out of the release: refused.
    assert_eq!(http(front.address, get(&path, None)).await.0, 401);
    assert_eq!(http(front.address, get(&path, Some("not-a-token"))).await.0, 401);
    for other in ["linux-x86_64/unlisted", "linux-x86_64/RELEASE.json", "linux-x86_64/..%2FRELEASE.json", "windows-x86_64/mentis-server.exe"] {
        let path = format!("{}{other}", node_update::BINARIES_PREFIX);
        assert_eq!(http(front.address, get(&path, Some(&token))).await.0, 404, "{other}");
    }

    // A node that does not take updates, or is on the server's build, is offered nothing: the
    // first line the server sends such a node is not the offer (`_mars/backends` warms it).
    for (commit, updates) in [(OLD, false), (server_commit.as_str(), true)] {
        let mut stream = TcpStream::connect(front.address).await.unwrap();
        stream
            .write_all(
                format!(
                    "POST /api/node/link HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\n\
                     Upgrade: mentis-acp\r\nConnection: Upgrade\r\nContent-Length: 0\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut reader = BufReader::new(stream);
        loop {
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
        }
        let hello = json!({"jsonrpc": "2.0", "method": "_mentis/node", "params": {
            "commit": commit, "platform": platform, "updates": updates, "workspaces": []}});
        reader
            .get_mut()
            .write_all(format!("{hello}\n").as_bytes())
            .await
            .unwrap();
        let mut seen = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                line.clear();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    break;
                }
                seen.push(line.clone());
            }
        })
        .await;
        assert!(
            !seen.iter().any(|l| l.contains(node_update::UPDATE_METHOD)),
            "{commit} updates={updates}: {seen:?}"
        );
    }
    node_update::serve_from(None);
}

/// A stand-in server: takes the link, reads the hello, sends `offers` one by one (each after the
/// node has had a moment), and serves `files` at the binaries path to `token`.
async fn stand_in_server(
    token: String,
    offers: Vec<Value>,
    files: Vec<(String, Vec<u8>)>,
) -> (SocketAddr, tokio::sync::oneshot::Receiver<Value>) {
    let listening = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listening.local_addr().unwrap();
    let (said_hello, hello) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let mut said_hello = Some(said_hello);
        let mut offers = Some(offers);
        loop {
            let Ok((stream, _)) = listening.accept().await else {
                return;
            };
            let mut reader = BufReader::new(stream);
            let mut head = String::new();
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    break;
                }
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let authorized = head.contains(&format!("Authorization: Bearer {token}"));
            if head.starts_with("POST /api/node/link") {
                let Some(offers) = offers.take() else {
                    continue;
                };
                let said_hello = said_hello.take();
                tokio::spawn(async move {
                    let mut reader = reader;
                    reader
                        .get_mut()
                        .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: mentis-acp\r\nConnection: Upgrade\r\n\r\n")
                        .await
                        .unwrap();
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    if let Some(said) = said_hello {
                        let _ = said.send(serde_json::from_str::<Value>(&line).unwrap());
                    }
                    for offer in offers {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        if reader
                            .get_mut()
                            .write_all(format!("{offer}\n").as_bytes())
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    // Hold the link until the node ends it.
                    let mut rest = Vec::new();
                    let _ = reader.read_to_end(&mut rest).await;
                });
            } else if let Some(name) = head
                .split_whitespace()
                .nth(1)
                .and_then(|path| path.strip_prefix(node_update::BINARIES_PREFIX))
                .and_then(|rest| rest.split('/').nth(1))
            {
                let found = files.iter().find(|(n, _)| n == name).map(|(_, b)| b.clone());
                let mut stream = reader.into_inner();
                match (authorized, found) {
                    (true, Some(bytes)) => {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bytes.len()
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(&bytes).await;
                    }
                    _ => {
                        let _ = stream
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                }
            }
        }
    });
    (address, hello)
}

fn offer(commit: &str, files: &[(String, Vec<u8>)], wrong: Option<&str>) -> Value {
    let listed: serde_json::Map<String, Value> = files
        .iter()
        .map(|(name, bytes)| {
            let digest = if Some(name.as_str()) == wrong {
                sha256_hex(b"something else")
            } else {
                sha256_hex(bytes)
            };
            (name.clone(), json!(digest))
        })
        .collect();
    json!({"jsonrpc": "2.0", "method": node_update::UPDATE_METHOD, "params": {
        "commit": commit, "platform": node_jobs::platform(), "files": listed}})
}

/// The node's side: an offer whose bytes do not match is not installed and the link stays; the
/// next, which checks, is installed under the binaries root, made current, and the node ends as
/// `Updated` (its supervisor starts it from there).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_installs_only_an_offer_that_checks_and_then_ends_for_its_supervisor() {
    let dir = scratch("node");
    let root = dir.join("binaries");
    let new = "abcdefabcdefabcdefabcdefabcdefabcdef0123";
    let server_name = node_update::server_file(&node_jobs::platform()).to_owned();
    // A server binary as a build embeds its commit (it cannot run: the node falls back to its bytes).
    let files = vec![
        (server_name.clone(), format!("\0build\0{new}\0").into_bytes()),
        ("mars".to_owned(), b"mars bytes".to_vec()),
    ];
    let token = "the-node-token".to_owned();
    let (address, hello) = stand_in_server(
        token.clone(),
        vec![offer(new, &files, Some("mars")), offer(new, &files, None)],
        files.clone(),
    )
    .await;
    let config = NodeConfig {
        server: format!("http://{address}"),
        token,
        mars: fake("mars_node_stand_in.py"),
        workspaces: Vec::new(),
        capabilities: Vec::new(),
        jobs: None,
        binaries_root: Some(root.clone()),
        external_root: None,
        first_redial: Duration::from_millis(50),
        most_redial: Duration::from_millis(200),
        attempts: Default::default(),
        dial_timeout: Duration::from_secs(10),
        dialled_at: Default::default(),
    };
    let (_stop, stopped) = watch::channel(false);
    let ended = tokio::time::timeout(Duration::from_secs(60), node::serve(config, stopped))
        .await
        .expect("the node installed the second offer and ended");
    let said = hello.await.unwrap();
    assert_eq!(said["params"]["updates"], true);
    assert_eq!(said["params"]["platform"], node_jobs::platform());
    assert_eq!(ended, Stopped::Updated(new.to_owned()));
    let folder = root.join("bin-abcdefabcdef");
    assert_eq!(node_update::current(&root), Some(folder.clone()));
    for (name, bytes) in &files {
        assert_eq!(&std::fs::read(folder.join(name)).unwrap(), bytes, "{name}");
    }
    assert!(!root.join(".incoming-abcdefabcdef").exists());
}
