//! The front: owns the public port, answers what the route table gives it, and forwards everything
//! else to Python on its private port, unchanged. `docs/rust/contracts/route-table.md` and
//! `launcher.md` are what it keeps to.
//!
//! **It watches nothing and restarts nothing.** If Python is gone a forwarded request is told so
//! and an owned one is still answered. Nothing here retries: the next request simply tries again.

pub mod activate;
pub mod answers;
pub mod brain;
pub mod checks;
mod capacity;
mod execution;
mod connection;
mod deployed;
mod detached_door;
mod door;
pub mod flights;
pub mod forward;
pub mod forwards;
pub mod grants;
pub mod native_grants;
pub mod head;
pub mod held;
pub mod lanes;
pub mod latency;
mod oidc;
pub mod owner;
mod owner_http;
mod owner_operations;
mod needs_progress;
mod participants;
mod persona;
pub mod artifact_serve;
mod stage;
pub mod perspective;
mod perspective_grounded;
mod perspective_evidence;
pub mod post;
mod probe;
mod release;
mod server;
mod session_door;
pub mod snapshot;
pub mod source;
mod governance;
pub mod tail;
pub mod write_door;
mod dispatch;
pub mod jobs;
mod erasure;

use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mentis_ops::window::Window;
use mentis_record::RecordReader;
use tokio::net::TcpListener;
use tokio::sync::{Notify, Semaphore, watch};

use crate::HANDLERS;
use crate::handlers::Context;
use crate::launch::DRAIN_LIMIT;
use crate::route_table::{LiveRouteTable, REREAD_EVERY, Reread};
use checks::AllowedHosts;
use flights::Flights;
use grants::Mirror;
use latency::Latency;
use owner::OwnerGate;
use snapshot::Snapshots;

/// What the front is started with, by `contracts/launcher.md`'s step 4.
pub struct Config {
    pub brain: PathBuf,
    /// The server's configured workspace; a request's durable repository may narrow this.
    pub workspace: PathBuf,
    pub host: String,
    pub port: u16,
    /// Python's private port, or for J6 and J7 the harness's recorder. Always loopback.
    pub upstream: SocketAddr,
    pub dist: PathBuf,
    pub route_table: Option<PathBuf>,
    /// From `MENTIS_BOOT_SECRET`, never a command line.
    pub secret: String,
    /// [`DRAIN_LIMIT`], but for tests that need a stop to end within them.
    pub drain_limit: Duration,
    /// `--mars <command>` (M1), required: the front is MARS's parent and holds live run state, and
    /// Python reaches MARS through the relay at [`crate::mars::RELAY_PATH`]. MARS is started only
    /// when a relay client connects, so a front nobody relays to never runs it.
    pub mars: Vec<String>,
    /// `--lanes <spec>`, else `MENTIS_LANES`: the admission lanes' limits, over their defaults
    /// (`lanes::Lanes::parse`). `None` is the defaults.
    pub lanes: Option<String>,
    /// `MENTIS_PUBLIC_ORIGIN`, checked: the origin browsers reach this server at, which makes it
    /// exposed (`owner.rs`). `None` for a server reached on loopback only.
    pub public_origin: Option<String>,
}

/// The words for a command line that isn't one.
pub const USAGE: &str = "mentis-server <brain> --workspace <directory> --host <host> --port <port> --upstream http://127.0.0.1:<port> --dist <Fluid's dist> --mars <command> [--route-table <file>] [--lanes <spec>], with MENTIS_BOOT_SECRET in the environment";

impl Config {
    /// Arguments after the program's name, and `MENTIS_BOOT_SECRET`'s value.
    pub fn from_args(args: &[String], secret: Option<String>) -> Result<Config, String> {
        let mut brain = None;
        let mut workspace = None;
        let mut host = None;
        let mut port = None;
        let mut upstream = None;
        let mut dist = None;
        let mut route_table = None;
        let mut mars = None;
        let mut lanes = std::env::var("MENTIS_LANES")
            .ok()
            .filter(|spec| !spec.trim().is_empty());
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let mut value = || {
                args.next()
                    .ok_or_else(|| format!("{arg} needs a value. {USAGE}"))
            };
            match arg.as_str() {
                "--host" => host = Some(value()?.clone()),
                "--workspace" => workspace = Some(PathBuf::from(value()?)),
                "--port" => {
                    let text = value()?;
                    port = Some(
                        text.parse::<u16>()
                            .map_err(|_| format!("--port {text} is not a port"))?,
                    );
                }
                "--upstream" => upstream = Some(parse_upstream(value()?)?),
                "--dist" => dist = Some(PathBuf::from(value()?)),
                "--route-table" => route_table = Some(PathBuf::from(value()?)),
                "--lanes" => {
                    let spec = value()?;
                    lanes::Lanes::parse(spec)?;
                    lanes = Some(spec.clone());
                }
                "--mars" => {
                    let words = crate::mars::command_words(value()?);
                    if words.is_empty() {
                        return Err(format!("--mars needs a command. {USAGE}"));
                    }
                    mars = Some(words);
                }
                other if other.starts_with("--") => {
                    return Err(format!("{other} is not an argument. {USAGE}"));
                }
                other if brain.is_none() => brain = Some(PathBuf::from(other)),
                other => return Err(format!("{other} is one Brain too many. {USAGE}")),
            }
        }
        let needs = |what: &str| format!("{what} is needed. {USAGE}");
        let secret = secret
            .filter(|secret| !secret.is_empty())
            .ok_or_else(|| needs("MENTIS_BOOT_SECRET"))?;
        let public_origin =
            owner::public_origin(std::env::var(owner::PUBLIC_ORIGIN_ENV).ok().as_deref())?;
        Ok(Config {
            brain: brain.ok_or_else(|| needs("A Brain"))?,
            workspace: workspace.ok_or_else(|| needs("--workspace"))?,
            host: host.unwrap_or_else(|| Ipv4Addr::LOCALHOST.to_string()),
            port: port.ok_or_else(|| needs("--port"))?,
            upstream: upstream.ok_or_else(|| needs("--upstream"))?,
            dist: dist.ok_or_else(|| needs("--dist"))?,
            route_table,
            secret,
            drain_limit: DRAIN_LIMIT,
            mars: mars.ok_or_else(|| needs("--mars"))?,
            lanes,
            public_origin,
        })
    }
}

/// `http://127.0.0.1:<port>`, and nothing else: the secret goes to it with every request.
fn parse_upstream(url: &str) -> Result<SocketAddr, String> {
    let refused = || format!("--upstream {url} is not http://127.0.0.1:<port>");
    let port = url.strip_prefix("http://127.0.0.1:").ok_or_else(refused)?;
    let port: u16 = port.parse().map_err(|_| refused())?;
    Ok(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
}

/// One line in the front's log: its stderr, which the launcher appends to `front.log`.
pub fn say(line: &str) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// `hmac.compare_digest` for the secret: its time doesn't say how much of a guess was right.
pub fn secrets_match(presented: &str, secret: &str) -> bool {
    presented.len() == secret.len()
        && presented
            .bytes()
            .zip(secret.bytes())
            .fold(0, |differ, (a, b)| differ | (a ^ b))
            == 0
}

/// Returns once this is true. The channels here are owned by [`Shared`], so they outlive this.
async fn turned_on(flag: &mut watch::Receiver<bool>) {
    while !*flag.borrow_and_update() {
        if flag.changed().await.is_err() {
            return;
        }
    }
}

/// What every connection shares.
pub struct Shared {
    pub(crate) workspace: PathBuf,
    pub(crate) native_bridge: String,
    pub(crate) native_via: String,
    table: LiveRouteTable,
    context: Arc<Context>,
    mirror: Arc<Mirror>,
    pub(crate) native_grants: native_grants::NativeGrants,
    /// The one production switch: native dispatch owns every new hand-off only when this is true.
    native_dispatch: bool,
    /// Process-wide lifecycle ownership for Rust-dispatched runs.
    pub(crate) native_control: crate::mars::control::Control,
    pub(crate) native_drain: crate::mars::drain::Drain,
    pub(crate) native_selection: crate::mars::selection::History,
    pub(crate) native_process: String,
    /// Forwarded reads of the front's own routes: shared, and only so many at once.
    flights: Arc<Flights>,
    upstream: SocketAddr,
    secret: String,
    allowed_hosts: AllowedHosts,
    /// Present only on an exposed front: every API read then needs an owner session.
    owner: Option<Arc<OwnerGate>>,
    /// The owner-write gate exists in loopback mode too, where an explicit trusted-local
    /// installation is authority. It is separate from `owner`, which gates reads only when exposed.
    owner_write: Arc<OwnerGate>,
    /// The same credential's Rust writer, serialized for login, setup, and session changes.
    owner_auth: Arc<std::sync::Mutex<mentis_install::owner_auth::Credential>>,
    owner_cookie_secure: bool,
    owner_public_origin: Option<String>,
    /// OIDC provider configuration beside this Brain (or its explicit environment override).
    owner_providers: std::path::PathBuf,
    /// Pending MFA enrollment secrets, held for ten minutes and never written before confirmation.
    owner_mfa: Arc<std::sync::Mutex<std::collections::HashMap<String, (String, u64)>>>,
    /// Single-use OIDC authorization flights. Restarts deliberately forget them.
    owner_oidc: Arc<std::sync::Mutex<std::collections::HashMap<String, oidc::Pending>>>,
    /// Python's `brain_key`, fixed for this open Brain. An error means a bound write must be
    /// refused as unconfirmed; `Ok(None)` is a Brain with no durable corpus id.
    brain_key: Result<Option<String>, String>,
    latency: Latency,
    /// Every forward of a request Rust owns, by class, and every busy answer instead (`forwards.rs`).
    forwards: forwards::Forwards,
    /// The one activation that may hold a page or an artifact: taken, never waited for.
    activating: Semaphore,
    /// MARS: this front is its parent (M1).
    pub(crate) mars: Arc<crate::mars::Mars>,
    /// What `/api/capacity` last read from it.
    capacity: capacity::Reading,
    identity: server::Identity,
    /// The MARS catalogue `/api/execution` holds (`svc._backends()`).
    execution: Arc<execution::Catalogue>,
    stop_requested: watch::Sender<bool>,
    listener_gone: watch::Sender<bool>,
    in_flight: AtomicUsize,
    quiet: Notify,
    /// The one writer, with `MENTIS_WRITE_DOOR=rust` (`write_door.rs`).
    write_door: Option<write_door::WriteDoor>,
    /// The write families this front answers itself (`MENTIS_RUST_WRITES`, comma-separated:
    /// `leases`; `session_grant` is `POST /api/worker/session`, `session_door.rs`). Empty -- the
    /// default -- forwards every write, as before M3.
    rust_writes: Vec<String>,
    /// A writer of this front's own, opened on the first write it answers when there is no
    /// write door; with the door on, the door's writer is the only one (one writer per Brain).
    writer: std::sync::Mutex<
        Option<
            Arc<(
                mentis_record::write::Writer,
                mentis_record::write::WriterTask,
            )>,
        >,
    >,
    /// Private Source previews and owner-started Source work. Neither has a timer or poller.
    source_plans: Arc<std::sync::Mutex<crate::source_acquisition::Plans>>,
    source_runs: Arc<crate::source_runs::Runs>,
    /// The `write_source` calls being answered now, one per operation key.
    source_writes: Arc<crate::source_write::InFlight>,
    /// Bounded build/test jobs queued and running on linked nodes (`jobs.rs`).
    pub(crate) jobs: Arc<jobs::Jobs>,
    /// This server's own machine's external activity (`MENTIS_EXTERNAL_ROOT`,
    /// `mars/external`): the root, and the last bounded read of it with when it was made.
    pub(crate) external_local: Option<(PathBuf, HeldExternal)>,
}

/// The server's own machine's last external-activity read: when (seconds), and the report.
pub(crate) type HeldExternal = Arc<std::sync::Mutex<Option<(f64, serde_json::Value)>>>;

impl Shared {
    /// Whether this boot has selected the native production dispatcher.
    pub fn native_dispatch(&self) -> bool {
        self.native_dispatch
    }

    /// Whether this front answers `family`'s writes itself.
    pub(super) fn writes(&self, family: &str) -> bool {
        self.rust_writes.iter().any(|f| f == family)
    }

    /// Whether a route the table retires Python's handler for is one this front answers
    /// natively as configured (`forwards::retired_route_answered_here`).
    pub(super) fn answers_retired_route(&self, id: &str) -> bool {
        let writes = |family: &str| self.writes(family);
        forwards::retired_route_answered_here(
            id,
            &forwards::Natively {
                dispatch: self.native_dispatch(),
                mars: self.mars.configured(),
                write_door: self.write_door.is_some(),
                writes: &writes,
            },
        )
    }

    /// The one writer. With `MENTIS_WRITE_DOOR=rust` it is the write door's, so Python's writes
    /// and the front's own go through one writer task. Otherwise it is opened on first use; `None`
    /// when the Brain can't be opened for writing, and then the write forwards, as it always has.
    pub(super) fn writer(&self) -> Option<mentis_record::write::Writer> {
        if let Some(door) = &self.write_door {
            return Some(door.writer().clone());
        }
        let mut held = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.is_none() {
            match mentis_record::write::Writer::open(self.mirror.brain(), Default::default()) {
                Ok(pair) => *held = Some(Arc::new(pair)),
                Err(refused) => {
                    say(&format!(
                        "the Rust writer did not open, so writes forward: {refused:?}"
                    ));
                    return None;
                }
            }
        }
        held.as_ref().map(|pair| pair.0.clone())
    }

    /// The writer if one is open, never opening one: what the record's log line reads.
    fn writer_if_open(&self) -> Option<mentis_record::write::Writer> {
        if let Some(door) = &self.write_door {
            return Some(door.writer().clone());
        }
        self.writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|pair| pair.0.clone())
    }
}

/// Held while a request is in hand, so a stop can wait for it.
struct InFlight<'a>(&'a Shared);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if self.0.in_flight.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.quiet.notify_waiters();
        }
    }
}

impl Shared {
    /// MARS: this front is its parent (M1).
    pub fn mars(&self) -> &Arc<crate::mars::Mars> {
        &self.mars
    }

    /// Forwards of requests Rust owns, by class, and its busy answers by lane.
    pub fn forwards(&self) -> &forwards::Forwards {
        &self.forwards
    }

    fn begin(&self) -> InFlight<'_> {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        InFlight(self)
    }

    /// Stop taking connections, returning once a new one is refused by the operating system.
    async fn stop_accepting(&self) {
        self.stop_requested.send_replace(true);
        turned_on(&mut self.listener_gone.subscribe()).await;
    }

    async fn drained(&self, limit: Duration) -> bool {
        let wait = async {
            loop {
                let quiet = self.quiet.notified();
                if self.in_flight.load(Ordering::SeqCst) == 0 {
                    return;
                }
                quiet.await;
            }
        };
        tokio::time::timeout(limit, wait).await.is_ok()
    }
}

/// A front that refused to start, in words. Exit 3.
#[derive(Debug, PartialEq, Eq)]
pub struct Refused(pub String);

/// A front bound and answering.
pub struct Running {
    pub address: SocketAddr,
    pub shared: Arc<Shared>,
    listener: TcpListener,
    /// Where the node-only listener (`MENTIS_NODE_LISTEN`) binds, when node links are on.
    pub node_listen: Option<SocketAddr>,
    drain_limit: Duration,
}

/// `MENTIS_NODE_LISTEN=<address>:<port>`: a second listener that serves execution nodes only
/// (`connection::serve_nodes`), at an address a node may link from: a tailnet address (or
/// loopback), never a LAN one, since a node link travels unencrypted (`mars/node.rs`). It exists
/// so a server whose owner credential is trusted-local, and so may not be exposed (`owner.rs`),
/// can still take execution nodes: nothing of the owner's interface or authority is reachable on
/// it.
pub const NODE_LISTEN_ENV: &str = "MENTIS_NODE_LISTEN";

/// The node-only listener's address, checked; `None` when not asked for.
pub fn node_listen_address(value: Option<&str>) -> Result<Option<SocketAddr>, String> {
    let Some(text) = value.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    let address: SocketAddr = text
        .parse()
        .map_err(|_| format!("{NODE_LISTEN_ENV}={text} is not an <address>:<port>"))?;
    if !crate::mars::node::loopback_or_tailnet(address.ip()) {
        return Err(format!(
            "{NODE_LISTEN_ENV}={text}: a node listener binds a tailnet (100.64.0.0/10, fd7a:115c:a1e0::/48) or loopback address only; a node link is not encrypted"
        ));
    }
    Ok(Some(address))
}

impl Running {
    /// The table of grants this front admits natively dispatched runs by, for a test that stands
    /// in for the dispatcher.
    #[doc(hidden)]
    pub fn native_grants(&self) -> native_grants::NativeGrants {
        self.shared.native_grants.clone()
    }

    /// Serve until a planned stop has finished, up to the drain limit. Anything still running past
    /// it is cut when the process ends.
    pub async fn serve(self) {
        let Running {
            shared,
            listener,
            node_listen,
            drain_limit,
            ..
        } = self;
        if let Some(at) = node_listen {
            let nodes = shared.clone();
            tokio::spawn(async move {
                let mut stopping = nodes.stop_requested.subscribe();
                // Bind, retrying every 30 s while the address is not up; said once per reason.
                let mut said: Option<String> = None;
                let node_listener = loop {
                    match TcpListener::bind(at).await {
                        Ok(bound) => {
                            say(&format!("node listener: on {at}, serving execution nodes only"));
                            break bound;
                        }
                        Err(error) => {
                            let why = error.to_string();
                            if said.as_deref() != Some(why.as_str()) {
                                say(&format!(
                                    "node listener: cannot listen on {at} yet ({why}); trying again every 30 s"
                                ));
                                said = Some(why);
                            }
                        }
                    }
                    tokio::select! {
                        () = turned_on(&mut stopping) => return,
                        () = tokio::time::sleep(Duration::from_secs(30)) => {}
                    }
                };
                loop {
                    tokio::select! {
                        () = turned_on(&mut stopping) => break,
                        accepted = node_listener.accept() => match accepted {
                            Ok((client, peer)) => {
                                tokio::spawn(connection::serve_nodes(client, peer, nodes.clone()));
                            }
                            Err(error) => {
                                say(&format!("node listener: accepting failed: {error}"));
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        },
                    }
                }
            });
        }
        let log = spawn_latency_log(shared.clone());
        let external = spawn_external_local(shared.clone());
        let mirror = shared.mirror.clone();
        let mirroring = tokio::spawn(async move { mirror.run().await });
        spawn_reread(shared.clone());
        let due = spawn_magnet_due(shared.clone());

        let mut stopping = shared.stop_requested.subscribe();
        loop {
            tokio::select! {
                () = turned_on(&mut stopping) => break,
                accepted = listener.accept() => match accepted {
                    Ok((client, peer)) => {
                        tokio::spawn(connection::serve(client, peer, shared.clone()));
                    }
                    Err(error) => {
                        say(&format!("accepting a connection failed: {error}"));
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                },
            }
        }
        // Closing the socket is what refuses the next connection.
        drop(listener);
        shared.listener_gone.send_replace(true);
        say("stopping: not accepting, finishing what is in hand");
        if !shared.drained(drain_limit).await {
            say("stopping: the drain limit passed with calls still in hand; they are cut");
        }
        log.abort();
        if let Some(external) = external {
            external.abort();
        }
        mirroring.abort();
        if let Err(error) = due.await {
            say(&format!(
                "the scheduled Magnet keeper ended unexpectedly: {error}"
            ));
        }
        for line in shared.latency.lines_if_changed() {
            say(&line);
        }
        say("stopped");
    }
}

fn spawn_magnet_due(shared: Arc<Shared>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let attempts = Arc::new(crate::magnet_due::Attempts::default());
        let mut stopping = shared.stop_requested.subscribe();
        loop {
            if *stopping.borrow() {
                break;
            }
            let pass_shared = shared.clone();
            let pass_attempts = attempts.clone();
            let cancelled = Arc::new(AtomicBool::new(false));
            let pass_cancelled = cancelled.clone();
            let mut pass = tokio::task::spawn_blocking(move || {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0.0, |value| value.as_secs_f64());
                crate::magnet_due::one_pass(
                    pass_shared.context.record.as_ref(),
                    pass_shared.mirror.brain(),
                    now,
                    &pass_attempts,
                    pass_shared.owner_write.scheduled_allowed(),
                    true,
                    |collection, actor| {
                        source::scheduled_refresh(
                            &pass_shared,
                            collection,
                            actor,
                            pass_cancelled.clone(),
                        )
                    },
                    |due| activate::scheduled_activate(&pass_shared, due, pass_cancelled.clone()),
                )
            });
            let mut ending = false;
            let result = tokio::select! {
                result = &mut pass => result,
                () = turned_on(&mut stopping) => {
                    ending = true;
                    cancelled.store(true, Ordering::Relaxed);
                    pass.await
                }
                () = tokio::time::sleep(Duration::from_secs_f64(
                    crate::magnet_due::ACTIVATE_WITHIN_S,
                )) => {
                    cancelled.store(true, Ordering::Relaxed);
                    let result = pass.await;
                    say("scheduled Magnet pass reached its 120 second bound");
                    result
                }
            };
            match result {
                Ok(Ok(_)) => {}
                Ok(Err(why)) => say(&format!("scheduled Magnet pass failed: {why}")),
                Err(error) => say(&format!("scheduled Magnet pass failed: {error}")),
            }
            if ending {
                break;
            }
            tokio::select! {
                () = turned_on(&mut stopping) => break,
                () = tokio::time::sleep(Duration::from_secs_f64(
                    crate::magnet_due::PASS_EVERY_S,
                )) => {}
            }
        }
    })
}

/// Open the Brain, then [`start_with`].
pub async fn start(config: Config) -> Result<Running, Refused> {
    let record =
        brain::open::<brain::Opener>(&config.brain).map_err(|why| Refused(why.to_string()))?;
    // A SERVER NEVER HALF-RUNS ON A READ-ONLY BRAIN, as Python's refuses to start on one: a schema
    // that needs attention is refused here in its words, whoever would write it. A harmless
    // warning is said and the Brain served.
    let schema = mentis_record::schema_status(&config.brain)
        .map_err(|why| Refused(why.to_string()))?;
    if let Some(why) = schema.needs_attention(&config.brain.display().to_string()) {
        return Err(Refused(why));
    }
    for warning in &schema.warnings {
        say(&format!("schema: WARNING: {warning}"));
    }
    start_with(config, record).await
}

/// Bind and get ready, or refuse. Nothing has been served when this returns an error.
pub async fn start_with(config: Config, record: Arc<dyn RecordReader>) -> Result<Running, Refused> {
    let native_dispatch = dispatch_setting(std::env::var(crate::launch::DISPATCH_ENV).ok().as_deref())
        .map_err(Refused)?;
    let table = LiveRouteTable::start(config.route_table.as_deref(), HANDLERS)
        .map_err(|why| Refused(why.to_string()))?;
    // A FRONT REACHED OVER A NETWORK NEVER TRUSTS ITS "LOCAL" OWNER, and gates every API read.
    let exposure = owner::exposure(&config.host, config.public_origin.as_deref());
    let owner_public_origin = config.public_origin.clone();
    let owner_providers = oidc::path(&config.brain);
    let owner_cookie_secure = config
        .public_origin
        .as_deref()
        .is_some_and(|origin| origin.starts_with("https://"));
    let named = std::env::var(owner::CREDENTIAL_ENV).ok();
    let credential = owner::credential_path(&config.brain, named.as_deref());
    let owner_auth = Arc::new(std::sync::Mutex::new(
        mentis_install::owner_auth::Credential::new(credential.clone()),
    ));
    let owner_write = Arc::new(OwnerGate::new(
        credential,
        exposure.clone().unwrap_or_else(|| "loopback only".into()),
        exposure.is_some(),
    ));
    let owner = exposure.map(|_| Arc::clone(&owner_write));
    let brain_key = brain::key(&config.brain, record.as_ref());
    if let Some(gate) = &owner
        && gate.trusted_local()
    {
        return Err(Refused(format!(
            "this server is reached over a network ({}) and its owner credential ({}) is in trusted-local mode, which would make every caller the owner: set a passphrase with `mentis owner set --config <configuration file>`, or serve on 127.0.0.1 only",
            gate.why,
            gate.file().display()
        )));
    }
    let mut allowed_hosts = AllowedHosts::from_env();
    if let Some(host) = config.public_origin.as_deref().and_then(owner::origin_host) {
        allowed_hosts.add(&host);
    }
    let listener = TcpListener::bind((config.host.as_str(), config.port))
        .await
        .map_err(|error| {
            Refused(format!(
                "cannot listen on {}:{}: {error}",
                config.host, config.port
            ))
        })?;
    let address = listener
        .local_addr()
        .map_err(|error| Refused(format!("cannot read the bound address: {error}")))?;
    let write_door = write_door::WriteDoor::from_env(&config.brain).map_err(Refused)?;
    let (stop_requested, _) = watch::channel(false);
    let (listener_gone, _) = watch::channel(false);
    let window = Arc::new(Window::new(&config.brain, &config.dist));
    let admission = match config.lanes.as_deref() {
        Some(spec) => lanes::Lanes::parse(spec).map_err(Refused)?,
        None => lanes::Lanes::default(),
    };
    let mars = Arc::new(crate::mars::Mars::new(
        config.mars,
        Arc::new(crate::mars::runs::Runs::new()),
    ));
    if let Some(links) = crate::mars::links::Links::from_env(&config.brain) {
        // Off unless asked (`MENTIS_NODE_LINKS=1`): execution nodes may link on this port.
        say(&format!(
            "node links: on, checked against {}",
            links.credential().display()
        ));
        mars.enable_links(links);
    }
    let snapshots = Snapshots::held(mars.runs().clone(), record.clone());
    let native_via = config.public_origin.clone().unwrap_or_else(|| {
        let host = if config.host.contains(':') && !config.host.starts_with('[') {
            format!("[{}]", config.host)
        } else {
            config.host.clone()
        };
        format!("http://{host}:{}", address.port())
    });
    let native_bridge = std::env::current_exe()
        .ok()
        .map(|path| {
            path.with_file_name(format!("mentis-mcp{}", std::env::consts::EXE_SUFFIX))
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_else(|| "mentis-mcp".into());
    let native_drain = if native_dispatch {
        let drain_runs = mars.runs().clone();
        crate::mars::drain::Drain::with_observer(move |state| {
            let draining = state.draining.as_ref().map(dispatch::public_drain);
            drain_runs.native_drain(draining.as_ref(), state.admitted);
        })
    } else {
        crate::mars::drain::Drain::default()
    };
    let shared = Arc::new(Shared {
        workspace: config.workspace,
        native_bridge,
        native_via,
        table,
        context: Arc::new(Context {
            dist: config.dist,
            brain: config.brain.clone(),
            brain_key: brain_key.clone(),
            snapshots: Arc::new(snapshots),
            record,
            window,
            runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
            needs_you: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
        }),
        mirror: Arc::new(Mirror::new(
            config.upstream,
            config.secret.clone(),
            config.brain,
        )),
        native_grants: native_grants::NativeGrants::default(),
        native_dispatch,
        native_control: crate::mars::control::Control::default(),
        native_drain,
        native_selection: crate::mars::selection::History::default(),
        capacity: capacity::Reading::default(),
        identity: server::Identity::at_start(),
        execution: Arc::default(),
        native_process: format!(
            "{}-{}",
            std::process::id(),
            crate::session_grant::uuid4().unwrap_or_else(|_| "native".into())
        ),
        flights: Arc::new(Flights::with_lanes(
            config.upstream,
            Arc::new(admission),
            flights::SHARED_READ_GIVE_UP,
        )),
        upstream: config.upstream,
        secret: config.secret,
        allowed_hosts,
        owner,
        owner_write,
        owner_auth,
        owner_cookie_secure,
        owner_public_origin,
        owner_providers,
        owner_mfa: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        owner_oidc: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        brain_key,
        latency: Latency::default(),
        forwards: forwards::Forwards::default(),
        activating: Semaphore::new(1),
        mars,
        stop_requested,
        listener_gone,
        in_flight: AtomicUsize::new(0),
        quiet: Notify::new(),
        write_door,
        rust_writes: std::env::var("MENTIS_RUST_WRITES")
            .unwrap_or_default()
            .split(',')
            .map(|f| f.trim().to_owned())
            .filter(|f| !f.is_empty())
            .collect(),
        writer: std::sync::Mutex::new(None),
        source_plans: Arc::new(std::sync::Mutex::new(
            crate::source_acquisition::Plans::production(),
        )),
        source_runs: Arc::new(crate::source_runs::Runs::production()),
        source_writes: Arc::default(),
        jobs: Arc::default(),
        external_local: match std::env::var_os(EXTERNAL_ROOT_ENV).map(PathBuf::from) {
            Some(root) if crate::mars::external::paths::valid_root(&root) => {
                say(&format!("external activity: this machine's root is {}", root.display()));
                Some((root, Arc::default()))
            }
            Some(_) => {
                say(&format!(
                    "external activity: {EXTERNAL_ROOT_ENV} is not an absolute path of plain directory names; not read"
                ));
                None
            }
            None => None,
        },
    });
    // THE KEPT CURRENT WORK (`mentis_ops::current_work`): built from the record now, on a thread of
    // its own, and brought up to date as readers ask or every `MAINTAIN` -- Python's approved
    // keeper (`current_work.CurrentWork.start`), with its bounds. No request builds it.
    let held_runs = shared.context.snapshots.runs().clone();
    let observe: crate::work_items::Observer =
        Arc::new(move || crate::work_items::kept_front_observed(&held_runs));
    let kept = crate::work_items::KeptItems::observing(shared.context.brain.clone(), observe);
    shared.context.current_work.set_projector(kept.clone());
    // WHAT THE SERVER RUNS, for work that recorded commits: read once, from the code root the
    // launcher names; with none named, work that recorded commits stays Python's to word
    if let Some(deployed) = std::env::var_os(crate::launch::CODE_ENV)
        .and_then(|code| deployed::of_code(std::path::Path::new(&code)))
    {
        kept.set_deployed(deployed);
    }
    shared
        .context
        .current_work
        .start(shared.context.record.clone());
    if let (Some(file), Some(digest)) = (&config.route_table, shared.table.started_on()) {
        say(&format!("route table {}: {digest}", file.display()));
    }
    say(&format!(
        "answering on {address}, forwarding to {}",
        shared.upstream
    ));
    if shared.native_dispatch {
        say("dispatch: native production owner");
        dispatch::recover_startup(&shared);
        // Jobs queued or running when this server last stopped are reported unknown.
        if let Some(writer) = shared.writer() {
            jobs::recover(&shared, writer);
        }
    }
    if let Some(gate) = &shared.owner {
        say(&format!(
            "reached over a network ({}): every API read needs an owner session ({})",
            gate.why,
            gate.file().display()
        ));
    }
    if let Ok(credential) = shared.owner_auth.lock()
        && let Ok(Some(code)) = credential.setup_code()
    {
        say(&format!("owner setup: /owner/setup?code={code}"));
    }
    // The node-only listener: only with node links on. It binds in `serve`, and keeps trying
    // while its address is not up (a tailnet that starts after this server, say).
    let node_listen = if shared.mars.links_enabled() {
        match node_listen_address(std::env::var(NODE_LISTEN_ENV).ok().as_deref()) {
            Ok(at) => at,
            Err(why) => {
                say(&format!("node listener: not started: {why}"));
                None
            }
        }
    } else {
        None
    };
    Ok(Running {
        address,
        shared,
        listener,
        node_listen,
        drain_limit: config.drain_limit,
    })
}

fn dispatch_setting(value: Option<&str>) -> Result<bool, String> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(false),
        Some("rust") => Ok(true),
        Some(value) => Err(format!(
            "{}={value:?} is not supported; use rust or leave it unset",
            crate::launch::DISPATCH_ENV
        )),
    }
}

/// The server's own machine's external-activity root (`mars/external`): unset, none is read.
pub const EXTERNAL_ROOT_ENV: &str = "MENTIS_EXTERNAL_ROOT";

/// Read this machine's external-activity exports now and every `machine::REFRESH`, as a node
/// does for its hello: bounded, read-only, off the async workers. Nothing when none is configured.
fn spawn_external_local(shared: Arc<Shared>) -> Option<tokio::task::JoinHandle<()>> {
    let (root, held) = shared.external_local.clone()?;
    Some(tokio::spawn(async move {
        let busy = Arc::new(AtomicBool::new(false));
        loop {
            let at_root = root.clone();
            let read = crate::mars::external::bounded_read(
                &busy,
                crate::mars::external::READ_LIMIT,
                move || crate::mars::external::collect_root_value(&at_root),
            )
            .await;
            let at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64());
            *held.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((at, read));
            tokio::time::sleep(crate::mars::machine::REFRESH).await;
        }
    }))
}

fn spawn_latency_log(shared: Arc<Shared>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(latency::LOG_EVERY);
        every.tick().await;
        let mut record = latency::RecordLog::default();
        loop {
            every.tick().await;
            for line in shared.latency.lines_if_changed() {
                say(&line);
            }
            let pools = shared.context.record.pool_stats();
            let writer = shared.writer_if_open().map(|w| w.stats());
            let kept = shared.context.current_work.stats();
            if let Some(line) = record.line_if_changed(pools.as_deref(), writer.as_ref(), &kept) {
                say(&line);
            }
        }
    })
}

/// The table's file, looked at each [`REREAD_EVERY`] on a blocking thread, for the process's life.
/// A front on the table in the binary has nothing to look at and starts none of this.
fn spawn_reread(shared: Arc<Shared>) {
    let Some(file) = shared.table.file().map(PathBuf::from) else {
        return;
    };
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(REREAD_EVERY);
            match shared.table.reread() {
                Reread::Unchanged => {}
                Reread::Taken { digest } => {
                    say(&format!("route table {}: {digest}", file.display()));
                }
                Reread::Refused(why) => {
                    say(&format!(
                        "route table {} refused, the last good one stays: {why}",
                        file.display()
                    ));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    const WHOLE: &[&str] = &[
        r"C:\b",
        "--workspace",
        r"C:\w",
        "--host",
        "127.0.0.1",
        "--port",
        "8861",
        "--upstream",
        "http://127.0.0.1:18861",
        "--dist",
        r"C:\d",
        "--mars",
        "mars stdio",
    ];

    #[test]
    fn step_four_s_command_is_understood() {
        let config = Config::from_args(&args(WHOLE), Some("s".into())).unwrap_or_else(|why| {
            panic!("{why}");
        });
        assert_eq!(config.port, 8861);
        assert_eq!(config.upstream.port(), 18861);
        assert!(config.upstream.ip().is_loopback());
        assert_eq!(config.drain_limit, DRAIN_LIMIT);
        assert!(config.route_table.is_none());
        assert_eq!(config.mars, ["mars", "stdio"]);
    }

    fn refused(words: &[&str], secret: Option<&str>) -> String {
        match Config::from_args(&args(words), secret.map(str::to_owned)) {
            Ok(_) => panic!("{words:?} was taken"),
            Err(why) => why,
        }
    }

    #[test]
    fn a_command_line_that_is_not_one_is_refused_in_words() {
        assert!(refused(WHOLE, None).contains("MENTIS_BOOT_SECRET"));
        assert!(refused(WHOLE, Some("")).contains("MENTIS_BOOT_SECRET"));
        assert!(refused(&["--host"], Some("s")).contains("--host needs a value"));
        assert!(refused(&["--what", "x"], Some("s")).contains("not an argument"));
        assert!(refused(&[r"C:\b", r"C:\c"], Some("s")).contains("one Brain too many"));
        assert!(refused(&["--port", "x"], Some("s")).contains("not a port"));
        let without_mars = &WHOLE[..WHOLE.len() - 2];
        assert!(refused(without_mars, Some("s")).contains("--mars is needed"));
    }

    #[test]
    fn the_secret_only_ever_goes_to_a_loopback_upstream() {
        for url in [
            "http://evil.example:1",
            "http://localhost:1",
            "https://127.0.0.1:1",
            "http://127.0.0.1",
            "http://127.0.0.1:1/x",
            "http://127.0.0.1:99999",
        ] {
            assert!(parse_upstream(url).is_err(), "{url}");
        }
    }

    #[test]
    fn secrets_compare_whole() {
        assert!(secrets_match("abc", "abc"));
        assert!(!secrets_match("abd", "abc"));
        assert!(!secrets_match("ab", "abc"));
        assert!(!secrets_match("", "abc"));
    }

    #[test]
    fn production_dispatch_has_one_explicit_switch() {
        assert_eq!(dispatch_setting(None), Ok(false));
        assert_eq!(dispatch_setting(Some("")), Ok(false));
        assert_eq!(dispatch_setting(Some("rust")), Ok(true));
        assert!(dispatch_setting(Some("python")).is_err());
        assert!(dispatch_setting(Some("native")).is_err());
    }
}

#[cfg(test)]
mod node_listen_tests {
    use super::node_listen_address;

    #[test]
    fn the_node_listener_binds_a_tailnet_or_loopback_address_only() {
        assert_eq!(node_listen_address(None).unwrap(), None);
        assert_eq!(node_listen_address(Some(" ")).unwrap(), None);
        assert!(node_listen_address(Some("100.120.152.15:8761")).unwrap().is_some());
        assert!(node_listen_address(Some("127.0.0.1:8761")).unwrap().is_some());
        assert!(node_listen_address(Some("192.168.5.16:8761")).unwrap_err().contains("tailnet"));
        assert!(node_listen_address(Some("0.0.0.0:8761")).is_err());
        assert!(node_listen_address(Some("100.120.152.15")).is_err());
    }
}
