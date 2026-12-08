//! The execution node's side (`mentis-server node ...`, `DEPLOYMENT-TOPOLOGIES.md` §2): the same
//! binary, no new service.
//!
//! - `node pair --brain <brain> --origin <url> [--label <words>]` (the owner, at the server's
//!   console, holding its owner credential): a one-time join code, good for 10 minutes.
//! - `node join <code> --token-file <file>` (on the node): exchanges the code at the server's
//!   `POST /api/node/pair` for a node token, written to `<file>` readable by this user only.
//! - `node --server <url> --token-file <file> [--mars <command>] [--workspace <dir>]...`: dials the
//!   server's `POST /api/node/link` (`Upgrade: mentis-acp`, `Authorization: Bearer <token>`), starts
//!   `mars stdio` for the link exactly as the front starts its own, says hello (`_mentis/node`),
//!   and pumps bytes until either end goes. MARS sees its stdin end with the link, which closes its
//!   sessions and kills their process groups (MARS's own cleanup, contracted).
//! - `node revoke --brain <brain> <node-id>`: ends that node's tokens in the credential. A running
//!   server ends the link on its next line (or at once through `POST /private/node/revoke`).
//!
//! **Redial (owner decision 2026-11-28, bounded):** while `node` runs, a link that could not be
//! made or that ended is dialled again after [`Backoff`]: 1 s, doubling to 60 s, back to 1 s once a
//! link is made. Every attempt is logged. A server that refuses the token (401 or 403) is not
//! dialled again: that is no transient failure, and the node stops saying so. It stops with the
//! process; nothing else redials, and the server never dials a node.
//!
//! **Transport:** `http://` to loopback (an SSH tunnel) or the tailnet only: an address literal
//! there, or a name (`localhost`, `*.ts.net`, or a bare MagicDNS name such as `brians-pc`) that
//! **resolves** to loopback, 100.64.0.0/10 or fd7a:115c:a1e0::/48. The resolved address decides, never
//! the name, and only such an address is dialled. Native TLS is deferred, so `https://` is refused in words rather than sent in the clear.

use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

use super::links::{self, Links};
use super::{NODE_METHOD, UPGRADE, command_words};
use crate::front::say;

/// Where a node links.
pub const LINK_PATH: &str = "/api/node/link";
/// Where a node exchanges its join code for a token.
pub const PAIR_PATH: &str = "/api/node/pair";
/// The first wait before a redial.
pub const FIRST_REDIAL: Duration = Duration::from_secs(1);
/// The longest wait between redials.
pub const MOST_REDIAL: Duration = Duration::from_secs(60);
/// How long a dial may take to be answered.
const DIAL_S: u64 = 10;
/// How long MARS has to end by itself once its link has gone, before it is killed.
const MARS_ENDS_S: u64 = 10;
/// The most of a refusal's head and body read.
const MOST_ANSWER: usize = 16 * 1024;

const USAGE: &str = "mentis-server node --server <http://host:port> --token-file <file> [--mars <command>] [--workspace <dir>]... [--capability <name>]...\n\
     \x20   [--job-root <dir> [--job-slots N] [--job-cpus N] [--job-memory-mb N] [--job-disk-floor-gb N] [--job-repo <name>=<source>]... [--job-env <NAME>=<value>]...]\n\
     \x20   [--binaries-root <dir>]   (take the server's release binaries when they differ; run under `mentis-server node-supervise`)\n\
     \x20   [--external-root <dir>]   (carry this machine's external-activity exports, read-only: docs/external-activity.md)\n\
     mentis-server node join <code> --token-file <file>\n\
     mentis-server node pair (--brain <brain> | --credential <file>) --origin <http://host:port> [--label <words>]\n\
     mentis-server node revoke (--brain <brain> | --credential <file>) <node-id>";

/// The redial schedule: 1 s doubling to 60 s, and back to 1 s once a link is made.
#[derive(Debug, Clone)]
pub struct Backoff {
    first: Duration,
    most: Duration,
    next: Duration,
}

impl Backoff {
    pub fn new(first: Duration, most: Duration) -> Self {
        Self {
            first,
            most,
            next: first,
        }
    }

    /// The wait before the next dial; each one twice the last, up to the most.
    pub fn next_delay(&mut self) -> Duration {
        let delay = self.next;
        self.next = (self.next * 2).min(self.most);
        delay
    }

    /// A link was made: the next wait is the first again.
    pub fn reset(&mut self) {
        self.next = self.first;
    }
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new(FIRST_REDIAL, MOST_REDIAL)
    }
}

/// Whether `ip` is loopback or in the tailnet: 100.64.0.0/10, or Tailscale's fd7a:115c:a1e0::/48.
pub fn loopback_or_tailnet(ip: std::net::IpAddr) -> bool {
    let ip = ip.to_canonical();
    if ip.is_loopback() {
        return true;
    }
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 100 && (64..128).contains(&b)
        }
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// Of the addresses `host` resolved to, those a node may dial, or why none. The resolved address
/// decides: a name resolving outside loopback and the tailnet is refused whatever it is called.
pub fn dialable(
    host: &str,
    resolved: impl IntoIterator<Item = std::net::SocketAddr>,
) -> Result<Vec<std::net::SocketAddr>, String> {
    let mut seen = Vec::new();
    let mut ok = Vec::new();
    for address in resolved {
        seen.push(address.ip().to_string());
        if loopback_or_tailnet(address.ip()) {
            ok.push(address);
        }
    }
    if ok.is_empty() {
        return Err(format!(
            "plain http:// to {host} ({}) is refused: a node links over loopback (an SSH tunnel) or \
             the tailnet (100.64.0.0/10, fd7a:115c:a1e0::/48) until native TLS lands",
            if seen.is_empty() {
                "resolves to nothing".to_owned()
            } else {
                seen.join(", ")
            }
        ));
    }
    Ok(ok)
}

/// Resolve `host` and keep only what [`dialable`] allows.
pub async fn resolve(host: &str, port: u16) -> Result<Vec<std::net::SocketAddr>, String> {
    let resolved = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| format!("cannot resolve {host}: {e}"))?;
    dialable(host, resolved)
}

/// Connect to the first dialable address of `host`, within `limit`.
async fn connect(host: &str, port: u16, limit: Duration) -> Result<TcpStream, String> {
    let addresses = resolve(host, port).await?;
    let attempt = async {
        let mut last = None;
        for address in &addresses {
            match TcpStream::connect(address).await {
                Ok(stream) => return Ok(stream),
                Err(e) => last = Some(format!("cannot reach {host}:{port} ({address}): {e}")),
            }
        }
        Err(last.unwrap_or_else(|| format!("cannot reach {host}:{port}")))
    };
    tokio::time::timeout(limit, attempt).await.map_err(|_| {
        format!(
            "no answer from {host}:{port} within {} s",
            limit.as_secs_f64()
        )
    })?
}

/// The server a node may dial: (host, port), or why not.
pub fn server_address(url: &str) -> Result<(String, u16), String> {
    if url.starts_with("https://") {
        return Err(
            "https:// is not in this build yet (native TLS is deferred): reach the server over an \
             SSH tunnel (http://127.0.0.1:<port>) or the tailnet"
                .into(),
        );
    }
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("{url} is not an http:// origin"))?;
    let rest = rest.trim_end_matches('/');
    if rest.contains('/') || rest.contains('?') || rest.contains('@') {
        return Err(format!("{url} is an origin with more than a host and port"));
    }
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) if !host.ends_with(']') || host.starts_with('[') => (
            host,
            port.parse::<u16>()
                .map_err(|_| format!("{url}: {port} is not a port"))?,
        ),
        _ => (rest, 80),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    // A literal decides here; a name is checked on what it resolves to, when dialled. A dotted name
    // other than `*.ts.net` is no tailnet name, so it is refused before it is looked up at all.
    let allowed = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => loopback_or_tailnet(ip),
        Err(_) => {
            let lower = host.to_ascii_lowercase();
            !lower.is_empty()
                && (lower == "localhost" || lower.ends_with(".ts.net") || !lower.contains('.'))
        }
    };
    if !allowed {
        return Err(format!(
            "plain http:// to {host} is refused: a node links over loopback (an SSH tunnel) or the \
             tailnet (100.64.0.0/10, fd7a:115c:a1e0::/48, a MagicDNS name) until native TLS lands"
        ));
    }
    Ok((host.to_owned(), port))
}

/// What a node is told to be.
#[derive(Debug, Clone)]
pub struct NodeConfig {
    pub server: String,
    pub token: String,
    pub mars: Vec<String>,
    pub workspaces: Vec<String>,
    /// What this node declares it offers beyond its runtimes (`--capability`: a repository, a
    /// build toolchain, Brain data...). A request that `requires` one is placed only on a node
    /// declaring it.
    pub capabilities: Vec<String>,
    /// Bounded build/test jobs this node takes (`--job-root` and the other `--job-` flags;
    /// `node_jobs.rs`); `None`: none.
    pub jobs: Option<super::node_jobs::JobsConfig>,
    /// Where this node installs its server's release binaries when they differ from its own
    /// (`--binaries-root`, `node_update.rs`); `None`: it takes no update.
    pub binaries_root: Option<PathBuf>,
    /// This machine's external-activity root (`--external-root`, `external/mod.rs`): its four
    /// fixed-name exports are read, bounded and read-only, and carried in each hello. `None`:
    /// the hello says `"external": null` (none configured here).
    pub external_root: Option<PathBuf>,
    pub first_redial: Duration,
    pub most_redial: Duration,
    /// Dials made so far (each is also logged).
    pub attempts: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// How long one dial may take, to connect and again to be answered ([`DIAL_S`]).
    pub dial_timeout: Duration,
    /// When each dial began, for the record of how redials were spaced.
    pub dialled_at: std::sync::Arc<std::sync::Mutex<Vec<std::time::Instant>>>,
}

/// Why `serve` stopped.
#[derive(Debug, PartialEq)]
pub enum Stopped {
    /// The process was told to stop.
    Asked,
    /// The server refused the token: dialling again would not help.
    Refused(u16, String),
    /// The node installed the server's release binaries (this commit): its supervisor starts it
    /// again from them.
    Updated(String),
}

enum Dialled {
    Linked(TcpStream, Vec<u8>),
    Refused(u16, String),
}

/// One dial of the server's link: switched, or its refusal.
async fn dial(config: &NodeConfig) -> Result<Dialled, String> {
    let (host, port) = server_address(&config.server)?;
    let limit = config.dial_timeout;
    let mut stream = connect(&host, port, limit).await?;
    let _ = stream.set_nodelay(true);
    let head = format!(
        "POST {LINK_PATH} HTTP/1.1\r\nHost: {host}:{port}\r\nAuthorization: Bearer {}\r\n\
         Upgrade: {UPGRADE}\r\nConnection: Upgrade\r\nContent-Length: 0\r\n\r\n",
        config.token
    );
    stream
        .write_all(head.as_bytes())
        .await
        .map_err(|e| format!("the dial failed: {e}"))?;
    let (status, rest) = tokio::time::timeout(limit, read_head(&mut stream))
        .await
        .map_err(|_| {
            format!(
                "the server did not answer the link within {} s",
                limit.as_secs_f64()
            )
        })??;
    if status == 101 {
        return Ok(Dialled::Linked(stream, rest));
    }
    let mut body = rest;
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        let mut chunk = [0u8; 4096];
        while body.len() < MOST_ANSWER {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => body.extend_from_slice(&chunk[..n]),
            }
        }
    })
    .await;
    Ok(Dialled::Refused(
        status,
        String::from_utf8_lossy(&body).trim().to_owned(),
    ))
}

/// An HTTP answer's status and whatever came after its head.
async fn read_head(stream: &mut TcpStream) -> Result<(u16, Vec<u8>), String> {
    let mut got = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&got[..end]).into_owned();
            let status = head
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|code| code.parse::<u16>().ok())
                .ok_or_else(|| format!("not an HTTP answer: {head}"))?;
            return Ok((status, got[end + 4..].to_vec()));
        }
        if got.len() > MOST_ANSWER {
            return Err("an answer head past its limit".into());
        }
        match stream.read(&mut chunk).await {
            Ok(0) => return Err("the server closed the connection before answering".into()),
            Ok(n) => got.extend_from_slice(&chunk[..n]),
            Err(e) => return Err(format!("reading the answer failed: {e}")),
        }
    }
}

/// The most capabilities a node declares, and the longest name.
pub const CAPABILITIES_MOST: usize = 50;
const CAPABILITY_LONGEST: usize = 64;

/// A node's declared capabilities, each a plain name (`repo:mentis`, `build:rust`), refused when
/// it is not one or is a runtime capability (`chooser::KNOWN_CAPABILITIES`); repeated names once.
pub fn capabilities(given: Vec<String>) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for name in given {
        let name = name.trim().to_owned();
        let plain = !name.is_empty()
            && name.len() <= CAPABILITY_LONGEST
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '.'));
        if !plain {
            return Err(format!(
                "--capability {name:?} is not a capability name (letters, digits, `:_-.`, at most \
                 {CAPABILITY_LONGEST})"
            ));
        }
        // A runtime capability (`isolate_from_machine_config`, `write_unattended`...) is what a
        // runtime itself declares; a node saying so must never make a runtime that does not
        // eligible for work requiring it.
        if super::chooser::KNOWN_CAPABILITIES.contains(&name.as_str()) {
            return Err(format!(
                "--capability {name:?} is a runtime capability: only a runtime declares it, not a node"
            ));
        }
        if !out.contains(&name) {
            out.push(name);
        }
    }
    if out.len() > CAPABILITIES_MOST {
        return Err(format!(
            "a node declares at most {CAPABILITIES_MOST} capabilities"
        ));
    }
    Ok(out)
}

/// How long the first hello of a link waits for this machine's first external-activity read.
const EXTERNAL_FIRST_WAIT: Duration = Duration::from_secs(2);

/// The latest external-activity read of this node's root, refreshed in the background
/// (`external_refresher`): `None` until the first read is done.
pub type ExternalHeld = watch::Receiver<Option<Value>>;

/// Read this machine's external-activity root now and every `machine::REFRESH`, each read bounded
/// (`external::bounded_read`), into `held`. The hello never waits on it beyond
/// [`EXTERNAL_FIRST_WAIT`]: an optional observation never gates the link.
pub fn external_refresher(
    root: PathBuf,
    held: watch::Sender<Option<Value>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        loop {
            let at = root.clone();
            let read =
                super::external::bounded_read(&busy, super::external::READ_LIMIT, move || {
                    super::external::collect_root_value(&at)
                })
                .await;
            if held.send(Some(read)).is_err() {
                break;
            }
            tokio::time::sleep(super::machine::REFRESH).await;
        }
    })
}

/// What a hello carries as `external`: `null` with no root; the latest read; or nothing (the key
/// left out, "unknown" on the server) while the first read has not finished.
fn external_now(config: &NodeConfig, held: &ExternalHeld) -> Option<Value> {
    if config.external_root.is_none() {
        return Some(Value::Null);
    }
    held.borrow().clone()
}

/// What the node says of itself when it links.
fn hello(config: &NodeConfig, external: Option<Value>) -> String {
    let mut line = json!({"jsonrpc": "2.0", "method": NODE_METHOD, "params": {
        "label": crate::session_grant::hostname(),
        "flavour": if cfg!(windows) { "windows" } else { "posix" },
        "workspaces": config.workspaces,
        "capabilities": config.capabilities,
        "jobs": config.jobs.as_ref().map(super::node_jobs::JobsConfig::facts),
        "mars": config.mars.first(),
        "build": env!("CARGO_PKG_VERSION"),
        // The commit this node was built from: the server places work only on a node of its own
        // release (`build_differs`).
        "commit": super::build_commit(),
        // Whether it takes the server's release binaries for its platform (`node_update.rs`).
        "platform": super::node_jobs::platform(),
        "updates": config.binaries_root.is_some(),
        // This machine as measured now (`machine.rs`): re-sent every `machine::REFRESH`.
        "machine": super::machine::measure(&measured_places(config)),
        super::tooling::NODE_DENY_FACT: true,
    }});
    // This machine's external activity (`external/mod.rs`), as last read in the background.
    if let Some(external) = external {
        line["params"]["external"] = external;
    }
    line.to_string()
}

/// Where this node's free disk space is measured: its workspaces and its job root.
fn measured_places(config: &NodeConfig) -> Vec<(String, PathBuf)> {
    let mut places: Vec<(String, PathBuf)> = config
        .workspaces
        .iter()
        .enumerate()
        .map(|(n, place)| (format!("workspace {}", n + 1), PathBuf::from(place)))
        .collect();
    if let Some(jobs) = &config.jobs {
        places.push(("job root".into(), jobs.root.clone()));
    }
    places
}

/// One link: `mars stdio` for it, the hello, and bytes both ways until either end goes. Says how it
/// ended.
async fn carry(
    stream: TcpStream,
    already: Vec<u8>,
    config: &NodeConfig,
    mut external: ExternalHeld,
) -> Carried {
    let Some((program, args)) = config.mars.split_first() else {
        return "no MARS command".into();
    };
    // An installation without a runtime carries mentis-install's unavailable stand-in: spawning
    // it only logs a misleading "MARS exited, code 127" on every redial. Say the true state.
    if super::unavailable_stand_in(&config.mars) {
        return super::NO_LOCAL_MARS.into();
    }
    let mut start = tokio::process::Command::new(program);
    start
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        start.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match start.spawn() {
        Ok(child) => child,
        Err(e) => return format!("could not start MARS ({program}): {e}").into(),
    };
    say(&format!(
        "node: MARS started for the link, pid {:?}",
        child.id()
    ));
    let (Some(mut to_mars), Some(mut from_mars)) = (child.stdin.take(), child.stdout.take()) else {
        return "MARS started without its pipes".into();
    };
    let (reader, mut writer) = stream.into_split();
    if config.external_root.is_some() {
        let _ = tokio::time::timeout(EXTERNAL_FIRST_WAIT, external.wait_for(Option::is_some)).await;
    }
    let mut line = hello(config, external_now(config, &external));
    line.push('\n');
    if writer.write_all(line.as_bytes()).await.is_err() {
        return "the link went before the hello".into();
    }
    // What the node answers on a session it opened with the secret-file deny, by request id.
    let denied = Denied::default();
    let asked = denied.clone();
    let bridge = Bridge::beside_this_binary(&config.server);
    // The jobs this link placed here, by request id (`node_jobs.rs`).
    let placer = config.jobs.clone().map(super::node_jobs::Placer::new);
    let placing = placer.clone();
    let drained = placer.clone();
    // Everything for the server goes through one writer: MARS's lines, and the node's own
    // answers to a job it refused.
    let (to_server, mut for_server) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let refusals = to_server.clone();
    // The hello again, with a fresh measurement, while the link lasts (`machine.rs`): one whole
    // line through the one writer, so it never splits a MARS message.
    let rehello = to_server.clone();
    let hello_config = config.clone();
    let refreshing = tokio::spawn(async move {
        loop {
            tokio::time::sleep(super::machine::REFRESH).await;
            let mut line =
                hello(&hello_config, external_now(&hello_config, &external)).into_bytes();
            line.push(b'\n');
            if rehello.send(line).is_err() {
                break;
            }
        }
    });
    // The server's offer of its release binaries (`node_update.rs`), never handed to MARS.
    let (offers, mut offered) = tokio::sync::mpsc::unbounded_channel::<super::node_update::Update>();
    let taking_updates = config.binaries_root.is_some();
    let up = async move {
        let from_server = std::io::Cursor::new(already).chain(reader);
        let mut lines = tokio::io::BufReader::new(from_server);
        let mut line = Vec::new();
        loop {
            line.clear();
            match lines.read_until(b'\n', &mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let mut sent = std::mem::take(&mut line);
            if let Some(bridge) = &bridge {
                sent = bridge.apply(sent);
            }
            if let Some(offer) = super::node_update::parse_offer(&sent) {
                match offer {
                    Ok(update) if taking_updates => {
                        let _ = offers.send(update);
                    }
                    Ok(update) => say(&format!(
                        "node: the server offered its release binaries (build {}); not taken: this \
                         node has no --binaries-root",
                        &update.commit[..12]
                    )),
                    Err(why) => say(&format!("node: the server's update offer is not taken: {why}")),
                }
                continue;
            }
            let mut sent = asked.apply(sent).await;
            // A job the server asks for is placed here, or refused here; no other node's MARS
            // is asked to run anything at a path the server chose.
            if sent
                .windows(super::node_jobs::JOB_METHOD.len())
                .any(|part| part == super::node_jobs::JOB_METHOD.as_bytes())
            {
                let placed = match &placing {
                    Some(placer) => placer.apply(sent).await,
                    None => no_jobs_here(sent),
                };
                sent = match placed {
                    super::node_jobs::Placed::Pass(line)
                    | super::node_jobs::Placed::Forward(line) => line,
                    super::node_jobs::Placed::Answer(answer) => {
                        let _ = refusals.send(answer);
                        continue;
                    }
                };
            }
            if to_mars.write_all(&sent).await.is_err() || to_mars.flush().await.is_err() {
                break;
            }
        }
        // The server's end: MARS's stdin ends, and MARS closes its sessions and stops its jobs.
        drop(to_mars);
    };
    let down = async move {
        let mut lines = tokio::io::BufReader::new(&mut from_mars);
        let mut line = Vec::new();
        loop {
            line.clear();
            match lines.read_until(b'\n', &mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let mut sent = denied.answer(std::mem::take(&mut line));
            if let Some(placer) = &placer {
                sent = placer.answer(sent).await;
            }
            if to_server.send(sent).is_err() {
                break;
            }
        }
    };
    let writing = async move {
        while let Some(line) = for_server.recv().await {
            if writer.write_all(&line).await.is_err() {
                break;
            }
        }
        let _ = writer.shutdown().await;
    };
    // An offer taken: no new job, the held ones run to their end, then the binaries are
    // downloaded, checked and made current; a failure leaves this build running (and refused
    // work) until the next link's offer.
    let updating = async {
        while let Some(update) = offered.recv().await {
            let Some(root) = &config.binaries_root else {
                continue;
            };
            // A build rolled back here is not taken again (nor is the node drained for it).
            if let Err(why) = super::node_update::admissible(root, &update) {
                say(&format!("node: the server's release binaries are not taken: {why}"));
                continue;
            }
            say(&format!(
                "node: taking the server's release binaries (build {}); no new job from now",
                &update.commit[..12]
            ));
            if let Some(placer) = &drained {
                placer.drain();
                while placer.active() > 0 {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
            let (server, token) = (config.server.clone(), config.token.clone());
            let platform = update.platform.clone();
            let installed = super::node_update::install(root, &update, |name, to| {
                let (server, token, platform) = (server.clone(), token.clone(), platform.clone());
                async move {
                    super::node_update::fetch(&server, &token, &platform, &name, &to).await
                }
            })
            .await;
            match installed {
                Ok(folder) => {
                    say(&format!(
                        "node: build {} installed in {}; ending so it starts from there",
                        &update.commit[..12],
                        folder.display()
                    ));
                    return update.commit;
                }
                Err(why) => say(&format!(
                    "node: the server's release binaries were not installed: {why}"
                )),
            }
        }
        std::future::pending::<String>().await
    };
    tokio::pin!(writing);
    tokio::pin!(up, down, updating);
    let mut updated = None;
    let how = tokio::select! {
        () = &mut up => "the server ended the link",
        () = &mut down => "MARS ended",
        () = &mut writing => "the link could not be written",
        commit = &mut updating => {
            updated = Some(commit);
            "the node installed its server's release"
        }
    };
    refreshing.abort();
    match tokio::time::timeout(Duration::from_secs(MARS_ENDS_S), child.wait()).await {
        Ok(status) => say(&format!("node: MARS exited ({status:?})")),
        Err(_) => {
            say(&format!(
                "node: MARS had not exited {MARS_ENDS_S} s after its link went; killed"
            ));
            let _ = child.kill().await;
        }
    }
    Carried {
        how: how.into(),
        updated,
    }
}

/// How one link ended, and the build it installed if it did.
struct Carried {
    how: String,
    updated: Option<String>,
}

impl From<&str> for Carried {
    fn from(how: &str) -> Self {
        Carried {
            how: how.into(),
            updated: None,
        }
    }
}

impl From<String> for Carried {
    fn from(how: String) -> Self {
        Carried { how, updated: None }
    }
}

/// A job asked of a node that takes none: refused here, never handed to MARS.
fn no_jobs_here(line: Vec<u8>) -> super::node_jobs::Placed {
    let Ok(message) = serde_json::from_slice::<Value>(&line) else {
        return super::node_jobs::Placed::Pass(line);
    };
    if message.get("method").and_then(Value::as_str) != Some(super::node_jobs::JOB_METHOD) {
        return super::node_jobs::Placed::Pass(line);
    }
    let mut answer = json!({"jsonrpc": "2.0", "id": message.get("id"), "error": {
        "code": -32603,
        "message": "this node takes no jobs (it was started without --job-root)",
        "data": {"mars": {"kind": "unplaceable"}, "mentis/job": "unplaceable"},
    }})
    .to_string()
    .into_bytes();
    answer.push(b'\n');
    super::node_jobs::Placed::Answer(answer)
}

/// This node's own `mentis-mcp`. A run's Mentis tools are started on the machine that runs it,
/// and the server names the program by its own path, which is no path here.
struct Bridge {
    program: String,
    /// The server as this node reaches it.
    origin: String,
}

impl Bridge {
    /// The bridge installed beside this program; none leaves what the server sent, and MARS then
    /// says that the tool server did not start.
    fn beside_this_binary(server: &str) -> Option<Bridge> {
        let path = std::env::current_exe()
            .ok()?
            .with_file_name(format!("mentis-mcp{}", std::env::consts::EXE_SUFFIX));
        if !path.is_file() {
            say(&format!(
                "node: no {} here: runs placed on this node get no Mentis tools",
                path.display()
            ));
            return None;
        }
        Some(Bridge {
            program: path.to_str()?.to_owned(),
            origin: server.trim_end_matches('/').to_owned(),
        })
    }

    /// A line from the server: where a session is given the server's `mentis-mcp`, it gets this
    /// node's, dialling the server as this node does. Only the entry `mentis` running a program
    /// of that name with a run grant is rewritten; every other line passes byte for byte.
    fn apply(&self, line: Vec<u8>) -> Vec<u8> {
        if !line.windows(10).any(|part| part == b"mentis-mcp") {
            return line;
        }
        let Ok(mut message) = serde_json::from_slice::<Value>(&line) else {
            return line;
        };
        if !message
            .get("method")
            .and_then(Value::as_str)
            .is_some_and(|method| method.starts_with("session/"))
        {
            return line;
        }
        let Some(servers) = message
            .pointer_mut("/params/mcpServers")
            .and_then(Value::as_array_mut)
        else {
            return line;
        };
        let mut rewritten = false;
        for server in servers {
            if server.get("name").and_then(Value::as_str) != Some("mentis") {
                continue;
            }
            // The server's path may be of the other flavour.
            let is_bridge = server
                .get("command")
                .and_then(Value::as_str)
                .and_then(|command| command.rsplit(['/', '\\']).next())
                .is_some_and(|name| matches!(name, "mentis-mcp" | "mentis-mcp.exe"));
            let Some(args) = server.get_mut("args").and_then(Value::as_array_mut) else {
                continue;
            };
            if !is_bridge || !args.iter().any(|arg| arg == "--capability") {
                continue;
            }
            if let Some(at) = args.iter().position(|arg| arg == "--via")
                && let Some(via) = args.get_mut(at + 1)
            {
                *via = Value::String(self.origin.clone());
            }
            server["command"] = Value::String(self.program.clone());
            rewritten = true;
        }
        if !rewritten {
            return line;
        }
        // MARS admits a Mentis server for the address the session is meant for.
        if let Some(meant) = message.pointer_mut("/params/_meta/mars~1mcp/intended/server") {
            *meant = Value::String(self.origin.clone());
        }
        let mut sent = message.to_string().into_bytes();
        sent.push(b'\n');
        sent
    }
}

/// The secret-file reads a node refuses for a run, applied to the session it opens for it.
/// Every other line passes through byte for byte.
#[derive(Clone, Default)]
struct Denied {
    pending: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Value>>>,
}

/// Whether a line may ask for the deny: the member's name without its slash, which JSON may
/// write escaped.
fn marked(line: &[u8]) -> bool {
    line.windows(11).any(|part| part == b"secret_deny")
}

impl Denied {
    /// A line from the server: a `session/new` that asks for the deny gets it, computed here
    /// over this node's own files. A line that cannot be read goes on without it, and the server
    /// then sends no prompt, because nothing answers that the deny was applied.
    async fn apply(&self, line: Vec<u8>) -> Vec<u8> {
        if !marked(&line) {
            return line;
        }
        let Ok(mut message) = serde_json::from_slice::<Value>(&line) else {
            return line;
        };
        if message.get("method").and_then(Value::as_str) != Some("session/new") {
            return line;
        }
        let Some(mut meta) = message
            .pointer("/params/_meta")
            .and_then(Value::as_object)
            .cloned()
        else {
            return line;
        };
        // The walk reads the filesystem: not on the thread that carries the link.
        let applied = tokio::task::spawn_blocking(move || {
            let report = super::tooling::apply_node_deny(&mut meta);
            (meta, report)
        })
        .await;
        let Ok((meta, report)) = applied else {
            return line;
        };
        if let (Some(report), Some(id)) = (report, message.get("id")) {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id.to_string(), report);
        }
        message["params"]["_meta"] = Value::Object(meta);
        let mut sent = message.to_string().into_bytes();
        sent.push(b'\n');
        sent
    }

    /// A line from MARS: the answer to a session opened with the deny says what was applied.
    fn answer(&self, line: Vec<u8>) -> Vec<u8> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.is_empty() {
            return line;
        }
        let Ok(mut message) = serde_json::from_slice::<Value>(&line) else {
            return line;
        };
        if message.get("method").is_some() {
            return line;
        }
        let Some(report) = message
            .get("id")
            .and_then(|id| pending.remove(&id.to_string()))
        else {
            return line;
        };
        let Some(result) = message.get_mut("result").and_then(Value::as_object_mut) else {
            return line;
        };
        let meta = result
            .entry("_meta")
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if !meta.is_object() {
            *meta = Value::Object(serde_json::Map::new());
        }
        if let Some(meta) = meta.as_object_mut() {
            meta.insert(super::tooling::NODE_DENY_META.into(), report);
        }
        let mut sent = message.to_string().into_bytes();
        sent.push(b'\n');
        sent
    }
}

/// Dial, carry, and redial as [`Backoff`] says, until `stop` is set or the token is refused.
pub async fn serve(config: NodeConfig, mut stop: watch::Receiver<bool>) -> Stopped {
    // This machine's external activity, read in the background for as long as `serve` runs.
    struct Abort(Option<tokio::task::JoinHandle<()>>);
    impl Drop for Abort {
        fn drop(&mut self) {
            if let Some(task) = &self.0 {
                task.abort();
            }
        }
    }
    let (held_external, external) = watch::channel(None);
    let _refresher = Abort(
        config
            .external_root
            .clone()
            .map(|root| external_refresher(root, held_external)),
    );
    let mut backoff = Backoff::new(config.first_redial, config.most_redial);
    let mut attempt: u64 = 0;
    loop {
        if *stop.borrow() {
            return Stopped::Asked;
        }
        attempt += 1;
        if let Ok(mut at) = config.dialled_at.lock() {
            at.push(std::time::Instant::now());
        }
        config
            .attempts
            .store(attempt, std::sync::atomic::Ordering::Relaxed);
        say(&format!(
            "node: dialling {}{LINK_PATH}, attempt {attempt}",
            config.server
        ));
        match dial(&config).await {
            Ok(Dialled::Linked(stream, already)) => {
                say(&format!(
                    "node: linked to {} (attempt {attempt})",
                    config.server
                ));
                backoff.reset();
                let ended = tokio::select! {
                    ended = carry(stream, already, &config, external.clone()) => ended,
                    _ = stop.wait_for(|stop| *stop) => "the node was told to stop".into(),
                };
                say(&format!("node: the link ended: {}", ended.how));
                if let Some(commit) = ended.updated {
                    return Stopped::Updated(commit);
                }
            }
            Ok(Dialled::Refused(status @ (401 | 403), why)) => {
                say(&format!(
                    "node: the server refused this node ({status}): {why}. Not dialling again: \
                     pair the node again (mentis-server node join)"
                ));
                return Stopped::Refused(status, why);
            }
            Ok(Dialled::Refused(status, why)) => {
                say(&format!("node: the link was not taken ({status}): {why}"));
            }
            Err(why) => say(&format!("node: dial failed: {why}")),
        }
        let delay = backoff.next_delay();
        say(&format!("node: redialling in {} s", delay.as_secs_f64()));
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            _ = stop.wait_for(|stop| *stop) => return Stopped::Asked,
        }
    }
}

/// The token a token file holds: `{"token": ...}` as `join` writes it, or the token alone.
pub fn read_token(file: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("cannot read the token file {}: {e}", file.display()))?;
    let token = match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(held)) => held
            .get("token")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_default(),
        _ => text.trim().to_owned(),
    };
    if token.is_empty() {
        return Err(format!("{} holds no node token", file.display()));
    }
    Ok(token)
}

/// Write `text` to `file` readable by this user only.
fn write_private(file: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = file.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    }
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    let mut out = open
        .open(file)
        .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    std::io::Write::write_all(&mut out, text.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", file.display()))
}

/// `node join`: the code's secret for a token, at the origin the code names.
pub async fn join(code: &str, token_file: &Path) -> Result<Value, String> {
    let (origin, secret) = links::read_join_code(code)?;
    let (host, port) = server_address(&origin)?;
    let mut stream = connect(&host, port, Duration::from_secs(DIAL_S)).await?;
    let body = json!({"code": secret}).to_string();
    let head = format!(
        "POST {PAIR_PATH} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .await
        .map_err(|e| format!("the pairing failed: {e}"))?;
    let mut answer = Vec::new();
    let _ =
        tokio::time::timeout(Duration::from_secs(DIAL_S), stream.read_to_end(&mut answer)).await;
    let text = String::from_utf8_lossy(&answer);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.split_whitespace().nth(1).unwrap_or("?");
    if status != "200" {
        return Err(format!(
            "the server refused the pairing ({status}): {}",
            body.trim()
        ));
    }
    let paired: Value =
        serde_json::from_str(body.trim()).map_err(|_| format!("not a pairing answer: {body}"))?;
    let (Some(node), Some(token)) = (
        paired.get("node").and_then(Value::as_str),
        paired.get("token").and_then(Value::as_str),
    ) else {
        return Err(format!("not a pairing answer: {body}"));
    };
    let held = json!({"node": node, "server": origin, "token": token,
                      "label": paired.get("label")});
    write_private(
        token_file,
        &serde_json::to_string_pretty(&held).unwrap_or_default(),
    )?;
    Ok(json!({"node": node, "server": origin, "token_file": token_file.display().to_string()}))
}

fn credential_of(brain: Option<&String>, credential: Option<&String>) -> Result<PathBuf, String> {
    match (credential, brain) {
        (Some(file), _) => Ok(PathBuf::from(file)),
        (None, Some(brain)) => Ok(links::credential_path(Path::new(brain))),
        (None, None) => Err(format!("--brain or --credential is needed.\n{USAGE}")),
    }
}

fn refused(why: &str) -> ExitCode {
    eprintln!("mentis-server node: {why}");
    ExitCode::from(crate::launch::EXIT_REFUSED as u8)
}

/// `mentis-server node ...`.
pub fn main(args: &[String]) -> ExitCode {
    let mut words: Vec<String> = Vec::new();
    let mut named: std::collections::HashMap<&str, Vec<String>> = Default::default();
    let mut given = args.iter();
    while let Some(arg) = given.next() {
        match arg.as_str() {
            flag @ ("--server"
            | "--token-file"
            | "--mars"
            | "--workspace"
            | "--brain"
            | "--credential"
            | "--origin"
            | "--label"
            | "--capability"
            | "--job-root"
            | "--job-slots"
            | "--job-cpus"
            | "--job-memory-mb"
            | "--job-disk-floor-gb"
            | "--job-repo"
            | "--job-env"
            | "--binaries-root"
            | "--external-root") => match given.next() {
                Some(value) => named.entry(flag).or_default().push(value.clone()),
                None => return refused(&format!("{flag} needs a value.\n{USAGE}")),
            },
            other if other.starts_with("--") => {
                return refused(&format!("{other} is not an argument.\n{USAGE}"));
            }
            other => words.push(other.to_owned()),
        }
    }
    let one = |flag: &str| named.get(flag).and_then(|values| values.last());
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => return refused(&format!("cannot start: {e}")),
    };
    match words.first().map(String::as_str) {
        Some("pair") => {
            let credential = match credential_of(one("--brain"), one("--credential")) {
                Ok(file) => file,
                Err(why) => return refused(&why),
            };
            let Some(origin) = one("--origin") else {
                return refused(&format!("--origin is needed.\n{USAGE}"));
            };
            if let Err(why) = server_address(origin) {
                return refused(&why);
            }
            let links = Links::new(credential);
            match links.pair(one("--label").map_or("", String::as_str)) {
                Ok((node, secret)) => {
                    println!(
                        "{}",
                        json!({"node": node, "expires_in_s": links::PAIRING_TTL_S,
                               "code": links::join_code(origin, &secret)})
                    );
                    ExitCode::SUCCESS
                }
                Err(why) => refused(&why),
            }
        }
        Some("revoke") => {
            let credential = match credential_of(one("--brain"), one("--credential")) {
                Ok(file) => file,
                Err(why) => return refused(&why),
            };
            let Some(node) = words.get(1) else {
                return refused(&format!("revoke names a node.\n{USAGE}"));
            };
            match Links::new(credential).revoke(node) {
                Ok(ended) => {
                    println!("{}", json!({"node": node, "tokens_ended": ended}));
                    ExitCode::SUCCESS
                }
                Err(why) => refused(&why),
            }
        }
        Some("join") => {
            let (Some(code), Some(file)) = (words.get(1), one("--token-file")) else {
                return refused(&format!("join needs a code and --token-file.\n{USAGE}"));
            };
            match runtime.block_on(join(code, Path::new(file))) {
                Ok(said) => {
                    println!("{said}");
                    ExitCode::SUCCESS
                }
                Err(why) => refused(&why),
            }
        }
        None => {
            let (Some(server), Some(file)) = (one("--server"), one("--token-file")) else {
                return refused(&format!("--server and --token-file are needed.\n{USAGE}"));
            };
            if let Err(why) = server_address(server) {
                return refused(&why);
            }
            let token = match read_token(Path::new(file)) {
                Ok(token) => token,
                Err(why) => return refused(&why),
            };
            let mars = one("--mars")
                .cloned()
                .or_else(|| std::env::var("MENTIS_MARS_COMMAND").ok())
                .unwrap_or_else(|| "mars stdio".into());
            let config = NodeConfig {
                server: server.trim_end_matches('/').to_owned(),
                token,
                mars: command_words(&mars),
                workspaces: named.get("--workspace").cloned().unwrap_or_default(),
                capabilities: match capabilities(
                    named.get("--capability").cloned().unwrap_or_default(),
                ) {
                    Ok(declared) => declared,
                    Err(why) => return refused(&why),
                },
                jobs: match super::node_jobs::JobsConfig::from_flags(&named) {
                    Ok(jobs) => jobs,
                    Err(why) => return refused(&why),
                },
                binaries_root: one("--binaries-root").map(PathBuf::from),
                external_root: match one("--external-root").map(PathBuf::from) {
                    Some(root) if !super::external::paths::valid_root(&root) => {
                        return refused(
                            "--external-root is an absolute path of plain directory names",
                        );
                    }
                    root => root,
                },
                first_redial: FIRST_REDIAL,
                most_redial: MOST_REDIAL,
                attempts: Default::default(),
                dial_timeout: Duration::from_secs(DIAL_S),
                dialled_at: Default::default(),
            };
            // It stops with the process: MARS's stdin is this process's pipe, so MARS sees it end
            // and cleans up after itself, as it does when a link goes.
            let (_stop, stopped) = watch::channel(false);
            match runtime.block_on(serve(config, stopped)) {
                Stopped::Asked => ExitCode::SUCCESS,
                Stopped::Refused(..) => ExitCode::from(crate::launch::EXIT_REFUSED as u8),
                Stopped::Updated(_) => ExitCode::from(super::node_update::EXIT_UPDATED),
            }
        }
        Some(other) => refused(&format!("{other} is not a node command.\n{USAGE}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_on_a_node_gets_the_nodes_own_mentis_bridge() {
        let bridge = Bridge {
            program: r"C:\node\bin\mentis-mcp.exe".into(),
            origin: "http://127.0.0.1:9780".into(),
        };
        for (theirs, method) in [
            ("/srv/releases/r1/bin/mentis-mcp", "session/new"),
            (r"C:\Mentis\bin\mentis-mcp.exe", "session/load"),
        ] {
            let sent = json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": {
                "cwd": "/w",
                "mcpServers": [
                    {"name": "mentis", "command": theirs, "env": [],
                     "args": ["--record", "/srv/brain", "--via", "http://127.0.0.1:8780",
                              "--capability", "tok"]},
                    {"name": "other", "command": "/srv/bin/mentis-mcp", "env": [], "args": []},
                ],
                "_meta": {"mars/mcp": {"intended": {"brain": "/srv/brain",
                                                    "server": "http://127.0.0.1:8780"}}},
            }});
            let got = bridge.apply(format!("{sent}\n").into_bytes());
            assert_eq!(got.last(), Some(&b'\n'));
            let got: Value = serde_json::from_slice(&got).unwrap();
            let mut want = sent.clone();
            want["params"]["mcpServers"][0]["command"] = json!(r"C:\node\bin\mentis-mcp.exe");
            want["params"]["mcpServers"][0]["args"][3] = json!("http://127.0.0.1:9780");
            want["params"]["_meta"]["mars/mcp"]["intended"]["server"] =
                json!("http://127.0.0.1:9780");
            assert_eq!(got, want);
        }
    }

    #[test]
    fn a_line_without_the_servers_bridge_passes_byte_for_byte() {
        let bridge = Bridge {
            program: "/node/mentis-mcp".into(),
            origin: "http://127.0.0.1:9780".into(),
        };
        for line in [
            // Words that only mention the bridge.
            r#"{"jsonrpc":"2.0", "id":1,"method":"session/prompt","params":{"text":"mentis-mcp"}}"#,
            // Somebody's own server under that name, with no run grant.
            r#"{"method":"session/new","params":{"mcpServers":[{"name":"mentis","command":"/x/mentis-mcp","args":[]}]}}"#,
            // Another program.
            r#"{"method":"session/new","params":{"mcpServers":[{"name":"mentis","command":"/x/mentis-mcp.cmd","args":["--capability","t"]}]}}"#,
            "not json mentis-mcp",
        ] {
            let line = format!("{line}\n").into_bytes();
            assert_eq!(bridge.apply(line.clone()), line);
        }
    }

    #[test]
    fn redial_waits_one_second_doubling_to_sixty_and_starts_over_once_linked() {
        let mut backoff = Backoff::default();
        let waits: Vec<u64> = (0..9).map(|_| backoff.next_delay().as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        backoff.reset();
        assert_eq!(backoff.next_delay().as_secs(), 1);
    }

    #[test]
    fn a_name_is_judged_by_the_address_it_resolves_to() {
        let at = |ip: &str| std::net::SocketAddr::new(ip.parse().unwrap(), 9811);
        // A bare MagicDNS name passes the syntax check, and only its resolution decides.
        assert_eq!(
            server_address("http://brians-pc:9811").unwrap(),
            ("brians-pc".into(), 9811)
        );
        assert!(dialable("brians-pc", [at("100.120.152.15")]).is_ok());
        assert!(dialable("brians-pc", [at("fd7a:115c:a1e0::1234")]).is_ok());
        let lan = dialable("brians-pc", [at("192.168.7.10")]).unwrap_err();
        assert!(
            lan.contains("refused") && lan.contains("192.168.7.10"),
            "{lan}"
        );
        assert_eq!(
            dialable("brians-pc", [at("192.168.7.10"), at("100.120.152.15")]).unwrap(),
            [at("100.120.152.15")],
            "only the tailnet address is dialled"
        );
        assert!(
            dialable("x.ts.net", [at("203.0.113.9")]).is_err(),
            "a ts.net name too"
        );
        assert!(dialable("nothing", []).is_err());
        assert!(
            server_address("http://mentis.example.com:9811").is_err(),
            "not a tailnet name"
        );
        assert!(loopback_or_tailnet(
            "fd7a:115c:a1e0:ab12::1".parse().unwrap()
        ));
        assert!(!loopback_or_tailnet("fd7a:115c:a1e1::1".parse().unwrap()));
    }

    #[tokio::test]
    async fn localhost_resolves_to_loopback_and_is_dialable() {
        let got = resolve("localhost", 9).await.unwrap();
        assert!(got.iter().all(|a| a.ip().is_loopback()));
    }

    #[tokio::test]
    async fn a_link_against_the_unavailable_stand_in_says_so_and_spawns_nothing() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stream = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let config = NodeConfig {
            server: "http://127.0.0.1:1".into(),
            token: "token".into(),
            mars: if cfg!(windows) {
                ["cmd.exe", "/d", "/c", "exit", "127"]
                    .map(String::from)
                    .to_vec()
            } else {
                vec!["/bin/false".to_owned()]
            },
            workspaces: Vec::new(),
            capabilities: Vec::new(),
            jobs: None,
            binaries_root: None,
            external_root: None,
            first_redial: FIRST_REDIAL,
            most_redial: MOST_REDIAL,
            attempts: Default::default(),
            dial_timeout: Duration::from_secs(DIAL_S),
            dialled_at: Default::default(),
        };
        let ended = carry(stream, Vec::new(), &config, watch::channel(None).1).await;
        assert_eq!(ended.how, super::super::NO_LOCAL_MARS);
        assert!(ended.updated.is_none());
    }

    #[test]
    fn a_node_dials_only_loopback_or_the_tailnet_and_never_https_in_this_build() {
        assert_eq!(
            server_address("http://127.0.0.1:8781").unwrap(),
            ("127.0.0.1".into(), 8781)
        );
        assert_eq!(
            server_address("http://[::1]:8781/").unwrap(),
            ("::1".into(), 8781)
        );
        assert!(server_address("http://100.101.1.2:8773").is_ok());
        assert!(server_address("http://desktop.tail1234.ts.net:8773").is_ok());
        assert!(server_address("http://localhost:9").is_ok());
        assert!(
            server_address("http://192.168.7.20:8781")
                .unwrap_err()
                .contains("refused")
        );
        assert!(
            server_address("http://100.128.0.1:1").is_err(),
            "outside 100.64/10"
        );
        assert!(
            server_address("https://mentis.example.ts.net")
                .unwrap_err()
                .contains("TLS")
        );
        assert!(server_address("http://127.0.0.1:1/api").is_err());
        assert!(loopback_or_tailnet("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!loopback_or_tailnet("10.0.0.1".parse().unwrap()));
    }
}
