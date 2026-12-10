//! MARS as the front's child and native dispatch transport. The front starts `mars stdio`, speaks
//! ACP with it directly for production runs, and retains `POST /private/mars` as a loopback,
//! boot-secret compatibility relay. Every transport event passes through this owner, so the front
//! holds live run state ([`runs::Runs`]) without asking Python for it.
//!
//! **The retained compatibility relay:**
//! - A legacy client may ask for a run with ACP itself: `session/new` (carrying `_meta["mentis/instance"]`,
//!   the handle the run is performed on, which the front strips before MARS sees it), then
//!   `session/prompt`; it stops one with `session/cancel`. It receives the run's events as ACP
//!   `session/update` and `session/request_permission`, which it answers as before.
//! - `_mentis/live` is retired. Native dispatch owns run state directly; a stale private
//!   notification is ignored and never reaches MARS.
//!
//! **Execution nodes** (`C:\Work\evidence\rust-first-2026-11-28\DEPLOYMENT-TOPOLOGIES.md`). MARS is
//! one execution node behind a [`Link`]: the child `mars stdio` is node [`LOCAL`], and a remote node
//! is a stream the node dialled in on ([`links`], off unless configured). A relay client names the
//! node a run goes to with `session/new`'s `_meta["mentis/node"]` (stripped, as `mentis/instance`
//! is), and a sessionless request such as `_mars/capacity` with `params["mentis/node"]`. Everything
//! else follows its session to its node. Nothing named is node `local`: with no node linked, every
//! byte goes where it went before nodes. A node that goes away ends its runs `interrupted` (the
//! client that asked is answered so, and told `_mentis/node` `gone`), as the front's own death does;
//! when it links again, clients are told `_mentis/node` `linked` with `recover: true`, and Python
//! runs its bounded recovery once ([`web.after_front_restart`]).
//!
//! **What this is not.** It restarts nothing and watches nothing. MARS is started when a relay client
//! connects and none is running, once per connection, as Python's `_ensure_connection` made "exactly
//! one fresh start attempt" per call. If MARS exits, every relay connection is closed; the next one
//! Python opens starts MARS again. No loop, timer or retry is behind that. A remote node redials on
//! its own side ([`node`]); the server never dials a node.

pub mod admission;
pub mod auth;
pub mod authority;
pub mod capacity;
pub mod capacity_policy;
pub mod capacity_view;
pub mod chooser;
pub mod completion;
pub mod continuity;
pub mod control;
pub mod coordinator;
pub mod drain;
pub mod durable;
pub mod evidence;
pub mod external;
pub mod governance;
pub mod failure;
pub mod handoff;
pub mod holds;
pub mod links;
pub mod machine;
pub mod managed;
pub mod manifest;
pub mod observe;
pub mod mode;
pub mod model;
pub mod node;
pub mod node_jobs;
pub mod node_update;
pub mod outcome;
pub mod owed;
pub mod permissions;
pub mod redact;
pub mod policy;
pub mod production;
pub mod prompt;
mod prompt_text;
pub mod provenance;
pub mod quota;
pub mod runtime_catalogue;
pub mod recovery;
pub mod reply;
pub mod run_reply;
pub mod runs;
pub mod selection;
pub mod stale;
pub mod start;
pub mod stop;
pub mod tooling;
pub mod workflow;
pub mod workspace;

use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};

use crate::front::say;
use runs::Runs;

/// Where Python connects for the relay. `/private/`, so only loopback with the secret reaches it.
pub const RELAY_PATH: &str = "/private/mars";
/// The `Upgrade` token the relay answers `101` to.
pub const UPGRADE: &str = "mentis-acp";
/// The longest single message relayed, as Python's `_STREAM_LIMIT` (16 MiB) and some.
const MOST_LINE: usize = 64 * 1024 * 1024;
/// Lines of MARS's stderr kept to say when it exits, as Python's `_stderr_tail`.
const STDERR_KEPT: usize = 40;
/// Where `session/new` carries the instance a run is performed on.
pub const INSTANCE_META: &str = "mentis/instance";
/// The execution node the front's own child `mars stdio` is.
pub const LOCAL: &str = "local";

/// The server's own node's declared capabilities (`MENTIS_NODE_CAPABILITIES`, comma-separated,
/// judged as a linked node's `--capability`), as the facts a linked node's hello carries; `None`
/// when it declares none or the list is not one.
pub fn local_facts() -> Option<Value> {
    let given: Vec<String> = std::env::var("MENTIS_NODE_CAPABILITIES")
        .ok()?
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    match node::capabilities(given) {
        Ok(declared) if !declared.is_empty() => Some(json!({"capabilities": declared})),
        Ok(_) => None,
        Err(why) => {
            crate::front::say(&format!("MENTIS_NODE_CAPABILITIES ignored: {why}"));
            None
        }
    }
}
/// The commit this server was built from (`build.rs`), `None` when the build had no checkout.
/// A linked node's hello carries its own (`commit`), so the two releases can be compared.
pub fn build_commit() -> Option<&'static str> {
    option_env!("MENTIS_BUILD_COMMIT")
}

/// Why a linked node's binaries cannot take this server's work: they were built from another
/// commit than the server's, or are older than the hello's `commit` and say none. A release moves
/// the server and the bridge it hands every run together, so a node still on the previous release
/// would run fixed behaviour silently old (accept6 D8: `return_artifact` refused on such a node).
/// `None` when the node is this server's own, has said no hello yet, or the server's own build is
/// unknown (nothing to compare against).
pub fn build_differs(node: &str, facts: Option<&Value>) -> Option<String> {
    build_differs_from(build_commit(), node, facts)
}

pub(crate) fn build_differs_from(
    server: Option<&str>,
    node: &str,
    facts: Option<&Value>,
) -> Option<String> {
    if node == LOCAL {
        return None;
    }
    let (server, facts) = (server?, facts?);
    let short = |commit: &str| commit.chars().take(12).collect::<String>();
    match facts.get("commit").and_then(Value::as_str) {
        Some(theirs) if theirs.eq_ignore_ascii_case(server) => None,
        Some(theirs) => Some(format!(
            "execution node {node} runs build {} but this server is build {}: update the node's \
             binaries with this release (or unlink it)",
            short(theirs),
            short(server)
        )),
        None => Some(format!(
            "execution node {node} runs an older build that does not report its commit (this \
             server is build {}): update the node's binaries with this release (or unlink it)",
            short(server)
        )),
    }
}

/// Where `session/new`'s `_meta`, or a sessionless request's `params`, names the node it goes to.
pub const NODE_META: &str = "mentis/node";
/// A node's hello (node to server), and the server's word of a node to relay clients.
pub const NODE_METHOD: &str = "_mentis/node";
/// The ids the relay gives a remote node's requests to a client: two nodes' MARS number theirs
/// alike, so a client's answer must say which node asked.
const NODE_ASK_PREFIX: &str = "mentis-node:";
/// How long the front waits for a node's answer to a question of its own ([`Mars::ask_node`]).
/// Longer than MARS may take to give one: its first `_mars/backends` answers at its own 10 s bound
/// while a backend is still starting, and waiting exactly that long lost the whole listing, so the
/// first dispatch found no runtime at all.
const OWN_ASK_S: u64 = 15;
/// A remote offer must allow MARS's legitimate cold first probe to use its own ask bound. Offers
/// run concurrently, so a silent node spends this once for the set, not once before every peer.
const REMOTE_OFFER_S: u64 = OWN_ASK_S;
/// Starting the local MARS may legitimately consume each of initialize, catalogue and capacity's
/// own bound. It is still bounded independently of every linked node.
const LOCAL_OFFER_S: u64 = OWN_ASK_S * 3 + 5;
const NATIVE_EVENT_CHANNEL: usize = 256;
const NATIVE_EVENT_RETAINED: usize = 128;
static NEXT_LINK_GENERATION: AtomicU64 = AtomicU64::new(0);

/// One execution node and one MARS backend on it. Runtime names are only unique within their node.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Placement {
    pub node: String,
    pub runtime: String,
    /// Identity of the exact node link whose offer was selected. A reconnect is a new generation.
    pub generation: u64,
}

/// What one node offered when dispatch asked it, without combining same-named runtimes across
/// nodes. A failed catalogue or capacity question is kept beside the other answer.
#[derive(Clone, Debug, serde::Serialize)]
pub struct NodeOffer {
    pub node: String,
    pub generation: u64,
    pub facts: Option<Value>,
    pub backends: Vec<Value>,
    pub capacity: Value,
    pub backends_error: Option<String>,
    pub capacity_error: Option<String>,
}

impl NodeOffer {
    /// Choose `runtime` on this already-chosen node. Only a backend explicitly advertised as
    /// available is eligible, and one MARS reports as not signed in is refused rather than
    /// started to die at delivery. Capacity is selection evidence, not authority to reject an
    /// explicit node/runtime placement; MARS owns the definitive admission decision.
    pub fn place(&self, runtime: &str) -> Result<Placement, String> {
        if let Some(why) = build_differs(&self.node, self.facts.as_ref()) {
            return Err(why);
        }
        let backend = self
            .backends
            .iter()
            .find(|backend| backend.get("id").and_then(Value::as_str) == Some(runtime))
            .ok_or_else(|| format!("execution node {} offers no runtime {runtime}", self.node))?;
        if backend.get("available") != Some(&Value::Bool(true)) {
            return Err(format!(
                "runtime {runtime} is not available on execution node {}",
                self.node
            ));
        }
        if backend.get("authenticated") == Some(&Value::Bool(false)) {
            return Err(format!(
                "runtime {runtime} on execution node {} is not signed in, by MARS's own report",
                self.node
            ));
        }
        Ok(Placement {
            node: self.node.clone(),
            runtime: runtime.to_owned(),
            generation: self.generation,
        })
    }
}

/// Opening one fresh ACP session. Coordination, grants and Brain writes belong above this
/// transport; prompt delivery is deliberately a separate operation.
#[derive(Clone, Debug)]
pub struct RunSpec {
    pub instance: String,
    pub placement: Placement,
    pub cwd: String,
    pub mcp_servers: Vec<Value>,
    pub meta: serde_json::Map<String, Value>,
    pub open_timeout: std::time::Duration,
    pub cleanup_timeout: std::time::Duration,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeErrorKind {
    Cancelled,
    Timeout,
    StalePlacement,
    Transport,
    Protocol,
    Permission,
    Interrupted,
    BackendUnavailable,
    AdmissionRefused,
    /// The runtime refused at delivery: not signed in (ACP's -32000, Python's `auth_required`).
    AuthRequired,
    /// The runtime's own quota refused the turn (MARS `rate_limited`, Python's `rate_limited`).
    RateLimited,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct NativeError {
    pub kind: NativeErrorKind,
    pub phase: &'static str,
    pub message: String,
    pub raw: Option<Value>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct TimedUpdate {
    pub at: f64,
    pub message: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    Prepared,
    Refused,
    Sent,
    Supplied,
    Failed,
    Unconfirmed,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct DeliveryEvidence {
    pub state: DeliveryState,
    pub reservation: Option<Value>,
    pub detail: Option<String>,
    /// The matching prompt emitted an update or returned its own result. A session opening is
    /// never acknowledgement of prompt bytes.
    pub acknowledged: bool,
    pub sent_at: Option<f64>,
    pub acknowledged_at: Option<f64>,
    /// What the acknowledgement was read from: the first update after the send
    /// (`session_update`), else the turn's own result (`prompt_result`).
    pub acknowledged_by: Option<&'static str>,
}

/// The instants of a native run's boundary with MARS, named as Python's `MarsExecution` and
/// `agents_perform` name theirs (`detail.timing`, `runtime_evidence.started_at/finished_at`):
/// when the execution was asked to perform, when this run's perform began, when the MARS link
/// was ready, when the session was open, and when the run had finished with MARS (its session
/// closed or its cleanup given up). Epoch seconds; absent where the run never got there.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct OutcomeClock {
    pub perform_called: Option<f64>,
    pub started: Option<f64>,
    pub connected: Option<f64>,
    pub session_opened: Option<f64>,
    pub finished: Option<f64>,
}

/// Evidence retained whether opening, delivery, execution, or cleanup succeeds or fails.
#[derive(Clone, Debug, serde::Serialize)]
pub struct NativeOutcome {
    pub instance: String,
    pub placement: Placement,
    pub session: Option<String>,
    pub opened: Option<Value>,
    /// A BOUNDED SAMPLE of the run's session updates ([`NATIVE_EVENT_RETAINED`]), kept as
    /// evidence. Never the source of what the agent said: that is [`NativeOutcome::folded`].
    pub updates: Vec<TimedUpdate>,
    /// EVERY session update, folded as it arrived (text, tool calls, first/last instant), so the
    /// answer a run is recorded as giving does not depend on the sample's bound.
    #[serde(skip)]
    pub folded: evidence::Folded,
    pub answer: Option<Value>,
    pub delivery: DeliveryEvidence,
    pub error: Option<NativeError>,
    pub cleanup_error: Option<NativeError>,
    pub acknowledged: bool,
    pub channel_truncated: u64,
    pub retention_truncated: u64,
    pub clock: OutcomeClock,
    /// What this run was told of its tooling (`tooling::effective`), once its session opened.
    pub tooling: Option<Value>,
    /// THE PROMPT AS HANDED TO MARS (delivery observability): its digest, bytes and characters,
    /// whether the transport took it, and whether its `prompt-sent` receipt was written. `None`
    /// where no prompt was handed over.
    pub sent: Option<Value>,
}

pub enum NativeOpen {
    Ready(NativeSession),
    Ended(NativeOutcome),
}

#[derive(Clone, Default)]
pub struct Cancellation {
    state: Arc<CancellationState>,
}

#[derive(Default)]
struct CancellationState {
    cancelled: std::sync::atomic::AtomicBool,
    notify: tokio::sync::Notify,
    gate: Mutex<()>,
}

impl Cancellation {
    pub fn cancel(&self) {
        let _gate = self
            .state
            .gate
            .lock()
            .expect("cancellation gate was poisoned");
        if !self.state.cancelled.swap(true, Ordering::SeqCst) {
            self.state.notify.notify_waiters();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::SeqCst)
    }

    async fn cancelled(&self) {
        loop {
            let notified = self.state.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

pub struct PermissionDecision {
    pub result: Value,
    pub reason: String,
}

pub struct PromptSpec {
    pub prompt: String,
    pub reservation: Option<Value>,
    pub turn_timeout: Option<std::time::Duration>,
    pub permission: Box<dyn FnMut(&Value) -> PermissionDecision + Send>,
    pub on_update: Box<dyn FnMut(&TimedUpdate) + Send>,
    /// Synchronous durable gate, executed while cancellation is serialized with the send.
    pub gate: Option<Box<dyn FnOnce() -> Result<(), String> + Send>>,
    /// Audit-only observer. Panics are contained and never change execution.
    pub on_delivery: Box<dyn FnMut(&DeliveryEvidence) + Send>,
}

/// Dropping native session ownership is cancellation: its client gives back every session it owns.
struct NativeClient {
    link: Arc<Link>,
    id: u64,
    dropped: Arc<AtomicU64>,
}

#[derive(Debug)]
struct NativeMessage {
    line: String,
    update: bool,
}

struct NativeReceiver {
    receiver: mpsc::UnboundedReceiver<NativeMessage>,
    queued_updates: Arc<AtomicUsize>,
}

impl NativeReceiver {
    async fn recv(&mut self) -> Option<String> {
        let message = self.receiver.recv().await?;
        if message.update {
            self.queued_updates.fetch_sub(1, Ordering::Relaxed);
        }
        Some(message.line)
    }
}

impl Drop for NativeClient {
    fn drop(&mut self) {
        self.link.client_gone(self.id);
    }
}

/// An opened session held at the durable gate. Dropping it cancels/closes through `NativeClient`.
pub struct NativeSession {
    link: Arc<Link>,
    client: NativeClient,
    receiver: NativeReceiver,
    outcome: NativeOutcome,
    cleanup_timeout: std::time::Duration,
    cancel: Cancellation,
    /// Called once the transport has written the prompt: appends the run's sent receipt.
    on_sent: Option<observe::SentHook>,
}

impl NativeSession {
    pub fn evidence(&self) -> &NativeOutcome {
        &self.outcome
    }

    /// Keep what this run is told of its tooling with its outcome.
    pub fn set_tooling(&mut self, tooling: Value) {
        self.outcome.tooling = Some(tooling);
    }

    /// What to call once the transport has written the prompt (`observe::receipt_hook`).
    pub fn set_on_sent(&mut self, hook: observe::SentHook) {
        self.on_sent = Some(hook);
    }

    /// Refuse delivery after the caller's durable gate. No prompt is sent.
    pub async fn refuse(
        mut self,
        reason: impl Into<String>,
        reservation: Option<Value>,
    ) -> NativeOutcome {
        self.outcome.delivery = DeliveryEvidence {
            state: DeliveryState::Refused,
            reservation,
            detail: Some(reason.into()),
            acknowledged: false,
            sent_at: None,
            acknowledged_at: None,
            acknowledged_by: None,
        };
        self.cleanup().await;
        self.outcome.channel_truncated = self.client.dropped.load(Ordering::Relaxed);
        self.outcome
    }

    /// Atomically records the supplied reservation and sends the prompt before returning. The
    /// caller can therefore await its durable gate, call this, and have no await between gate and
    /// `Link::take`.
    pub fn prompt(mut self, mut spec: PromptSpec) -> NativeTurn {
        self.outcome.delivery.reservation = spec.reservation.take();
        if let Some(timeout) = spec.turn_timeout
            && let Err(error) = checked_deadline(timeout, "prompt")
        {
            self.outcome.delivery.state = DeliveryState::Refused;
            self.outcome.error = Some(error);
            return NativeTurn {
                session: self,
                spec,
                sent: false,
                receipt: None,
            };
        }
        let cancellation = self.cancel.state.clone();
        let _gate_guard = cancellation
            .gate
            .lock()
            .expect("cancellation gate was poisoned");
        if self.cancel.is_cancelled() {
            self.outcome.error = Some(native_error(
                NativeErrorKind::Cancelled,
                "delivery",
                "delivery was cancelled before the prompt was sent",
                None,
            ));
            return NativeTurn {
                session: self,
                spec,
                sent: false,
                receipt: None,
            };
        }
        let gated = spec.gate.take().map_or(Ok(()), |gate| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(gate))
                .unwrap_or_else(|_| Err("the durable delivery gate panicked".into()))
        });
        if let Err(reason) = gated {
            self.outcome.delivery.state = DeliveryState::Refused;
            self.outcome.delivery.detail = Some(reason.clone());
            self.outcome.error = Some(native_error(
                NativeErrorKind::AdmissionRefused,
                "delivery",
                reason,
                None,
            ));
            return NativeTurn {
                session: self,
                spec,
                sent: false,
                receipt: None,
            };
        }
        let id = json!(2);
        let Value::Object(prompt) = json!({
            "jsonrpc": "2.0", "id": id, "method": "session/prompt",
            "params": {"sessionId": self.outcome.session, "prompt": [{"type": "text", "text": spec.prompt}]}
        }) else {
            unreachable!("built as an object")
        };
        self.outcome.delivery.state = DeliveryState::Sent;
        self.outcome.delivery.sent_at = Some(now());
        let (tell, written) = oneshot::channel();
        let taken = self.link.take_told(self.client.id, prompt, Some(tell));
        // THE SEND BOUNDARY (A-1): the receipt follows the transport's completed write of this
        // request (its line, newline and flush), which the link's writer tells. `finish` waits for
        // it; nothing here awaits, so nothing comes between the gate and `Link::take`. A request
        // the transport did not take is never written: the digest is kept, no receipt.
        let receipt = if taken {
            Some(SendBoundary {
                written,
                hook: self.on_sent.take(),
                prompt: spec.prompt.clone(),
            })
        } else {
            let mut sent = observe::sent_digest(&spec.prompt);
            sent["receipt"] = json!("not-written");
            sent["transport"] = json!("refused");
            self.outcome.sent = Some(sent);
            None
        };
        observe_delivery(&mut spec.on_delivery, &self.outcome.delivery);
        NativeTurn {
            session: self,
            spec,
            sent: true,
            receipt,
        }
    }

    /// Close the session, then stamp when this run had finished with MARS (Python's
    /// `RunResult.finished_at`, set in `perform`'s `finally` after its session is closed).
    async fn cleanup(&mut self) {
        self.close_session().await;
        self.outcome.clock.finished = Some(now());
    }

    async fn close_session(&mut self) {
        let Some(session) = self.outcome.session.clone() else {
            self.outcome.cleanup_error = Some(native_error(
                NativeErrorKind::Protocol,
                "cleanup",
                "cleanup was not attempted because no session was opened",
                None,
            ));
            return;
        };
        if self.link.is_dead() {
            self.outcome.cleanup_error = Some(native_error(
                NativeErrorKind::Transport,
                "cleanup",
                "cleanup was not attempted because the execution link is dead",
                None,
            ));
            return;
        }
        let id = json!(3);
        let Value::Object(close) = json!({
            "jsonrpc": "2.0", "id": id, "method": "session/close",
            "params": {"sessionId": session}
        }) else {
            unreachable!("built as an object")
        };
        let deadline = match checked_deadline(self.cleanup_timeout, "cleanup") {
            Ok(deadline) => deadline,
            Err(error) => {
                self.outcome.cleanup_error = Some(error);
                return;
            }
        };
        self.link.take(self.client.id, close);
        match native_wait(
            &self.link,
            &mut self.receiver,
            self.client.id,
            &id,
            &mut self.outcome.updates,
            &mut self.outcome.retention_truncated,
            &mut self.outcome.folded,
            &mut self.outcome.acknowledged,
            deadline,
            "cleanup",
            None,
            None,
        )
        .await
        {
            Ok(answer) if answer.get("error").is_some() => {
                self.outcome.cleanup_error = Some(error_from_answer("cleanup", answer));
            }
            Err(error) => self.outcome.cleanup_error = Some(error),
            _ => {}
        }
    }

    fn cancel_wire(&self) {
        let Some(session) = self.outcome.session.clone() else {
            return;
        };
        let Value::Object(cancel) = json!({
            "jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}
        }) else {
            unreachable!()
        };
        self.link.take(self.client.id, cancel);
    }
}

pub struct NativeTurn {
    session: NativeSession,
    spec: PromptSpec,
    sent: bool,
    /// The prompt the transport took, waiting for its writer to say it was written.
    receipt: Option<SendBoundary>,
}

/// How long a turn that has ended waits for its prompt's write to be told before its end says
/// the send is unconfirmed (a writer blocked on a full pipe, say). The receipt still follows a
/// later completed write.
const WRITTEN_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// A prompt handed to the transport: the writer's word on its write, then its receipt.
struct SendBoundary {
    written: oneshot::Receiver<Written>,
    hook: Option<observe::SentHook>,
    prompt: String,
}

impl SendBoundary {
    /// A-1: once the writer has written the request whole, the receipt is appended (by the hook,
    /// off the async threads, as the writer is synchronous); a write that failed, or a transport
    /// that ended before writing it, appends none and says so. The digest is of the exact text
    /// either way. What this returns is the end act's `sent_digest`.
    async fn settle(self) -> Value {
        let SendBoundary {
            written,
            hook,
            prompt,
        } = self;
        let failed = |prompt: &str, why: String| {
            let mut sent = observe::sent_digest(prompt);
            sent["receipt"] = json!("not-written");
            sent["transport"] = json!("write-failed");
            sent["transport_error"] = json!(why);
            sent
        };
        match written.await {
            Ok(Ok(())) => {}
            Ok(Err(why)) => return failed(&prompt, why),
            Err(_) => {
                return failed(
                    &prompt,
                    "the transport ended before the request was written".into(),
                );
            }
        }
        let mut sent = match hook {
            Some(hook) => {
                let digest = observe::sent_digest(&prompt);
                tokio::task::spawn_blocking(move || {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| hook(&prompt)))
                })
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_else(|| {
                    let mut sent = digest;
                    sent["receipt"] = json!("failed");
                    sent["receipt_error"] = json!("the receipt hook panicked");
                    sent
                })
            }
            None => {
                let mut sent = observe::sent_digest(&prompt);
                sent["receipt"] = json!("none");
                sent
            }
        };
        sent["transport"] = json!("written");
        sent
    }
}

/// The settled send boundary, or -- when the writer has not said within `WRITTEN_WAIT` after the
/// turn ended -- the digest with the send unconfirmed (read as `uncertain`).
async fn settled(receipt: tokio::task::JoinHandle<Value>, prompt: &str) -> Value {
    match tokio::time::timeout(WRITTEN_WAIT, receipt).await {
        Ok(Ok(sent)) => sent,
        Ok(Err(_)) => {
            let mut sent = observe::sent_digest(prompt);
            sent["receipt"] = json!("failed");
            sent["receipt_error"] = json!("the receipt task ended without an answer");
            sent["transport"] = json!("unconfirmed");
            sent
        }
        Err(_) => {
            let mut sent = observe::sent_digest(prompt);
            sent["receipt"] = json!("not-written");
            sent["transport"] = json!("unconfirmed");
            sent
        }
    }
}

impl NativeTurn {
    pub async fn finish(mut self) -> NativeOutcome {
        if !self.sent {
            self.session.outcome.delivery.state = DeliveryState::Refused;
            observe_delivery(&mut self.spec.on_delivery, &self.session.outcome.delivery);
            self.session.cleanup().await;
            self.session.outcome.channel_truncated =
                self.session.client.dropped.load(Ordering::Relaxed);
            return self.session.outcome;
        }
        // The receipt waits on the writer, beside the turn: a slow write never holds the answer,
        // and a write that never completes never holds the end beyond `WRITTEN_WAIT`.
        let receipt = self.receipt.take().map(|boundary| tokio::spawn(boundary.settle()));
        let deadline = match self
            .spec
            .turn_timeout
            .map(|timeout| checked_deadline(timeout, "prompt"))
            .transpose()
        {
            Ok(deadline) => deadline,
            Err(error) => {
                self.session.outcome.delivery.state = DeliveryState::Unconfirmed;
                self.session.outcome.error = Some(error);
                self.session.cancel_wire();
                observe_delivery(&mut self.spec.on_delivery, &self.session.outcome.delivery);
                self.session.cleanup().await;
                if let Some(receipt) = receipt {
                    self.session.outcome.sent = Some(settled(receipt, &self.spec.prompt).await);
                }
                self.session.outcome.channel_truncated =
                    self.session.client.dropped.load(Ordering::Relaxed);
                return self.session.outcome;
            }
        };
        let wait = native_wait_optional(
            &self.session.link,
            &mut self.session.receiver,
            self.session.client.id,
            &json!(2),
            &mut self.session.outcome.updates,
            &mut self.session.outcome.retention_truncated,
            &mut self.session.outcome.folded,
            &mut self.session.outcome.acknowledged,
            deadline,
            "prompt",
            Some(&self.session.cancel),
            Some((&mut self.spec.permission, &mut self.spec.on_update)),
        )
        .await;
        match wait {
            Ok(answer) if answer.get("error").is_none() => {
                self.session.outcome.delivery.state = DeliveryState::Supplied;
                self.session.outcome.answer = Some(answer);
            }
            Ok(answer) => {
                self.session.outcome.delivery.state = DeliveryState::Failed;
                let error = error_from_answer("prompt", answer.clone());
                // Said as Python's send says an answered refusal (`SendBoundary.after_failure`).
                self.session.outcome.delivery.detail =
                    Some(format!("RequestError: {}", error.message));
                self.session.outcome.error = Some(error);
                self.session.outcome.answer = Some(answer);
            }
            Err(error) => {
                self.session.outcome.delivery.state = if self.session.outcome.acknowledged {
                    DeliveryState::Supplied
                } else {
                    DeliveryState::Unconfirmed
                };
                if error.kind == NativeErrorKind::Cancelled
                    || error.kind == NativeErrorKind::Timeout
                {
                    self.session.cancel_wire();
                }
                self.session.outcome.error = Some(error);
            }
        }
        self.session.outcome.delivery.acknowledged = self.session.outcome.acknowledged;
        if self.session.outcome.delivery.acknowledged {
            // THE EARLIEST EVIDENCE THE BYTES ARRIVED: the first update after the send.
            let sent = self.session.outcome.delivery.sent_at;
            let first = self
                .session
                .outcome
                .updates
                .iter()
                .find(|update| sent.is_some_and(|sent| update.at >= sent))
                .map(|update| update.at);
            self.session.outcome.delivery.acknowledged_at = Some(first.unwrap_or_else(now));
            // An answered refusal is no acknowledgement of the bytes: only an update, or the
            // turn's own result.
            let answered = self.session.outcome.delivery.state == DeliveryState::Supplied;
            self.session.outcome.delivery.acknowledged_by = match (first, answered) {
                (Some(_), _) => Some("session_update"),
                (None, true) => Some("prompt_result"),
                (None, false) => None,
            };
        }
        observe_delivery(&mut self.spec.on_delivery, &self.session.outcome.delivery);
        self.session.cleanup().await;
        if let Some(receipt) = receipt {
            self.session.outcome.sent = Some(settled(receipt, &self.spec.prompt).await);
        }
        self.session.outcome.channel_truncated =
            self.session.client.dropped.load(Ordering::Relaxed);
        self.session.outcome
    }
}

fn native_error(
    kind: NativeErrorKind,
    phase: &'static str,
    message: impl Into<String>,
    raw: Option<Value>,
) -> NativeError {
    NativeError {
        kind,
        phase,
        message: message.into(),
        raw,
    }
}

fn checked_deadline(
    duration: std::time::Duration,
    phase: &'static str,
) -> Result<tokio::time::Instant, NativeError> {
    if duration.is_zero() {
        return Err(native_error(
            NativeErrorKind::Protocol,
            phase,
            format!("{phase} timeout must be greater than zero"),
            None,
        ));
    }
    tokio::time::Instant::now()
        .checked_add(duration)
        .ok_or_else(|| {
            native_error(
                NativeErrorKind::Protocol,
                phase,
                format!("{phase} timeout is too large"),
                None,
            )
        })
}

fn error_from_answer(phase: &'static str, answer: Value) -> NativeError {
    // ACP's own -32000 is auth, decided FIRST and by code, as Python's `_error_from_exception` does
    // (`auth_required` before MARS's `kind` is read), so it is found however the backend words it.
    let kind = if answer.pointer("/error/code").and_then(Value::as_i64) == Some(-32000) {
        NativeErrorKind::AuthRequired
    } else {
        match answer
            .pointer("/error/data/mars/kind")
            .and_then(Value::as_str)
        {
            Some("interrupted") => NativeErrorKind::Interrupted,
            Some("backend_unavailable") => NativeErrorKind::BackendUnavailable,
            Some("rate_limited") => NativeErrorKind::RateLimited,
            Some(kind) if kind.contains("admission") => NativeErrorKind::AdmissionRefused,
            _ => NativeErrorKind::Protocol,
        }
    };
    let message = answer
        .pointer("/error/message")
        .and_then(Value::as_str)
        .unwrap_or("MARS returned a JSON-RPC error")
        .to_owned();
    native_error(kind, phase, message, Some(answer))
}

/// Fold one event into what the run said, then keep it as evidence while the sample has room.
/// The fold comes FIRST and is never bounded: dropping an event from the sample must not drop a
/// word of the agent's answer ([`evidence::Folded`]).
fn retain_event(
    events: &mut Vec<TimedUpdate>,
    truncated: &mut u64,
    folded: &mut evidence::Folded,
    event: TimedUpdate,
) {
    folded.observe(&event);
    if events.len() < NATIVE_EVENT_RETAINED {
        events.push(event);
    } else {
        *truncated += 1;
    }
}

fn observe_delivery(
    observer: &mut Box<dyn FnMut(&DeliveryEvidence) + Send>,
    evidence: &DeliveryEvidence,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| observer(evidence)));
}

fn run_meta(
    mut meta: serde_json::Map<String, Value>,
    placement: &Placement,
    instance: String,
) -> serde_json::Map<String, Value> {
    meta.remove(NODE_META);
    meta.insert(
        "mars/backend".into(),
        Value::String(placement.runtime.clone()),
    );
    meta.insert(INSTANCE_META.into(), Value::String(instance));
    meta
}

/// The front's MARS: its command, the local process when running, and the nodes linked to it.
pub struct Mars {
    command: Vec<String>,
    runs: Arc<Runs>,
    link: tokio::sync::Mutex<Option<Arc<Link>>>,
    clients: AtomicU64,
    started: AtomicU64,
    /// Remote execution nodes, by id, while linked.
    nodes: Mutex<HashMap<String, Arc<Link>>>,
    /// What is known of every node that linked since this front started.
    known: Mutex<HashMap<String, Known>>,
    /// Every relay client, to be told of a node's coming and going.
    told: Mutex<HashMap<u64, mpsc::UnboundedSender<String>>>,
    /// The node link and pairing, when configured (off by default).
    links: Mutex<Option<Arc<links::Links>>>,
}

/// One node as the front has seen it.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Known {
    pub linked: bool,
    pub links: u64,
    pub linked_at: Option<f64>,
    pub gone_at: Option<f64>,
    /// Runs cut off when it last went, still owed recovery when it returns.
    pub owed: bool,
    pub facts: Option<Value>,
}

impl std::fmt::Debug for Mars {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mars")
            .field("command", &self.command)
            .field("started", &self.started.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

/// A command line as words: whitespace apart, double quotes grouping, backslashes as written (a
/// Windows path keeps its separators), as `core.service.mars_argv` reads one on Windows.
pub fn command_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    words.push(std::mem::take(&mut word));
                    any = false;
                }
            }
            c => {
                word.push(c);
                any = true;
            }
        }
    }
    if any {
        words.push(word);
    }
    words
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

/// The clock now, strictly after `than`. Two instants a dispatch takes one after the other (a
/// mark and the act it precedes) are recorded in that order even when the clock has not moved
/// between them; Python's, taken across real work, always differ.
pub(crate) fn later(than: f64) -> f64 {
    let at = now();
    if at > than || !than.is_finite() || than < 0.0 {
        at
    } else {
        f64::from_bits(than.to_bits() + 1)
    }
}

/// Where a relay client's message goes.
enum Target {
    Local,
    Remote(Arc<Link>),
    /// Answered here, in these words: the node it named is not linked.
    Refuse(String),
    /// An answer to a node that has gone: nobody asked any more.
    Drop,
}

impl Mars {
    pub fn new(command: Vec<String>, runs: Arc<Runs>) -> Self {
        Self {
            command,
            runs,
            link: tokio::sync::Mutex::new(None),
            clients: AtomicU64::new(0),
            started: AtomicU64::new(0),
            nodes: Mutex::new(HashMap::new()),
            known: Mutex::new(HashMap::new()),
            told: Mutex::new(HashMap::new()),
            links: Mutex::new(None),
        }
    }

    pub fn runs(&self) -> &Arc<Runs> {
        &self.runs
    }

    /// How many times MARS has been started by this front.
    pub fn starts(&self) -> u64 {
        self.started.load(Ordering::Relaxed)
    }

    /// The running MARS, started now if none is. Fails, in words, if it can't be started.
    pub async fn link(&self) -> Result<Arc<Link>, String> {
        let mut held = self.link.lock().await;
        if let Some(link) = held.as_ref()
            && !link.is_dead()
        {
            return Ok(link.clone());
        }
        let link = Link::start(&self.command, self.runs.clone())?;
        self.started.fetch_add(1, Ordering::Relaxed);
        *held = Some(link.clone());
        Ok(link)
    }

    /// Complete (or join) this link's one shared ACP initialization before native traffic uses it.
    /// Relay clients use the same coalescing state, so their later initialize is answered from the
    /// cached result. A remote link starts the request eagerly; this also waits for that request.
    async fn initialized(&self, link: &Arc<Link>) -> Result<(), String> {
        let client = self.clients.fetch_add(1, Ordering::Relaxed) + 1;
        let (sender, receiver) = mpsc::unbounded_channel();
        let queued_updates = Arc::new(AtomicUsize::new(0));
        let mut receiver = NativeReceiver {
            receiver,
            queued_updates: queued_updates.clone(),
        };
        let dropped = Arc::new(AtomicU64::new(0));
        if !link.add_native_client(client, sender, queued_updates, dropped.clone()) {
            return Err(format!("execution node {} is not linked", link.node()));
        }
        let client = NativeClient {
            link: link.clone(),
            id: client,
            dropped,
        };
        let id = json!("mentis-native-initialize");
        let Value::Object(initialize) = json!({
            "jsonrpc": "2.0", "id": id, "method": "initialize",
            "params": node_initialize()
        }) else {
            unreachable!("built as an object")
        };
        link.take(client.id, initialize);
        let mut updates = Vec::new();
        let mut truncated = 0;
        let mut folded = evidence::Folded::default();
        let mut acknowledged = false;
        let deadline = checked_deadline(std::time::Duration::from_secs(OWN_ASK_S), "initialize")
            .map_err(|error| error.message)?;
        let answer = native_wait(
            link,
            &mut receiver,
            client.id,
            &id,
            &mut updates,
            &mut truncated,
            &mut folded,
            &mut acknowledged,
            deadline,
            "initialize",
            None,
            None,
        )
        .await
        .map_err(|error| error.message)?;
        if answer.get("result").is_some() {
            return Ok(());
        }
        Err(answer
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("MARS did not initialize")
            .to_owned())
    }

    /// The node link and pairing, when configured.
    pub fn node_links(&self) -> Option<Arc<links::Links>> {
        self.links
            .lock()
            .expect("no panic is held across this")
            .clone()
    }

    /// Whether node links are on (`MENTIS_NODE_LINKS=1`).
    pub fn links_enabled(&self) -> bool {
        self.node_links().is_some()
    }

    /// Accept node links and pairing, checked against `links`.
    pub fn enable_links(&self, links: links::Links) {
        *self.links.lock().expect("no panic is held across this") = Some(Arc::new(links));
    }

    /// Revoke node `node`'s tokens and end its link at once. How many tokens were ended.
    pub fn revoke(&self, node: &str) -> Result<usize, String> {
        let links = self.node_links().ok_or("node links are not configured")?;
        let ended = links.revoke(node)?;
        self.cut_node(node);
        Ok(ended)
    }

    /// Remote node `node`'s link, while linked.
    pub fn remote(&self, node: &str) -> Option<Arc<Link>> {
        let nodes = self.nodes.lock().expect("no panic is held across this");
        nodes.get(node).filter(|link| !link.is_dead()).cloned()
    }

    /// Ids of the remote nodes linked now, sorted.
    pub fn linked(&self) -> Vec<String> {
        let nodes = self.nodes.lock().expect("no panic is held across this");
        let mut ids: Vec<String> = nodes
            .iter()
            .filter(|(_, link)| !link.is_dead())
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// What is known of every node, `local` first.
    pub fn known(&self) -> Vec<(String, Known)> {
        let known = self.known.lock().expect("no panic is held across this");
        let mut out: Vec<(String, Known)> = known
            .iter()
            .map(|(id, k)| (id.clone(), k.clone()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Take a remote node's stream as its link: MARS's ACP from here on, behind the node's own
    /// `mars stdio`. A node linking again replaces its old link, which is cut. `token` is the
    /// digest the link was opened with, so a revocation can end it.
    pub fn attach<R, W>(
        self: &Arc<Self>,
        node: &str,
        token: Option<String>,
        reader: R,
        writer: W,
    ) -> Arc<Link>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let me: Weak<Mars> = Arc::downgrade(self);
        let still: Option<Still> = match (self.node_links(), token.clone()) {
            (Some(links), Some(digest)) => {
                Some(Box::new(move || links.live_node(&digest).is_some()))
            }
            _ => None,
        };
        let link = Link::over(
            node,
            token,
            still,
            reader,
            writer,
            self.runs.clone(),
            Box::new(move |link: &Arc<Link>, cut: usize| {
                if let Some(mars) = me.upgrade() {
                    mars.link_ended(link, cut);
                }
            }),
        );
        let replaced = {
            let mut nodes = self.nodes.lock().expect("no panic is held across this");
            nodes.insert(node.to_owned(), link.clone())
        };
        if let Some(old) = replaced {
            say(&format!(
                "node {node}: linked again; its earlier link is cut"
            ));
            old.cut();
        }
        let owed = {
            let mut known = self.known.lock().expect("no panic is held across this");
            let entry = known.entry(node.to_owned()).or_default();
            entry.linked = true;
            entry.links += 1;
            entry.linked_at = Some(now());
            std::mem::take(&mut entry.owed)
        };
        say(&format!(
            "node {node}: linked{}",
            if owed {
                "; its cut-off runs are owed recovery"
            } else {
                ""
            }
        ));
        self.tell_clients(&json!({"jsonrpc": "2.0", "method": NODE_METHOD,
            "params": {"node": node, "state": "linked", "recover": owed}}));
        // The node-side MARS probes lazily on its first catalogue request. Warm that cache once on
        // every new link generation so the first real dispatch normally reads the held catalogue.
        // `ask_link` bounds initialization and this single request; there is no retry or polling.
        let warming = Arc::clone(self);
        let warm_link = link.clone();
        tokio::spawn(async move {
            let _ = warming
                .ask_link(&warm_link, "_mars/backends", json!({}))
                .await;
        });
        link
    }

    fn link_ended(&self, link: &Arc<Link>, cut: usize) {
        let node = link.node.clone();
        {
            let mut nodes = self.nodes.lock().expect("no panic is held across this");
            if nodes.get(&node).is_some_and(|held| Arc::ptr_eq(held, link)) {
                nodes.remove(&node);
            }
        }
        let still = self.remote(&node).is_some();
        let mut known = self.known.lock().expect("no panic is held across this");
        let entry = known.entry(node.clone()).or_default();
        if !still {
            entry.linked = false;
        }
        entry.gone_at = Some(now());
        if cut > 0 {
            entry.owed = true;
        }
        drop(known);
        say(&format!(
            "node {node}: link ended; {cut} run(s) on it interrupted"
        ));
    }

    /// End node `node`'s link now (its token was revoked). True if one was linked.
    pub fn cut_node(&self, node: &str) -> bool {
        match self.remote(node) {
            Some(link) => {
                link.cut();
                true
            }
            None => false,
        }
    }

    /// End every link opened with a token whose digest is not among `live`.
    pub fn cut_revoked(&self, live: &dyn Fn(&str) -> bool) {
        let links: Vec<Arc<Link>> = {
            let nodes = self.nodes.lock().expect("no panic is held across this");
            nodes.values().cloned().collect()
        };
        for link in links {
            if let Some(token) = &link.token
                && !live(token)
            {
                say(&format!(
                    "node {}: its token was revoked; the link is cut",
                    link.node
                ));
                link.cut();
            }
        }
    }

    fn tell_clients(&self, message: &Value) {
        let told = self.told.lock().expect("no panic is held across this");
        let line = message.to_string();
        for sender in told.values() {
            let _ = sender.send(line.clone());
        }
    }

    /// Ask node `node` (`local` too) a question of the front's own, such as `_mars/capacity`, and
    /// its answer's `result` or its error in words.
    pub async fn ask_node(&self, node: &str, method: &str, params: Value) -> Result<Value, String> {
        let link = if node == LOCAL {
            self.link().await?
        } else {
            self.remote(node)
                .ok_or_else(|| format!("execution node {node} is not linked"))?
        };
        self.ask_link(&link, method, params).await
    }

    /// Ask linked node `node` to run a bounded job (`_mars/job`, placed by the node itself:
    /// `node_jobs.rs`), waiting up to `limit` for it to end. `Ok(Ok(result))`: it ended;
    /// `Ok(Err(error))`: the node or its MARS refused or failed it, the JSON-RPC error whole;
    /// `Err(words)`: no answer (not linked, the link went, or the limit passed).
    pub async fn ask_job(
        &self,
        node: &str,
        params: Value,
        limit: std::time::Duration,
    ) -> Result<Result<Value, Value>, String> {
        let link = self
            .remote(node)
            .ok_or_else(|| format!("execution node {node} is not linked"))?;
        self.initialized(&link).await?;
        let (tell, told) = oneshot::channel();
        link.own_request(node_jobs::JOB_METHOD, params, Some(tell));
        match tokio::time::timeout(limit, told).await {
            Ok(Ok(answer)) => match (answer.get("result"), answer.get("error")) {
                (Some(result), _) => Ok(Ok(result.clone())),
                (None, Some(error)) => Ok(Err(error.clone())),
                (None, None) => Err(format!("execution node {node} answered the job with nothing")),
            },
            Ok(Err(_)) => Err(format!("execution node {node} went before the job ended")),
            Err(_) => Err(format!(
                "execution node {node} did not answer the job within {} s",
                limit.as_secs()
            )),
        }
    }

    /// Tell linked node `node` to stop job `job` (`_mars/job/cancel`); whether it was linked.
    pub fn cancel_job(&self, node: &str, job: &str) -> bool {
        match self.remote(node) {
            Some(link) => {
                let line = json!({"jsonrpc": "2.0", "method": "_mars/job/cancel",
                                  "params": {"jobId": job}});
                link.send_mars(line.to_string());
                true
            }
            None => false,
        }
    }

    async fn ask_link(
        &self,
        link: &Arc<Link>,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        self.initialized(link).await?;
        let (tell, told) = oneshot::channel();
        link.own_request(method, params, Some(tell));
        match tokio::time::timeout(std::time::Duration::from_secs(OWN_ASK_S), told).await {
            Ok(Ok(answer)) => match answer.get("result") {
                Some(result) => Ok(link.tagged(method, result.clone())),
                None => Err(answer
                    .get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("no answer")
                    .to_owned()),
            },
            Ok(Err(_)) => Err(format!(
                "execution node {} went before it answered",
                link.node()
            )),
            Err(_) => Err(format!(
                "execution node {} did not answer within {OWN_ASK_S} s",
                link.node()
            )),
        }
    }

    async fn offer(&self, node: &str) -> NodeOffer {
        // The local node's start error (such as NO_LOCAL_MARS) is itself the clear state; a
        // remote node simply not linked keeps its own words.
        let (link, link_error) = if node == LOCAL {
            match self.link().await {
                Ok(link) => (Some(link), None),
                Err(why) => (None, Some(why)),
            }
        } else {
            (self.remote(node), None)
        };
        let absent = |why: Option<&String>| {
            why.cloned()
                .unwrap_or_else(|| format!("execution node {node} is not linked"))
        };
        let facts = link.as_ref().and_then(|link| link.facts());
        // The server's own node says no hello: what it declares comes from its environment
        // (`MENTIS_NODE_CAPABILITIES`, comma-separated), as a linked node's `--capability` does.
        let facts = if node == LOCAL && facts.is_none() {
            local_facts()
        } else {
            facts
        };
        let generation = link.as_ref().map_or(0, |link| link.generation());
        let backends = match &link {
            Some(link) => self.ask_link(link, "_mars/backends", json!({})).await,
            None => Err(absent(link_error.as_ref())),
        };
        let capacity = match &link {
            Some(link) if !link.is_dead() => self.ask_link(link, "_mars/capacity", json!({})).await,
            _ => Err(absent(link_error.as_ref())),
        };
        let backends_error = backends.as_ref().err().cloned();
        let capacity_error = capacity.as_ref().err().cloned();
        let backends = backends
            .ok()
            .and_then(|answer| answer.get("backends").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        let capacity = capacity
            .ok()
            .and_then(|answer| answer.get("capacity").cloned())
            .unwrap_or_else(|| json!({}));
        NodeOffer {
            node: node.to_owned(),
            generation,
            facts,
            backends,
            capacity,
            backends_error,
            capacity_error,
        }
    }

    async fn bounded_offer(&self, node: &str) -> NodeOffer {
        let bound_s = if node == LOCAL { LOCAL_OFFER_S } else { REMOTE_OFFER_S };
        match tokio::time::timeout(std::time::Duration::from_secs(bound_s), self.offer(node)).await {
            Ok(offer) => offer,
            Err(_) => {
                let error = format!("execution node {node} offer did not answer within {bound_s} s");
                NodeOffer {
                    node: node.to_owned(),
                    generation: self.remote(node).map_or(0, |link| link.generation()),
                    facts: self.remote(node).and_then(|link| link.facts()),
                    backends: Vec::new(),
                    capacity: json!({}),
                    backends_error: Some(error.clone()),
                    capacity_error: Some(error),
                }
            }
        }
    }

    /// What the server's own MARS offers: the local node alone.
    pub async fn local_offer(&self) -> NodeOffer {
        self.offer(LOCAL).await
    }

    /// The local node's catalogue alone (`_mars/backends`, as Python's `execution.backends()` asks
    /// it: no capacity read), with the generation of the link that answered. A MARS that cannot
    /// be started or asked answers nothing, as Python's client gives `[]`.
    pub async fn local_backends(&self) -> (u64, Vec<Value>) {
        let Ok(link) = self.link().await else {
            return (0, Vec::new());
        };
        let backends = self
            .ask_link(&link, "_mars/backends", json!({}))
            .await
            .ok()
            .and_then(|answer| answer.get("backends").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        (link.generation(), backends)
    }

    /// The generation of the local link held now, without starting one; None while the link is
    /// being replaced, or when none was ever started.
    pub fn local_generation(&self) -> Option<u64> {
        self.link
            .try_lock()
            .ok()
            .and_then(|held| held.as_ref().map(|link| link.generation()))
    }

    /// Whether this front holds a MARS to ask.
    pub fn configured(&self) -> bool {
        !self.command.is_empty()
    }

    /// Ask the local node and every linked remote node what they offer. Answers remain separate by
    /// node: two nodes may offer a backend with the same id and have different capacity.
    pub async fn offers(&self) -> Vec<NodeOffer> {
        let mut nodes = vec![LOCAL.to_owned()];
        nodes.extend(self.linked());
        // Poll every node together. A silent linked node becomes an unavailable offer at its own
        // bound; it cannot spend that bound once per node before an answering node is considered.
        let mut pending: Vec<_> = nodes.iter()
            .map(|node| Some(Box::pin(self.bounded_offer(node))))
            .collect();
        let mut answered: Vec<Option<NodeOffer>> = vec![None; pending.len()];
        std::future::poll_fn(|cx| {
            let mut waiting = false;
            for (index, slot) in pending.iter_mut().enumerate() {
                let Some(future) = slot.as_mut() else { continue };
                match std::future::Future::poll(future.as_mut(), cx) {
                    std::task::Poll::Ready(offer) => {
                        answered[index] = Some(offer);
                        *slot = None;
                    }
                    std::task::Poll::Pending => waiting = true,
                }
            }
            if waiting { std::task::Poll::Pending } else { std::task::Poll::Ready(()) }
        }).await;
        answered.into_iter().flatten().collect()
    }

    /// Validate a runtime after its node has been chosen.
    pub async fn place(&self, node: &str, runtime: &str) -> Result<Placement, String> {
        self.offer(node).await.place(runtime)
    }

    /// Open on exactly the selected link generation. Success stops at the durable delivery gate.
    pub async fn open(&self, spec: RunSpec, cancel: Cancellation) -> NativeOpen {
        let perform_called = now();
        let started = later(perform_called);
        let mut outcome = NativeOutcome {
            instance: spec.instance.clone(),
            placement: spec.placement.clone(),
            session: None,
            opened: None,
            updates: Vec::new(),
            folded: Default::default(),
            answer: None,
            delivery: DeliveryEvidence {
                state: DeliveryState::Failed,
                reservation: None,
                detail: None,
                acknowledged: false,
                sent_at: None,
                acknowledged_at: None,
                acknowledged_by: None,
            },
            error: None,
            cleanup_error: None,
            acknowledged: false,
            channel_truncated: 0,
            retention_truncated: 0,
            tooling: None,
            sent: None,
            clock: OutcomeClock {
                perform_called: Some(perform_called),
                started: Some(started),
                ..OutcomeClock::default()
            },
        };
        if cancel.is_cancelled() {
            outcome.error = Some(native_error(
                NativeErrorKind::Cancelled,
                "open",
                "open was cancelled before it started",
                None,
            ));
            return NativeOpen::Ended(outcome);
        }
        let link = if spec.placement.node == LOCAL {
            match self.link().await {
                Ok(link) => link,
                Err(message) => {
                    outcome.error = Some(native_error(
                        NativeErrorKind::Transport,
                        "open",
                        message,
                        None,
                    ));
                    return NativeOpen::Ended(outcome);
                }
            }
        } else {
            match self.remote(&spec.placement.node) {
                Some(link) => link,
                None => {
                    outcome.error = Some(native_error(
                        NativeErrorKind::StalePlacement,
                        "open",
                        format!("execution node {} is not linked", spec.placement.node),
                        None,
                    ));
                    return NativeOpen::Ended(outcome);
                }
            }
        };
        if link.generation() != spec.placement.generation {
            outcome.error = Some(native_error(
                NativeErrorKind::StalePlacement,
                "open",
                format!(
                    "execution node {} link generation changed from {} to {}",
                    spec.placement.node,
                    spec.placement.generation,
                    link.generation()
                ),
                None,
            ));
            return NativeOpen::Ended(outcome);
        }
        let deadline = match checked_deadline(spec.open_timeout, "open") {
            Ok(deadline) => deadline,
            Err(error) => {
                outcome.error = Some(error);
                return NativeOpen::Ended(outcome);
            }
        };
        let initialized = tokio::select! {
            _ = cancel.cancelled() => Err(native_error(NativeErrorKind::Cancelled, "initialize", "open was cancelled during initialization", None)),
            result = tokio::time::timeout_at(deadline, self.initialized(&link)) => match result {
                Ok(Ok(())) => Ok(()),
                Ok(Err(message)) => Err(native_error(NativeErrorKind::Transport, "initialize", message, None)),
                Err(_) => Err(native_error(NativeErrorKind::Timeout, "initialize", "MARS did not initialize before the open deadline", None)),
            }
        };
        if let Err(error) = initialized {
            outcome.error = Some(error);
            outcome.clock.finished = Some(now());
            return NativeOpen::Ended(outcome);
        }
        outcome.clock.connected = Some(now());
        let client = self.clients.fetch_add(1, Ordering::Relaxed) + 1;
        let (sender, receiver) = mpsc::unbounded_channel();
        let queued_updates = Arc::new(AtomicUsize::new(0));
        let mut receiver = NativeReceiver {
            receiver,
            queued_updates: queued_updates.clone(),
        };
        let dropped = Arc::new(AtomicU64::new(0));
        if !link.add_native_client(client, sender, queued_updates, dropped.clone()) {
            outcome.error = Some(native_error(
                NativeErrorKind::Transport,
                "open",
                format!("execution node {} is not linked", spec.placement.node),
                None,
            ));
            return NativeOpen::Ended(outcome);
        }
        let client = NativeClient {
            link: link.clone(),
            id: client,
            dropped,
        };

        let meta = run_meta(spec.meta, &spec.placement, spec.instance.clone());
        // `target` normally strips the node for relay clients; a native run has already selected
        // its Link, so only the instance enters `Link::take` and is stripped there.
        let opened_id = json!(1);
        let Value::Object(opened) = json!({
            "jsonrpc": "2.0", "id": opened_id, "method": "session/new",
            "params": {"cwd": spec.cwd, "mcpServers": spec.mcp_servers, "_meta": meta}
        }) else {
            unreachable!("built as an object")
        };
        link.take(client.id, opened);
        let opened = native_wait(
            &link,
            &mut receiver,
            client.id,
            &opened_id,
            &mut outcome.updates,
            &mut outcome.retention_truncated,
            &mut outcome.folded,
            &mut outcome.acknowledged,
            deadline,
            "open",
            Some(&cancel),
            None,
        )
        .await;
        let opened = match opened {
            Ok(opened) => opened,
            Err(error) => {
                outcome.error = Some(error);
                return NativeOpen::Ended(outcome);
            }
        };
        outcome.clock.session_opened = Some(now());
        outcome.opened = Some(opened.clone());
        let session = opened
            .get("result")
            .and_then(|result| result.get("sessionId"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        outcome.session = session;
        if outcome.session.is_none() {
            outcome.error = Some(if opened.get("error").is_some() {
                error_from_answer("open", opened)
            } else {
                native_error(
                    NativeErrorKind::Protocol,
                    "open",
                    "MARS did not open a session",
                    Some(opened),
                )
            });
            return NativeOpen::Ended(outcome);
        };
        outcome.delivery.state = DeliveryState::Prepared;
        NativeOpen::Ready(NativeSession {
            on_sent: None,
            link,
            client,
            receiver,
            outcome,
            cleanup_timeout: spec.cleanup_timeout,
            cancel,
        })
    }

    /// Relay one client until it or MARS ends. `already` is what the client sent after its head.
    pub async fn relay<R, W>(&self, link: Arc<Link>, reader: R, mut writer: W, already: Vec<u8>)
    where
        R: AsyncRead + Unpin + Send,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let client = self.clients.fetch_add(1, Ordering::Relaxed) + 1;
        let (to_client, mut outbound) = mpsc::unbounded_channel::<String>();
        if !link.add_client(client, to_client.clone()) {
            return;
        }
        self.told
            .lock()
            .expect("no panic is held across this")
            .insert(client, to_client.clone());
        let writing = tokio::spawn(async move {
            while let Some(line) = outbound.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err()
                    || writer.write_all(b"\n").await.is_err()
                {
                    break;
                }
                let _ = writer.flush().await;
            }
            let _ = writer.shutdown().await;
        });
        let mut dead = link.dead.subscribe();
        let mut lines = BufReader::new(std::io::Cursor::new(already).chain(reader));
        let mut line = Vec::new();
        let mut touched: Vec<Arc<Link>> = Vec::new();
        loop {
            line.clear();
            let read = tokio::select! {
                read = read_line(&mut lines, &mut line) => read,
                _ = dead.wait_for(|dead| *dead) => break,
            };
            match read {
                Ok(true) => self.from_client(client, &to_client, &link, &mut touched, &line),
                Ok(false) | Err(_) => break,
            }
        }
        self.told
            .lock()
            .expect("no panic is held across this")
            .remove(&client);
        drop(to_client);
        link.client_gone(client);
        for remote in touched {
            remote.client_gone(client);
        }
        let _ = writing.await;
    }

    /// One message from relay client `client`, to the node it goes to.
    #[allow(clippy::wrong_self_convention)]
    fn from_client(
        &self,
        client: u64,
        sender: &mpsc::UnboundedSender<String>,
        local: &Arc<Link>,
        touched: &mut Vec<Arc<Link>>,
        line: &[u8],
    ) {
        let Ok(Value::Object(mut message)) = serde_json::from_slice::<Value>(line) else {
            say("relay: a client line that is not a JSON-RPC message was dropped");
            return;
        };
        match self.target(client, &mut message) {
            Target::Local => {
                local.take(client, message);
            }
            Target::Remote(link) => {
                if !touched.iter().any(|held| Arc::ptr_eq(held, &link)) {
                    if !link.add_client(client, sender.clone()) {
                        let why = format!("execution node {} is not linked", link.node);
                        refuse(sender, &message, &why);
                        return;
                    }
                    touched.push(link.clone());
                }
                link.take(client, message);
            }
            Target::Refuse(why) => refuse(sender, &message, &why),
            Target::Drop => {}
        }
    }

    fn target(&self, client: u64, message: &mut serde_json::Map<String, Value>) -> Target {
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let named = match method.as_deref() {
            Some("session/new") => message
                .get_mut("params")
                .and_then(|params| params.get_mut("_meta"))
                .and_then(Value::as_object_mut)
                .and_then(|meta| meta.remove(NODE_META)),
            Some(asked) if asked.starts_with("_mars/") && message.contains_key("id") => message
                .get_mut("params")
                .and_then(Value::as_object_mut)
                .and_then(|params| params.remove(NODE_META)),
            _ => None,
        };
        if let Some(named) = named {
            let Some(node) = named.as_str() else {
                return Target::Refuse(format!("{NODE_META} names no node"));
            };
            if node == LOCAL {
                return Target::Local;
            }
            return match self.remote(node) {
                Some(link) => Target::Remote(link),
                None => Target::Refuse(format!("execution node {node} is not linked")),
            };
        }
        if self
            .known
            .lock()
            .expect("no panic is held across this")
            .is_empty()
        {
            // No node has ever linked: every byte goes where it went before nodes.
            return Target::Local;
        }
        let nodes = self.nodes.lock().expect("no panic is held across this");
        if let Some(session) = session_of_map(message) {
            if let Some(link) = nodes.values().find(|link| link.holds(client, &session)) {
                return Target::Remote(link.clone());
            }
            if let Some(node) = self.runs.cut_off(&session) {
                return Target::Refuse(format!(
                    "the execution node {node} went away with this session in it"
                ));
            }
            return Target::Local;
        }
        if method.is_none()
            && let Some(id) = message.get("id")
            && id
                .as_str()
                .is_some_and(|id| id.starts_with(NODE_ASK_PREFIX))
        {
            let key = id.to_string();
            return nodes
                .values()
                .find(|link| link.has_ask(&key))
                .map_or(Target::Drop, |link| Target::Remote(link.clone()));
        }
        Target::Local
    }
}

/// A request the relay answers itself: refused in `why`, as MARS refuses one it can't run.
#[allow(clippy::too_many_arguments)]
fn refuse(
    sender: &mpsc::UnboundedSender<String>,
    message: &serde_json::Map<String, Value>,
    why: &str,
) {
    match message.get("id") {
        Some(id) if message.contains_key("method") => {
            let _ = sender.send(error_with(
                id,
                -32603,
                why,
                json!({"mars": {"kind": "backend_unavailable"}}),
            ));
        }
        _ => say(&format!("relay: {why}; a message was dropped")),
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::type_complexity)]
async fn native_wait(
    link: &Arc<Link>,
    receiver: &mut NativeReceiver,
    client: u64,
    wanted: &Value,
    updates: &mut Vec<TimedUpdate>,
    retention_truncated: &mut u64,
    folded: &mut evidence::Folded,
    acknowledged: &mut bool,
    deadline: tokio::time::Instant,
    phase: &'static str,
    cancel: Option<&Cancellation>,
    callbacks: Option<(
        &mut Box<dyn FnMut(&Value) -> PermissionDecision + Send>,
        &mut Box<dyn FnMut(&TimedUpdate) + Send>,
    )>,
) -> Result<Value, NativeError> {
    native_wait_optional(
        link,
        receiver,
        client,
        wanted,
        updates,
        retention_truncated,
        folded,
        acknowledged,
        Some(deadline),
        phase,
        cancel,
        callbacks,
    )
    .await
}

/// Runs `wait`, which may block for as long as the owner takes to answer (the permission
/// callback waits on the record), without stranding the runtime worker's other work: on a
/// multi-thread runtime the worker's queued tasks, its LIFO slot included, are handed to another
/// thread for the wait (`block_in_place`). Otherwise (a current-thread runtime, no runtime) it is
/// called as it stands. A blocking wait called in place left the task its worker had just woken
/// unrun: on Linux the owner's own answer to the question never returned (mcpfix, 2026-12-04).
fn waiting_off_the_runtime<T>(wait: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(wait)
        }
        _ => wait(),
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::type_complexity)]
async fn native_wait_optional(
    link: &Arc<Link>,
    receiver: &mut NativeReceiver,
    client: u64,
    wanted: &Value,
    updates: &mut Vec<TimedUpdate>,
    retention_truncated: &mut u64,
    folded: &mut evidence::Folded,
    acknowledged: &mut bool,
    deadline: Option<tokio::time::Instant>,
    phase: &'static str,
    cancel: Option<&Cancellation>,
    mut callbacks: Option<(
        &mut Box<dyn FnMut(&Value) -> PermissionDecision + Send>,
        &mut Box<dyn FnMut(&TimedUpdate) + Send>,
    )>,
) -> Result<Value, NativeError> {
    loop {
        if cancel.is_some_and(Cancellation::is_cancelled) {
            return Err(native_error(
                NativeErrorKind::Cancelled,
                phase,
                format!("{phase} was cancelled"),
                None,
            ));
        }
        let received = async {
            match deadline {
                Some(deadline) => tokio::time::timeout_at(deadline, receiver.recv())
                    .await
                    .map_err(|_| ()),
                None => Ok(receiver.recv().await),
            }
        };
        let line = if let Some(cancel) = cancel {
            tokio::select! {
                _ = cancel.cancelled() => return Err(native_error(NativeErrorKind::Cancelled, phase, format!("{phase} was cancelled"), None)),
                line = received => line,
            }
        } else {
            received.await
        };
        let line = match line {
            Ok(Some(line)) => line,
            Ok(None) => {
                return Err(native_error(
                    NativeErrorKind::Transport,
                    phase,
                    format!("execution node {} went before it answered", link.node()),
                    None,
                ));
            }
            Err(()) => {
                return Err(native_error(
                    NativeErrorKind::Timeout,
                    phase,
                    format!(
                        "execution node {} did not answer before the deadline",
                        link.node()
                    ),
                    None,
                ));
            }
        };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("method") == Some(&json!("session/update")) {
            let update = TimedUpdate { at: now(), message };
            if phase == "prompt" {
                *acknowledged = true;
            }
            if let Some((_, on_update)) = callbacks.as_mut() {
                on_update(&update);
            }
            retain_event(updates, retention_truncated, folded, update);
            continue;
        }
        if message.get("method") == Some(&json!("session/request_permission"))
            && let Some(id) = message.get("id").cloned()
        {
            let Some((permission, _)) = callbacks.as_mut() else {
                let Value::Object(answer) = json!({"jsonrpc": "2.0", "id": id,
                    "result": {"outcome": {"outcome": "cancelled"}}})
                else {
                    unreachable!()
                };
                link.take(client, answer);
                return Err(native_error(
                    NativeErrorKind::Permission,
                    phase,
                    "permission request had no explicit handler and was refused",
                    Some(message),
                ));
            };
            let decision = waiting_off_the_runtime(|| permission(&message));
            let Value::Object(answer) = json!({
                "jsonrpc": "2.0", "id": id,
                "result": decision.result
            }) else {
                unreachable!("built as an object")
            };
            link.take(client, answer);
            let evidence = TimedUpdate {
                at: now(),
                message: json!({
                "method": "_mentis/native_permission", "params": {
                    "reason": decision.reason, "request": message
                }}),
            };
            if let Some((_, on_update)) = callbacks.as_mut() {
                on_update(&evidence);
            }
            retain_event(updates, retention_truncated, folded, evidence);
            continue;
        }
        if message.get("id") == Some(wanted) && message.get("method").is_none() {
            if phase == "prompt" {
                *acknowledged = true;
            }
            return Ok(message);
        }
    }
}

/// Returns once the flag is set (or its sender is gone), holding nothing across an await.
async fn until_cut(cut: &mut watch::Receiver<bool>) {
    let _ = cut.wait_for(|cut| *cut).await;
}

/// One line, without its end. `false` at the end of the stream.
async fn read_line<R: AsyncBufReadExt + Unpin>(
    from: &mut R,
    line: &mut Vec<u8>,
) -> std::io::Result<bool> {
    let got = from.read_until(b'\n', line).await?;
    if got == 0 {
        return Ok(false);
    }
    if line.len() > MOST_LINE {
        return Err(std::io::Error::other("a message past the relay's limit"));
    }
    while matches!(line.last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    Ok(true)
}

/// A relayed request awaiting MARS's answer.
#[derive(Debug)]
struct Pending {
    /// The relay client that asked, or `None` for the front's own.
    client: Option<u64>,
    /// The id it asked with, restored on the answer.
    id: Value,
    method: String,
    instance: Option<String>,
    session: Option<String>,
    /// The front's own question, waiting for its whole answer.
    reply: Option<oneshot::Sender<Value>>,
}

#[derive(Debug, Default)]
enum Init {
    #[default]
    None,
    /// The first client's `initialize` is with MARS; these wait for its answer.
    Asking(Vec<(u64, Value)>),
    Done(Value),
}

/// MARS's request to a client: who holds it, and the id MARS gave it.
#[derive(Debug)]
struct Ask {
    client: u64,
    session: Option<String>,
    method: String,
    /// MARS's own id, where the relay gave the client another (a remote node's request).
    original: Option<Value>,
    /// For `session/request_permission`: the tool call's title and native worker parent, for
    /// `RunFeed`'s permission entry when answered.
    title: Option<String>,
    parent: Option<String>,
}

#[derive(Debug, Default)]
struct State {
    next_id: u64,
    pending: HashMap<u64, Pending>,
    clients: HashMap<u64, ClientSender>,
    /// Session -> the client that opened it.
    sessions: HashMap<String, u64>,
    /// MARS's requests to a client, by the id's JSON the client was given.
    asks: HashMap<String, Ask>,
    init: Init,
    dead: bool,
    /// A remote node's hello.
    facts: Option<Value>,
    /// When the server last received it (this server's clock).
    facts_at: Option<f64>,
}

#[derive(Debug)]
enum ClientSender {
    Relay(mpsc::UnboundedSender<String>),
    Native {
        sender: mpsc::UnboundedSender<NativeMessage>,
        queued_updates: Arc<AtomicUsize>,
        dropped: Arc<AtomicU64>,
    },
}

/// What a remote link does when it ends: told the link and how many runs it cut off.
type OnEnd = Box<dyn FnOnce(&Arc<Link>, usize) + Send>;
/// Whether a remote link's token is still live (cheap: the credential is read only when it changed).
type Still = Box<dyn Fn() -> bool + Send + Sync>;

/// What a link's writer is told of one line's write: written whole (the line, its newline and
/// a flush), or why not.
type Written = Result<(), String>;

/// One line for a link's transport. A line whose completed write is evidence -- a run's
/// `session/prompt` (A-1) -- carries who is told when the writer has written it, or why it could
/// not; a line its writer never reaches (the transport ended first) tells by being dropped.
struct Outgoing {
    line: String,
    written: Option<oneshot::Sender<Written>>,
}

impl Outgoing {
    /// Tell whoever waits on this line's write how it went.
    fn tell(self, written: Written) {
        if let Some(tell) = self.written {
            let _ = tell.send(written);
        }
    }
}

impl std::ops::Deref for Outgoing {
    type Target = str;

    fn deref(&self) -> &str {
        &self.line
    }
}

/// Write one line whole: its bytes, a newline, then a flush. `Err` names the step that failed.
/// The writer stops at a failed write (as it always did); a failed flush is only told.
async fn write_line<W: AsyncWrite + Unpin>(writer: &mut W, out: Outgoing) -> bool {
    let wrote = match writer.write_all(out.line.as_bytes()).await {
        Ok(()) => writer.write_all(b"\n").await,
        Err(error) => Err(error),
    };
    if let Err(error) = wrote {
        out.tell(Err(format!("writing the request to the transport failed: {error}")));
        return false;
    }
    let flushed = writer.flush().await;
    out.tell(flushed.map_err(|error| format!("flushing the transport failed: {error}")));
    true
}

/// One execution node's MARS: the front's child `mars stdio` ([`LOCAL`]), or a node's stream.
pub struct Link {
    node: String,
    generation: u64,
    to_mars: mpsc::UnboundedSender<Outgoing>,
    state: Mutex<State>,
    dead: watch::Sender<bool>,
    runs: Arc<Runs>,
    /// A remote link's requests to clients, numbered.
    asked: AtomicU64,
    /// Set to end a remote link's stream.
    cut: watch::Sender<bool>,
    /// The digest of the node token a remote link was opened with.
    token: Option<String>,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link")
            .field("node", &self.node)
            .field("dead", &self.is_dead())
            .finish_non_exhaustive()
    }
}

fn session_of(message: &Value) -> Option<String> {
    message
        .get("params")
        .and_then(|params| params.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn session_of_map(message: &serde_json::Map<String, Value>) -> Option<String> {
    message
        .get("params")
        .and_then(|params| params.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn answer(id: &Value, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

fn error(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

fn error_with(id: &Value, code: i64, message: &str, data: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id,
           "error": {"code": code, "message": message, "data": data}})
    .to_string()
}

/// The `initialize` the front sends a node's MARS itself. Relay clients are answered from its
/// cached result, and none of their initialize requests reaches a node.
fn node_initialize() -> Value {
    json!({"protocolVersion": 1,
           "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false},
                                  "terminal": false},
           "clientInfo": {"name": "mentis", "title": "Mentis", "version": "0.1.0"}})
}

/// The clear words for what an installation without a MARS carries in place of a command.
/// mentis-install (`runtime::unavailable`) gives such an installation a stand-in that fails at
/// once so agent work answers unavailable; spawning it only logs a misleading
/// "MARS exited, code 127", so the front recognizes it and answers with these words instead.
const NO_LOCAL_MARS: &str =
    "this installation has no local MARS (its runtime has no bin/mars): agent work answers unavailable";

/// Whether `command` is mentis-install's unavailable stand-in rather than a real MARS. The forms
/// are the ones `runtime::unavailable` emits; keep them in step.
fn unavailable_stand_in(command: &[String]) -> bool {
    const WINDOWS: [&str; 5] = ["cmd.exe", "/d", "/c", "exit", "127"];
    const POSIX: [&str; 1] = ["/bin/false"];
    let words = command.iter().map(String::as_str);
    words.clone().eq(WINDOWS) || words.eq(POSIX)
}

impl Link {
    fn wire(
        node: &str,
        token: Option<String>,
        runs: Arc<Runs>,
    ) -> (Arc<Link>, mpsc::UnboundedReceiver<Outgoing>) {
        let (to_mars, lines) = mpsc::unbounded_channel::<Outgoing>();
        let (dead, _) = watch::channel(false);
        let (cut, _) = watch::channel(false);
        let link = Arc::new(Link {
            node: node.to_owned(),
            generation: NEXT_LINK_GENERATION.fetch_add(1, Ordering::Relaxed) + 1,
            to_mars,
            state: Mutex::new(State::default()),
            dead,
            runs,
            asked: AtomicU64::new(0),
            cut,
            token,
        });
        (link, lines)
    }

    fn start(command: &[String], runs: Arc<Runs>) -> Result<Arc<Link>, String> {
        let Some((program, args)) = command.split_first() else {
            return Err("no MARS command".into());
        };
        if unavailable_stand_in(command) {
            return Err(NO_LOCAL_MARS.into());
        }
        let mut start = tokio::process::Command::new(program);
        start
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            // No console of its own: a front started detached has none to lend it.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            start.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = start
            .spawn()
            .map_err(|error| format!("could not start MARS ({program}): {error}"))?;
        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err("MARS started without its pipes".into());
        };
        let pid = child.id();
        say(&format!("MARS started: {program}, pid {pid:?}"));
        let (link, mut lines) = Link::wire(LOCAL, None, runs);
        tokio::spawn(async move {
            while let Some(out) = lines.recv().await {
                if !write_line(&mut stdin, out).await {
                    break;
                }
            }
        });
        let tail = Arc::new(Mutex::new(VecDeque::<String>::new()));
        let kept = tail.clone();
        let draining = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut tail = kept.lock().expect("no panic is held across this");
                if tail.len() == STDERR_KEPT {
                    tail.pop_front();
                }
                tail.push_back(line);
            }
        });
        let reading = link.clone();
        tokio::spawn(async move {
            let mut from = BufReader::new(stdout);
            let mut line = Vec::new();
            loop {
                line.clear();
                match read_line(&mut from, &mut line).await {
                    Ok(true) => reading.from_mars(&line),
                    Ok(false) | Err(_) => break,
                }
            }
            let status = child.wait().await;
            let _ = draining.await;
            let tail = tail.lock().expect("no panic is held across this");
            let tail: Vec<&str> = tail.iter().map(String::as_str).collect();
            say(&format!(
                "MARS exited ({status:?}); stderr: {}",
                tail.join(" | ")
            ));
            reading.gone();
        });
        Ok(link)
    }

    /// A remote node's stream as a link. The front initializes the node's MARS itself; the link
    /// ends at the stream's end, or when [`Link::cut`].
    #[allow(clippy::too_many_arguments)]
    fn over<R, W>(
        node: &str,
        token: Option<String>,
        still: Option<Still>,
        reader: R,
        mut writer: W,
        runs: Arc<Runs>,
        on_end: OnEnd,
    ) -> Arc<Link>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (link, mut lines) = Link::wire(node, token, runs);
        let still = still.map(Arc::new);
        let still_out = still.clone();
        let revoked = link.clone();
        let mut cut = link.cut.subscribe();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    line = lines.recv() => match line {
                        Some(out) => {
                            if still_out.as_ref().is_some_and(|still| !still()) {
                                say(&format!("node {}: its token was revoked; the link is cut", revoked.node));
                                out.tell(Err("the node's token was revoked; nothing was written".into()));
                                revoked.cut();
                                break;
                            }
                            if !write_line(&mut writer, out).await {
                                break;
                            }
                        }
                        None => break,
                    },
                    () = until_cut(&mut cut) => break,
                }
            }
            let _ = writer.shutdown().await;
        });
        {
            let mut state = link.lock();
            state.init = Init::Asking(Vec::new());
        }
        link.own_request("initialize", node_initialize(), None);
        let reading = link.clone();
        let mut cut = link.cut.subscribe();
        tokio::spawn(async move {
            let mut from = BufReader::new(reader);
            let mut line = Vec::new();
            loop {
                line.clear();
                let read = tokio::select! {
                    read = read_line(&mut from, &mut line) => read,
                    () = until_cut(&mut cut) => break,
                };
                match read {
                    Ok(true) if still.as_ref().is_some_and(|still| !still()) => {
                        say(&format!(
                            "node {}: its token was revoked; the link is cut",
                            reading.node
                        ));
                        break;
                    }
                    Ok(true) => reading.from_mars(&line),
                    Ok(false) | Err(_) => break,
                }
            }
            let cut = reading.gone();
            on_end(&reading, cut);
        });
        link
    }

    /// The execution node this is.
    pub fn node(&self) -> &str {
        &self.node
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_dead(&self) -> bool {
        self.lock().dead
    }

    /// End a remote link's stream: the node's MARS sees its end and cleans up after itself.
    pub fn cut(&self) {
        self.cut.send_replace(true);
    }

    /// What a remote node said of itself, as last received (it says hello on linking and again
    /// every `machine::REFRESH`), its `machine` measurement marked `measured`, `stale` or
    /// `unknown` with its age (`machine::standing`).
    pub fn facts(&self) -> Option<Value> {
        let state = self.lock();
        let mut facts = state.facts.clone()?;
        if facts.is_object() {
            let standing = machine::standing(facts.get("machine"), state.facts_at, now());
            facts["machine"] = standing;
            if let Some(at) = state.facts_at {
                facts["received_at"] = json!(at);
            }
        }
        Some(facts)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("no panic is held across this")
    }

    fn add_client(&self, client: u64, sender: mpsc::UnboundedSender<String>) -> bool {
        let mut state = self.lock();
        if state.dead {
            return false;
        }
        state.clients.insert(client, ClientSender::Relay(sender));
        true
    }

    fn add_native_client(
        &self,
        client: u64,
        sender: mpsc::UnboundedSender<NativeMessage>,
        queued_updates: Arc<AtomicUsize>,
        dropped: Arc<AtomicU64>,
    ) -> bool {
        let mut state = self.lock();
        if state.dead {
            return false;
        }
        state.clients.insert(
            client,
            ClientSender::Native {
                sender,
                queued_updates,
                dropped,
            },
        );
        true
    }

    fn holds(&self, client: u64, session: &str) -> bool {
        self.lock().sessions.get(session) == Some(&client)
    }

    fn has_ask(&self, id: &str) -> bool {
        self.lock().asks.contains_key(id)
    }

    fn remote(&self) -> bool {
        self.node != LOCAL
    }

    /// Whether the line was handed to the link's writer (its transport).
    fn send_mars(&self, line: String) -> bool {
        self.send_mars_told(line, None)
    }

    /// [`Link::send_mars`], telling `written` when the writer has written the line whole, or why
    /// not (dropped unsent when the transport is gone).
    fn send_mars_told(&self, line: String, written: Option<oneshot::Sender<Written>>) -> bool {
        self.to_mars.send(Outgoing { line, written }).is_ok()
    }

    fn send_client(state: &State, client: u64, line: String) {
        if let Some(sender) = state.clients.get(&client) {
            match sender {
                ClientSender::Relay(sender) => {
                    let _ = sender.send(line);
                }
                ClientSender::Native {
                    sender,
                    queued_updates,
                    dropped,
                } => {
                    let update = serde_json::from_str::<Value>(&line).is_ok_and(|message| {
                        message.get("method") == Some(&json!("session/update"))
                    });
                    if update
                        && queued_updates
                            .try_update(Ordering::Relaxed, Ordering::Relaxed, |queued| {
                                (queued < NATIVE_EVENT_CHANNEL).then_some(queued + 1)
                            })
                            .is_err()
                    {
                        dropped.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                    if sender.send(NativeMessage { line, update }).is_err() && update {
                        queued_updates.fetch_sub(1, Ordering::Relaxed);
                    }
                }
            }
        }
    }

    /// A request of the front's own. `reply`, when given, is told the whole answer.
    fn own_request(&self, method: &str, params: Value, reply: Option<oneshot::Sender<Value>>) {
        let mut state = self.lock();
        if state.dead {
            return;
        }
        let message = json!({"jsonrpc": "2.0", "id": 0, "method": method, "params": params});
        let Value::Object(message) = message else {
            unreachable!("built as an object")
        };
        self.forward_request(&mut state, None, Value::Null, method.into(), message, reply, None);
    }

    /// A remote node's answer to `_mars/backends` or `_mars/capacity`, each record tagged with the
    /// node it is of. The local MARS's answers are not changed: absent is `local`.
    fn tagged(&self, method: &str, mut result: Value) -> Value {
        if !self.remote() {
            return result;
        }
        let node = Value::String(self.node.clone());
        match method {
            "_mars/backends" => {
                if let Some(backends) = result.get_mut("backends").and_then(Value::as_array_mut) {
                    for backend in backends.iter_mut().filter_map(Value::as_object_mut) {
                        backend.insert("node".into(), node.clone());
                    }
                }
            }
            "_mars/capacity" => {
                if let Some(capacity) = result.get_mut("capacity").and_then(Value::as_object_mut) {
                    for reading in capacity.values_mut().filter_map(Value::as_object_mut) {
                        reading.insert("node".into(), node.clone());
                    }
                }
            }
            _ => {}
        }
        result
    }

    /// One message from relay client `client`, which goes to this node. `false` only where a
    /// request bound for MARS could not be handed to the link's writer (its transport is gone).
    fn take(&self, client: u64, message: serde_json::Map<String, Value>) -> bool {
        self.take_told(client, message, None)
    }

    /// [`Link::take`]; a request forwarded to MARS tells `written` when the link's writer has
    /// written it whole, or why not (A-1's send boundary). Anything answered here instead drops
    /// it, which tells "not written".
    fn take_told(
        &self,
        client: u64,
        mut message: serde_json::Map<String, Value>,
        written: Option<oneshot::Sender<Written>>,
    ) -> bool {
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let id = message.get("id").cloned();
        let mut state = self.lock();
        let mut handed = true;
        match (method, id) {
            (Some(method), Some(id)) if method == "initialize" => match &mut state.init {
                Init::Done(result) => {
                    let line = answer(&id, result.clone());
                    Self::send_client(&state, client, line);
                }
                Init::Asking(waiting) => waiting.push((client, id)),
                Init::None => {
                    state.init = Init::Asking(vec![(client, id.clone())]);
                    self.forward_request(&mut state, Some(client), id, method, message, None, None);
                }
            },
            (Some(method), Some(id)) if method.starts_with("_mentis/") => {
                let line = error(&id, -32601, "the front answers no such request");
                Self::send_client(&state, client, line);
            }
            (Some(method), Some(id)) => {
                handed = self.forward_request(
                    &mut state,
                    Some(client),
                    id,
                    method,
                    message,
                    None,
                    written,
                );
            }
            (Some(method), None) if method == "_mentis/live" => {
                say("relay: retired _mentis/live notification ignored");
            }
            (Some(_), None) => {
                self.send_mars(Value::Object(message).to_string());
            }
            (None, Some(id)) => {
                if let Some(ask) = state.asks.remove(&id.to_string()) {
                    if ask.method == "session/request_permission"
                        && let Some(session) = &ask.session
                    {
                        let outcome_obj = message
                            .get("result")
                            .and_then(|r| r.get("outcome"));
                        let outcome = outcome_obj
                            .and_then(|o| o.get("outcome"))
                            .and_then(Value::as_str);
                        let option = outcome_obj
                            .and_then(|o| o.get("optionId").or_else(|| o.get("option_id")))
                            .and_then(Value::as_str);
                        let answered_by = if matches!(
                            state.clients.get(&ask.client),
                            Some(ClientSender::Native { .. })
                        ) {
                            Some("mentis")
                        } else {
                            None
                        };
                        self.runs.permission_answered_detail_on(
                            &self.node,
                            session,
                            ask.title.as_deref(),
                            ask.parent.as_deref(),
                            outcome,
                            answered_by,
                            option,
                            now(),
                        );
                    }
                    if let Some(original) = ask.original {
                        message.insert("id".into(), original);
                    }
                }
                self.send_mars(Value::Object(message).to_string());
            }
            (None, None) => {}
        }
        handed
    }

    #[allow(clippy::too_many_arguments)]
    fn forward_request(
        &self,
        state: &mut State,
        client: Option<u64>,
        id: Value,
        method: String,
        mut message: serde_json::Map<String, Value>,
        reply: Option<oneshot::Sender<Value>>,
        written: Option<oneshot::Sender<Written>>,
    ) -> bool {
        let mut instance = None;
        if method == "session/new"
            && let Some(meta) = message
                .get_mut("params")
                .and_then(|params| params.get_mut("_meta"))
                .and_then(Value::as_object_mut)
        {
            instance = meta
                .remove(INSTANCE_META)
                .and_then(|value| value.as_str().map(str::to_owned));
        }
        let session = session_of(&Value::Object(message.clone()));
        if let Some(instance) = &instance {
            self.runs.session_asked(instance);
        }
        if method == "session/close"
            && let Some(session) = &session
        {
            self.runs.session_closed_on(&self.node, session);
        }
        state.next_id += 1;
        let ours = state.next_id;
        state.pending.insert(
            ours,
            Pending {
                client,
                id,
                method,
                instance,
                session,
                reply,
            },
        );
        message.insert("id".into(), json!(ours));
        self.send_mars_told(Value::Object(message).to_string(), written)
    }

    /// One message from MARS.
    #[allow(clippy::wrong_self_convention)]
    fn from_mars(&self, line: &[u8]) {
        let Ok(Value::Object(mut message)) = serde_json::from_slice::<Value>(line) else {
            say("relay: a MARS line that is not a JSON-RPC message was dropped");
            return;
        };
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let session = session_of(&Value::Object(message.clone()));
        let mut state = self.lock();
        if let Some(method) = method {
            if method == NODE_METHOD && self.remote() {
                // The node's hello: what it is, from its own side. It comes again every
                // `machine::REFRESH` with a fresh measurement.
                let commit_of = |facts: Option<&Value>| {
                    facts.and_then(|f| f.get("commit")).and_then(Value::as_str).map(str::to_owned)
                };
                let first = state.facts.is_none();
                let was = commit_of(state.facts.as_ref());
                state.facts = message.get("params").cloned();
                // Its external activity is kept only as a whole, validated report
                // (`external::admit`); a node of an earlier build carries none.
                if let Some(external) = state
                    .facts
                    .as_mut()
                    .and_then(|facts| facts.get_mut("external"))
                {
                    *external = external::admit(external);
                }
                state.facts_at = Some(now());
                // A node of another build that takes updates is offered this release's binaries
                // for its platform (`node_update.rs`); until it comes back on this build, no work
                // is placed on it (`build_differs`). Offered once per link, or when the node says
                // another build -- never again with each refreshed hello.
                let offered = if first || was != commit_of(state.facts.as_ref()) {
                    node_update::offer(&self.node, state.facts.as_ref())
                } else {
                    None
                };
                drop(state);
                if let Some(offered) = offered {
                    say(&format!(
                        "node {}: offered this release's binaries ({})",
                        self.node, offered["params"]["platform"]
                    ));
                    self.send_mars(offered.to_string());
                }
                return;
            }
            let owner = session
                .as_ref()
                .and_then(|s| state.sessions.get(s).copied());
            if method == "session/update"
                && let (Some(session), Some(update)) = (
                    &session,
                    message
                        .get("params")
                        .and_then(|params| params.get("update")),
                )
            {
                self.runs.update_on(&self.node, session, update, now());
            }
            match (message.get("id").cloned(), owner) {
                (Some(id), Some(owner)) if state.clients.contains_key(&owner) => {
                    let (given, original) = if self.remote() {
                        let n = self.asked.fetch_add(1, Ordering::Relaxed) + 1;
                        let given = json!(format!("{NODE_ASK_PREFIX}{}:{n}", self.node));
                        message.insert("id".into(), given.clone());
                        (given, Some(id))
                    } else {
                        (id, None)
                    };
                    let (title, parent) = if method == "session/request_permission" {
                        let tool_call = message
                            .get("params")
                            .and_then(|p| p.get("toolCall").or_else(|| p.get("tool_call")));
                        let title = tool_call
                            .and_then(|tc| tc.get("title"))
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let parent = tool_call
                            .and_then(|tc| tc.get("_meta"))
                            .and_then(|m| m.get("mars/tool"))
                            .and_then(|t| t.get("parent"))
                            .and_then(Value::as_str)
                            .filter(|p| !p.is_empty())
                            .map(str::to_owned);
                        (title, parent)
                    } else {
                        (None, None)
                    };
                    state.asks.insert(
                        given.to_string(),
                        Ask {
                            client: owner,
                            session,
                            method: method.clone(),
                            original,
                            title,
                            parent,
                        },
                    );
                    Self::send_client(&state, owner, Value::Object(message).to_string());
                }
                (Some(id), _) => {
                    // Nobody holds the session: a permission is answered as a cancelled turn's is.
                    let line = if method == "session/request_permission" {
                        answer(&id, json!({"outcome": {"outcome": "cancelled"}}))
                    } else {
                        error(&id, -32601, "no Mentis client holds this session")
                    };
                    self.send_mars(line);
                }
                (None, Some(owner)) => {
                    Self::send_client(&state, owner, Value::Object(message).to_string());
                }
                (None, None) => {}
            }
            return;
        }
        let Some(ours) = message.get("id").and_then(Value::as_u64) else {
            return;
        };
        let Some(mut pending) = state.pending.remove(&ours) else {
            return;
        };
        let result = message.get("result").cloned();
        if pending.method == "initialize" {
            let waiting = match std::mem::take(&mut state.init) {
                Init::Asking(waiting) => waiting,
                other => {
                    state.init = other;
                    Vec::new()
                }
            };
            if let Some(result) = &result {
                state.init = Init::Done(result.clone());
            }
            for (client, id) in waiting {
                message.insert("id".into(), id);
                Self::send_client(&state, client, Value::Object(message.clone()).to_string());
            }
            return;
        }
        match pending.method.as_str() {
            "session/new" => {
                let opened = result
                    .as_ref()
                    .and_then(|result| result.get("sessionId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                match (&opened, &pending.instance) {
                    (Some(session), Some(instance)) => {
                        self.runs.session_opened_on(&self.node, instance, session);
                    }
                    (None, Some(instance)) => self.runs.session_refused(instance),
                    _ => {}
                }
                if let Some(session) = opened {
                    match pending.client {
                        Some(client) if state.clients.contains_key(&client) => {
                            state.sessions.insert(session, client);
                        }
                        _ => self.end_session(&mut state, &session),
                    }
                }
            }
            "session/prompt" => {
                if let (Some(session), Some(result)) = (&pending.session, &result) {
                    self.runs.turn_ended_on(&self.node, session, result);
                }
            }
            "session/close" => {
                if let Some(session) = &pending.session {
                    state.sessions.remove(session);
                }
            }
            "_mars/backends" | "_mars/capacity" if self.remote() => {
                if let Some(result) = message.remove("result") {
                    message.insert("result".into(), self.tagged(&pending.method, result));
                }
            }
            _ => {}
        }
        if let Some(reply) = pending.reply.take() {
            let _ = reply.send(Value::Object(message.clone()));
        }
        if let Some(client) = pending.client {
            message.insert("id".into(), pending.id);
            Self::send_client(&state, client, Value::Object(message).to_string());
        }
    }

    /// A session nobody holds any more: cancelled, then closed, with the answers going nowhere.
    fn end_session(&self, state: &mut State, session: &str) {
        self.send_mars(
            json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}})
                .to_string(),
        );
        let close = json!({"jsonrpc": "2.0", "id": 0, "method": "session/close",
                           "params": {"sessionId": session}});
        let Value::Object(close) = close else {
            unreachable!("built as an object")
        };
        self.forward_request(
            state,
            None,
            Value::Null,
            "session/close".into(),
            close,
            None,
            None,
        );
        state.sessions.remove(session);
    }

    fn client_gone(&self, client: u64) {
        let mut state = self.lock();
        state.clients.remove(&client);
        let held: Vec<String> = state
            .sessions
            .iter()
            .filter(|(_, owner)| **owner == client)
            .map(|(session, _)| session.clone())
            .collect();
        for session in held {
            self.end_session(&mut state, &session);
        }
        let asked: Vec<String> = state
            .asks
            .iter()
            .filter(|(_, ask)| ask.client == client)
            .map(|(id, _)| id.clone())
            .collect();
        for id in asked {
            let Some(ask) = state.asks.remove(&id) else {
                continue;
            };
            let id = ask
                .original
                .unwrap_or_else(|| serde_json::from_str(&id).unwrap_or(Value::Null));
            self.send_mars(if ask.method == "session/request_permission" {
                answer(&id, json!({"outcome": {"outcome": "cancelled"}}))
            } else {
                error(
                    &id,
                    -32603,
                    "the Mentis client that held this session has gone",
                )
            });
        }
        for pending in state.pending.values_mut() {
            if pending.client == Some(client) {
                pending.client = None;
            }
        }
        if let Init::Asking(waiting) = &mut state.init {
            waiting.retain(|(waiter, _)| *waiter != client);
        }
        drop(state);
        self.runs.client_gone(client);
    }

    /// MARS has exited, or a node's link ended: every client is let go, and what was asked of it is
    /// answered nowhere. A remote node's clients stay connected (their other runs go on): each
    /// request it held is answered `interrupted`, and each client holding a session on it is told
    /// `_mentis/node` `gone`. Returns how many runs were cut off with it.
    fn gone(&self) -> usize {
        let mut state = self.lock();
        state.dead = true;
        let remote = self.remote();
        let words = format!(
            "the execution node {} went away while this run was in it: the run is over, and the \
             work it was doing stays open",
            self.node
        );
        let pending: Vec<Pending> = state.pending.drain().map(|(_, pending)| pending).collect();
        for pending in pending {
            if let (Some(instance), "session/new") = (&pending.instance, pending.method.as_str()) {
                self.runs.session_refused(instance);
            }
            if remote && let Some(client) = pending.client {
                let line = error_with(
                    &pending.id,
                    -32603,
                    &words,
                    json!({"mars": {"kind": "interrupted"}, "mentis/node": self.node}),
                );
                Self::send_client(&state, client, line);
            }
        }
        if remote {
            let mut held: HashMap<u64, Vec<String>> = HashMap::new();
            for (session, client) in &state.sessions {
                held.entry(*client).or_default().push(session.clone());
            }
            for (client, mut sessions) in held {
                sessions.sort();
                let line = json!({"jsonrpc": "2.0", "method": NODE_METHOD,
                    "params": {"node": self.node, "state": "gone", "sessions": sessions}})
                .to_string();
                Self::send_client(&state, client, line);
            }
        }
        state.clients.clear();
        state.sessions.clear();
        state.asks.clear();
        drop(state);
        let cut = self.runs.node_gone(&self.node);
        self.dead.send_replace(true);
        self.cut.send_replace(true);
        cut.len()
    }
}

#[cfg(test)]
mod tests {
    /// accept6 D8: what is compared, and what is not judged.
    #[test]
    fn a_node_build_is_judged_against_the_server_build_only_when_both_are_known() {
        let ours = "a".repeat(40);
        let hello = |commit: Value| json!({"build": "0.1.0", "commit": commit});
        let judge = |server: Option<&str>, node: &str, facts: Option<Value>| {
            build_differs_from(server, node, facts.as_ref())
        };
        assert_eq!(judge(Some(&ours), "node-x", Some(hello(json!(ours.to_ascii_uppercase())))), None);
        let other = judge(Some(&ours), "node-x", Some(hello(json!("b".repeat(40))))).unwrap();
        assert!(other.contains("node-x runs build bbbbbbbbbbbb but this server is build aaaaaaaaaaaa"), "{other}");
        for older in [json!(null), json!(7)] {
            let why = judge(Some(&ours), "node-x", Some(hello(older))).unwrap();
            assert!(why.contains("older build that does not report its commit"), "{why}");
        }
        // The server's own node, a node that has said no hello, an unknown server build: no judgement.
        assert_eq!(judge(Some(&ours), LOCAL, Some(hello(json!(null)))), None);
        assert_eq!(judge(Some(&ours), "node-x", None), None);
        assert_eq!(judge(None, "node-x", Some(hello(json!("b".repeat(40))))), None);
    }

    use super::*;

    #[test]
    fn a_command_line_reads_as_mars_argv_reads_one_on_windows() {
        assert_eq!(command_words("mars stdio"), ["mars", "stdio"]);
        assert_eq!(
            command_words(r#""C:\Program Files\MARS\mars.exe"  stdio"#),
            [r"C:\Program Files\MARS\mars.exe", "stdio"]
        );
        assert_eq!(
            command_words(r"C:\Work\MARS-venv\Scripts\mars.exe stdio"),
            [r"C:\Work\MARS-venv\Scripts\mars.exe", "stdio"]
        );
        assert_eq!(command_words(r#"a "" b"#), ["a", "", "b"]);
        assert!(command_words("   ").is_empty());
    }

    #[test]
    fn with_no_node_linked_everything_goes_to_the_local_mars() {
        let mars = Mars::new(vec!["mars".into()], Arc::new(Runs::new()));
        let mut prompt = serde_json::from_value::<serde_json::Map<String, Value>>(json!({
            "jsonrpc": "2.0", "id": 3, "method": "session/prompt",
            "params": {"sessionId": "s-1", "prompt": []}}))
        .unwrap();
        assert!(matches!(mars.target(1, &mut prompt), Target::Local));
        let mut answer = serde_json::from_value::<serde_json::Map<String, Value>>(
            json!({"jsonrpc": "2.0", "id": "mentis-node:n:1", "result": {}}),
        )
        .unwrap();
        assert!(
            matches!(mars.target(1, &mut answer), Target::Local),
            "no node, no drop"
        );
        let mut new = serde_json::from_value::<serde_json::Map<String, Value>>(json!({
            "jsonrpc": "2.0", "id": 2, "method": "session/new",
            "params": {"cwd": "/w", "_meta": {"mentis/instance": "i", "mentis/node": "local"}}}))
        .unwrap();
        assert!(matches!(mars.target(1, &mut new), Target::Local));
        assert_eq!(
            new["params"]["_meta"],
            json!({"mentis/instance": "i"}),
            "`mentis/node` is stripped as `mentis/instance` is"
        );
        let mut elsewhere = serde_json::from_value::<serde_json::Map<String, Value>>(json!({
            "jsonrpc": "2.0", "id": 2, "method": "session/new",
            "params": {"cwd": "/w", "_meta": {"mentis/node": "node-x"}}}))
        .unwrap();
        assert!(
            matches!(mars.target(1, &mut elsewhere), Target::Refuse(why) if why.contains("node-x is not linked"))
        );
        let mut capacity = serde_json::from_value::<serde_json::Map<String, Value>>(json!({
            "jsonrpc": "2.0", "id": 4, "method": "_mars/capacity", "params": {"mentis/node": "node-x"}}))
        .unwrap();
        assert!(matches!(mars.target(1, &mut capacity), Target::Refuse(_)));
        assert_eq!(capacity["params"], json!({}));
    }

    #[tokio::test]
    async fn the_unavailable_stand_in_is_recognized_and_not_spawned() {
        let stand_in: Vec<String> = if cfg!(windows) {
            ["cmd.exe", "/d", "/c", "exit", "127"].map(String::from).to_vec()
        } else {
            vec!["/bin/false".to_owned()]
        };
        let mars = Mars::new(stand_in, Arc::new(Runs::new()));
        let why = mars.link().await.unwrap_err();
        assert_eq!(why, NO_LOCAL_MARS);
        assert_eq!(mars.starts(), 0, "the stand-in is never spawned");
        // The offers surface carries the same clear words, not "is not linked".
        let offer = mars.local_offer().await;
        assert_eq!(offer.backends_error.as_deref(), Some(NO_LOCAL_MARS));
        assert_eq!(offer.capacity_error.as_deref(), Some(NO_LOCAL_MARS));
        // Both of mentis-install's forms are recognized on every host, and nothing else is.
        assert!(unavailable_stand_in(
            &["cmd.exe".into(), "/d".into(), "/c".into(), "exit".into(), "127".into()]
        ));
        assert!(unavailable_stand_in(&["/bin/false".into()]));
        assert!(!unavailable_stand_in(&["mars".into(), "stdio".into()]));
    }

    #[test]
    fn a_remote_node_s_capacity_is_tagged_with_it_and_the_local_one_s_is_not() {
        let (local, _) = Link::wire(LOCAL, None, Arc::new(Runs::new()));
        let (remote, _) = Link::wire("node-a", None, Arc::new(Runs::new()));
        let report = json!({"capacity": {"claude": {"state": "available"}}});
        assert_eq!(local.tagged("_mars/capacity", report.clone()), report);
        assert_eq!(
            remote.tagged("_mars/capacity", report)["capacity"]["claude"]["node"],
            "node-a"
        );
        let backends = json!({"backends": [{"id": "claude"}]});
        assert_eq!(
            remote.tagged("_mars/backends", backends)["backends"][0]["node"],
            "node-a"
        );
    }

    #[test]
    fn placement_is_node_first_and_only_catalogue_availability_is_authoritative() {
        let offer = NodeOffer {
            node: "node-a".into(),
            generation: 7,
            facts: None,
            backends: vec![
                json!({"id": "ready", "available": true}),
                json!({"id": "off", "available": false}),
                json!({"id": "unknown"}),
            ],
            capacity: json!({"ready": {"state": "available"},
                             "tired": {"state": "exhausted"}}),
            backends_error: None,
            capacity_error: None,
        };
        assert_eq!(
            offer.place("ready").unwrap(),
            Placement {
                node: "node-a".into(),
                runtime: "ready".into(),
                generation: 7,
            }
        );
        assert!(offer.place("off").unwrap_err().contains("not available"));
        assert!(
            offer
                .place("unknown")
                .unwrap_err()
                .contains("not available")
        );
        assert!(
            offer
                .place("missing")
                .unwrap_err()
                .contains("offers no runtime")
        );

        let signed_out = NodeOffer {
            backends: vec![json!({"id": "ready", "available": true, "authenticated": false})],
            ..offer.clone()
        };
        assert!(
            signed_out
                .place("ready")
                .unwrap_err()
                .contains("not signed in"),
            "a runtime MARS reports unauthenticated is refused, never started"
        );

        let exhausted = NodeOffer {
            backends: vec![json!({"id": "tired", "available": true})],
            ..offer
        };
        assert_eq!(exhausted.place("tired").unwrap().runtime, "tired");
    }

    #[test]
    fn native_json_errors_preserve_raw_kind_and_phase() {
        for (raw, expected) in [
            ("interrupted", NativeErrorKind::Interrupted),
            ("backend_unavailable", NativeErrorKind::BackendUnavailable),
            ("admission_refused", NativeErrorKind::AdmissionRefused),
            ("rate_limited", NativeErrorKind::RateLimited),
        ] {
            let error = error_from_answer(
                "open",
                json!({"error": {"message": raw, "data": {"mars": {"kind": raw}}}}),
            );
            assert_eq!(error.kind, expected);
            assert_eq!(error.phase, "open");
            assert_eq!(error.raw.unwrap()["error"]["data"]["mars"]["kind"], raw);
        }
        // A -32000 carrying a MARS kind is still auth: Python decides by code first.
        let auth_with_kind = error_from_answer(
            "prompt",
            json!({"error": {"code": -32000, "message": "Authentication required",
                             "data": {"mars": {"kind": "rate_limited"}}}}),
        );
        assert_eq!(auth_with_kind.kind, NativeErrorKind::AuthRequired);
        // ACP's own -32000 is auth however the backend words it (Python's `auth_required`).
        let auth = error_from_answer(
            "prompt",
            json!({"error": {"code": -32000, "message": "Authentication required",
                             "data": {"authMethods": []}}}),
        );
        assert_eq!(auth.kind, NativeErrorKind::AuthRequired);
        assert_eq!(auth.message, "Authentication required");
    }

    #[tokio::test(start_paused = true)]
    async fn a_listing_mars_gives_just_after_its_own_ten_second_bound_is_still_taken() {
        async fn answer(
            link: &Link,
            sent: &mut mpsc::UnboundedReceiver<Outgoing>,
            method: &str,
            after: std::time::Duration,
            result: Value,
        ) {
            let line = sent.recv().await.unwrap();
            let asked: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(asked["method"], method);
            tokio::time::sleep(after).await;
            link.from_mars(
                json!({"jsonrpc": "2.0", "id": asked["id"], "result": result})
                    .to_string()
                    .as_bytes(),
            );
        }

        let mars = Arc::new(Mars::new(vec!["unused".into()], Arc::new(Runs::new())));
        let (link, mut sent) = Link::wire(LOCAL, None, mars.runs().clone());
        *mars.link.lock().await = Some(link.clone());
        let asking = {
            let mars = mars.clone();
            tokio::spawn(async move { mars.offers().await })
        };
        let at_once = std::time::Duration::ZERO;
        answer(
            &link,
            &mut sent,
            "initialize",
            at_once,
            json!({"protocolVersion": 1}),
        )
        .await;
        answer(
            &link,
            &mut sent,
            "_mars/backends",
            std::time::Duration::from_millis(10_500),
            json!({"backends": [{"id": "ready", "available": true},
                                {"id": "starting", "available": false}]}),
        )
        .await;
        answer(
            &link,
            &mut sent,
            "_mars/capacity",
            at_once,
            json!({"capacity": {}}),
        )
        .await;
        let offers = asking.await.unwrap();
        assert_eq!(offers[0].backends_error, None);
        assert_eq!(offers[0].place("ready").unwrap().runtime, "ready");
    }

    #[tokio::test(start_paused = true)]
    async fn silent_remote_nodes_do_not_delay_an_answering_local_offer() {
        async fn answer(
            link: &Link,
            sent: &mut mpsc::UnboundedReceiver<Outgoing>,
            method: &str,
            result: Value,
        ) {
            let line = sent.recv().await.unwrap();
            let asked: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(asked["method"], method);
            link.from_mars(
                json!({"jsonrpc": "2.0", "id": asked["id"], "result": result})
                    .to_string()
                    .as_bytes(),
            );
        }

        let mars = Arc::new(Mars::new(vec!["unused".into()], Arc::new(Runs::new())));
        let (local, mut local_sent) = Link::wire(LOCAL, None, mars.runs().clone());
        *mars.link.lock().await = Some(local.clone());
        let (silent_a, _silent_a_sent) = Link::wire("node-a", None, mars.runs().clone());
        let (silent_b, _silent_b_sent) = Link::wire("node-b", None, mars.runs().clone());
        {
            let mut nodes = mars.nodes.lock().unwrap();
            nodes.insert("node-a".into(), silent_a);
            nodes.insert("node-b".into(), silent_b);
        }

        let began = tokio::time::Instant::now();
        let asking = {
            let mars = mars.clone();
            tokio::spawn(async move { mars.offers().await })
        };
        answer(
            &local,
            &mut local_sent,
            "initialize",
            json!({"protocolVersion": 1}),
        )
        .await;
        answer(
            &local,
            &mut local_sent,
            "_mars/backends",
            json!({"backends": [{"id": "local-ready", "available": true}]}),
        )
        .await;
        answer(
            &local,
            &mut local_sent,
            "_mars/capacity",
            json!({"capacity": {}}),
        )
        .await;

        let offers = asking.await.unwrap();
        assert!(
            began.elapsed() <= std::time::Duration::from_secs(16),
            "silent nodes held the usable local offer for {:?}",
            began.elapsed()
        );
        assert_eq!(offers.len(), 3);
        assert_eq!(offers[0].place("local-ready").unwrap().node, LOCAL);
        assert!(offers[1].backends_error.is_some());
        assert!(offers[2].backends_error.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn a_healthy_remote_first_probe_within_mars_s_ask_bound_is_offered() {
        async fn answer(
            link: &Link,
            sent: &mut mpsc::UnboundedReceiver<Outgoing>,
            method: &str,
            after: std::time::Duration,
            result: Value,
        ) {
            let line = sent.recv().await.unwrap();
            let asked: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(asked["method"], method);
            tokio::time::sleep(after).await;
            link.from_mars(
                json!({"jsonrpc": "2.0", "id": asked["id"], "result": result})
                    .to_string()
                    .as_bytes(),
            );
        }

        let mars = Arc::new(Mars::new(vec!["unused".into()], Arc::new(Runs::new())));
        let (remote, mut sent) = Link::wire("node-cold", None, mars.runs().clone());
        mars.nodes
            .lock()
            .unwrap()
            .insert("node-cold".into(), remote.clone());

        let asking = {
            let mars = mars.clone();
            tokio::spawn(async move { mars.bounded_offer("node-cold").await })
        };
        answer(
            &remote,
            &mut sent,
            "initialize",
            std::time::Duration::ZERO,
            json!({"protocolVersion": 1}),
        )
        .await;
        answer(
            &remote,
            &mut sent,
            "_mars/backends",
            std::time::Duration::from_secs(7),
            json!({"backends": [{"id": "cold-ready", "available": true}]}),
        )
        .await;
        if let Ok(Some(line)) = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            sent.recv(),
        )
        .await
        {
            let asked: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(asked["method"], "_mars/capacity");
            remote.from_mars(
                json!({"jsonrpc": "2.0", "id": asked["id"], "result": {"capacity": {}}})
                    .to_string()
                    .as_bytes(),
            );
        }

        let offer = asking.await.unwrap();
        assert_eq!(offer.backends_error, None);
        assert_eq!(offer.place("cold-ready").unwrap().node, "node-cold");
    }

    #[tokio::test]
    async fn attaching_and_relinking_each_warm_the_remote_catalogue_once() {
        async fn serve_one_link(
            mut stream: tokio::io::DuplexStream,
            warmed: mpsc::UnboundedSender<()>,
        ) {
            let (reader, mut writer) = tokio::io::split(&mut stream);
            let mut reader = BufReader::new(reader);
            let mut line = String::new();
            for expected in ["initialize", "_mars/backends"] {
                line.clear();
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    reader.read_line(&mut line),
                )
                .await
                .expect("the link warm is bounded")
                .unwrap();
                let asked: Value = serde_json::from_str(line.trim()).unwrap();
                assert_eq!(asked["method"], expected);
                let result = if expected == "initialize" {
                    json!({"protocolVersion": 1})
                } else {
                    warmed.send(()).unwrap();
                    json!({"backends": []})
                };
                writer
                    .write_all(
                        format!(
                            "{}\n",
                            json!({"jsonrpc": "2.0", "id": asked["id"], "result": result})
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            }
        }

        let mars = Arc::new(Mars::new(vec!["unused".into()], Arc::new(Runs::new())));
        let (warmed, mut warms) = mpsc::unbounded_channel();
        for _ in 0..2 {
            let (front, node) = tokio::io::duplex(4096);
            let (reader, writer) = tokio::io::split(front);
            let link = mars.attach("node-warm", None, reader, writer);
            serve_one_link(node, warmed.clone()).await;
            tokio::time::timeout(std::time::Duration::from_secs(2), warms.recv())
                .await
                .expect("one warm request")
                .expect("warm sender remains live");
            link.cut();
        }
        assert!(warms.try_recv().is_err(), "one warm per link generation");
    }

    #[tokio::test]
    async fn native_local_operations_initialize_before_any_other_request() {
        async fn request(sent: &mut mpsc::UnboundedReceiver<Outgoing>, method: &str) -> Value {
            let line = tokio::time::timeout(std::time::Duration::from_secs(2), sent.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {method}"))
                .unwrap();
            let message: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(message["method"], method);
            message
        }

        fn respond(link: &Link, request: &Value, result: Value) {
            link.from_mars(
                json!({"jsonrpc": "2.0", "id": request["id"], "result": result})
                    .to_string()
                    .as_bytes(),
            );
        }

        let mars = Arc::new(Mars::new(vec!["unused".into()], Arc::new(Runs::new())));
        let (link, mut sent) = Link::wire(LOCAL, None, mars.runs().clone());
        *mars.link.lock().await = Some(link.clone());

        let asking = {
            let mars = mars.clone();
            tokio::spawn(async move { mars.offers().await })
        };
        let initialize = request(&mut sent, "initialize").await;
        respond(&link, &initialize, json!({"protocolVersion": 1}));
        let backends = request(&mut sent, "_mars/backends").await;
        respond(
            &link,
            &backends,
            json!({"backends": [{"id": "runtime-a", "available": true}]}),
        );
        let capacity = request(&mut sent, "_mars/capacity").await;
        respond(&link, &capacity, json!({"capacity": {}}));
        let offers = asking.await.unwrap();
        assert_eq!(offers[0].place("runtime-a").unwrap().runtime, "runtime-a");

        let performing = {
            let mars = mars.clone();
            let generation = link.generation();
            tokio::spawn(async move {
                mars.open(
                    RunSpec {
                        instance: "instance-a".into(),
                        placement: Placement {
                            node: LOCAL.into(),
                            runtime: "runtime-a".into(),
                            generation,
                        },
                        cwd: "/work".into(),
                        mcp_servers: vec![],
                        meta: serde_json::Map::new(),
                        open_timeout: std::time::Duration::from_secs(2),
                        cleanup_timeout: std::time::Duration::from_secs(2),
                    },
                    Cancellation::default(),
                )
                .await
            })
        };
        let opened = request(&mut sent, "session/new").await;
        respond(
            &link,
            &opened,
            json!({"sessionId": "session-a", "mars": {"resume": true}}),
        );
        let NativeOpen::Ready(session) = performing.await.unwrap() else {
            panic!("session did not open")
        };
        let turn = session.prompt(PromptSpec {
            prompt: "hello".into(),
            reservation: Some(json!({"id": "r"})),
            turn_timeout: Some(std::time::Duration::from_secs(2)),
            permission: Box::new(|_| PermissionDecision {
                result: json!({"outcome": {"outcome": "cancelled"}}),
                reason: "unit test".into(),
            }),
            on_update: Box::new(|_| {}),
            gate: Some(Box::new(|| Ok(()))),
            on_delivery: Box::new(|_| {}),
        });
        let prompted = request(&mut sent, "session/prompt").await;
        respond(&link, &prompted, json!({"stopReason": "end_turn"}));
        let finishing = tokio::spawn(turn.finish());
        let closed = request(&mut sent, "session/close").await;
        respond(&link, &closed, json!({}));
        let outcome = finishing.await.unwrap();
        assert_eq!(outcome.opened.unwrap()["result"]["mars"]["resume"], true);

        let cancel = Cancellation::default();
        let opening = {
            let mars = mars.clone();
            let cancel = cancel.clone();
            let generation = link.generation();
            tokio::spawn(async move {
                mars.open(
                    RunSpec {
                        instance: "instance-b".into(),
                        placement: Placement {
                            node: LOCAL.into(),
                            runtime: "runtime-a".into(),
                            generation,
                        },
                        cwd: "/work".into(),
                        mcp_servers: vec![],
                        meta: serde_json::Map::new(),
                        open_timeout: std::time::Duration::from_secs(2),
                        cleanup_timeout: std::time::Duration::from_secs(2),
                    },
                    cancel,
                )
                .await
            })
        };
        let opened = request(&mut sent, "session/new").await;
        respond(&link, &opened, json!({"sessionId": "session-b"}));
        let NativeOpen::Ready(session) = opening.await.unwrap() else {
            panic!("session did not open")
        };
        cancel.cancel();
        let finishing = tokio::spawn(async move {
            session
                .prompt(PromptSpec {
                    prompt: "must not be sent".into(),
                    reservation: None,
                    turn_timeout: None,
                    permission: Box::new(|_| unreachable!()),
                    on_update: Box::new(|_| {}),
                    gate: Some(Box::new(|| Ok(()))),
                    on_delivery: Box::new(|_| {}),
                })
                .finish()
                .await
        });
        let close = request(&mut sent, "session/close").await;
        respond(&link, &close, json!({}));
        let cancelled = finishing.await.unwrap();
        assert_eq!(cancelled.error.unwrap().kind, NativeErrorKind::Cancelled);
        assert_eq!(cancelled.delivery.state, DeliveryState::Refused);

        let refusing = {
            let mars = mars.clone();
            let generation = link.generation();
            tokio::spawn(async move {
                mars.open(
                    RunSpec {
                        instance: "instance-c".into(),
                        placement: Placement {
                            node: LOCAL.into(),
                            runtime: "runtime-a".into(),
                            generation,
                        },
                        cwd: "/work".into(),
                        mcp_servers: vec![],
                        meta: serde_json::Map::new(),
                        open_timeout: std::time::Duration::from_secs(2),
                        cleanup_timeout: std::time::Duration::from_secs(2),
                    },
                    Cancellation::default(),
                )
                .await
            })
        };
        let opened = request(&mut sent, "session/new").await;
        respond(&link, &opened, json!({"sessionId": "session-c"}));
        let NativeOpen::Ready(session) = refusing.await.unwrap() else {
            panic!("session did not open")
        };
        let refusing =
            tokio::spawn(session.refuse("durable gate refused", Some(json!({"opkey": "refused"}))));
        let close = request(&mut sent, "session/close").await;
        link.from_mars(
            json!({"jsonrpc": "2.0", "id": close["id"], "error": {
                "code": -32603, "message": "close refused"
            }})
            .to_string()
            .as_bytes(),
        );
        let refused = refusing.await.unwrap();
        assert_eq!(refused.delivery.state, DeliveryState::Refused);
        assert_eq!(
            refused.delivery.detail.as_deref(),
            Some("durable gate refused")
        );
        assert_eq!(refused.delivery.reservation.unwrap()["opkey"], "refused");
        assert_eq!(
            refused.cleanup_error.unwrap().raw.unwrap()["error"]["message"],
            "close refused"
        );

        let race_cancel = Cancellation::default();
        let racing = {
            let mars = mars.clone();
            let cancel = race_cancel.clone();
            let generation = link.generation();
            tokio::spawn(async move {
                mars.open(
                    RunSpec {
                        instance: "instance-race".into(),
                        placement: Placement {
                            node: LOCAL.into(),
                            runtime: "runtime-a".into(),
                            generation,
                        },
                        cwd: "/work".into(),
                        mcp_servers: vec![],
                        meta: serde_json::Map::new(),
                        open_timeout: std::time::Duration::from_secs(2),
                        cleanup_timeout: std::time::Duration::from_secs(2),
                    },
                    cancel,
                )
                .await
            })
        };
        let opened = request(&mut sent, "session/new").await;
        respond(&link, &opened, json!({"sessionId": "session-race"}));
        let NativeOpen::Ready(session) = racing.await.unwrap() else {
            panic!("session did not open")
        };
        let rendezvous = Arc::new(std::sync::Barrier::new(2));
        let gate_rendezvous = rendezvous.clone();
        let cancel_rendezvous = rendezvous.clone();
        let cancelling = race_cancel.clone();
        let observed = Arc::new(Mutex::new(Vec::<DeliveryState>::new()));
        let observing = observed.clone();
        // The gate and cancel rendezvous while prompt owns the cancellation mutex. Cancellation
        // cannot return until the synchronous gate and Link::take have completed.
        let sending = std::thread::spawn(move || {
            session.prompt(PromptSpec {
                prompt: "raced".into(),
                reservation: Some(json!({"opkey": "race"})),
                turn_timeout: None,
                permission: Box::new(|_| unreachable!()),
                on_update: Box::new(|_| {}),
                gate: Some(Box::new(move || {
                    gate_rendezvous.wait();
                    Ok(())
                })),
                on_delivery: Box::new(move |evidence| {
                    observing.lock().unwrap().push(evidence.state)
                }),
            })
        });
        let cancelling = std::thread::spawn(move || {
            cancel_rendezvous.wait();
            cancelling.cancel();
        });
        let turn = sending.join().unwrap();
        cancelling.join().unwrap();
        let prompt = request(&mut sent, "session/prompt").await;
        assert_eq!(prompt["params"]["prompt"][0]["text"], "raced");
        let finishing = tokio::spawn(turn.finish());
        let cancel = request(&mut sent, "session/cancel").await;
        assert_eq!(cancel["params"]["sessionId"], "session-race");
        let close = request(&mut sent, "session/close").await;
        respond(&link, &close, json!({}));
        let raced = finishing.await.unwrap();
        assert_eq!(raced.delivery.state, DeliveryState::Unconfirmed);
        assert_eq!(
            *observed.lock().unwrap(),
            [DeliveryState::Sent, DeliveryState::Unconfirmed]
        );

        let stale = mars
            .open(
                RunSpec {
                    instance: "stale".into(),
                    placement: Placement {
                        node: LOCAL.into(),
                        runtime: "runtime-a".into(),
                        generation: link.generation() + 1,
                    },
                    cwd: "/work".into(),
                    mcp_servers: vec![],
                    meta: serde_json::Map::new(),
                    open_timeout: std::time::Duration::from_secs(2),
                    cleanup_timeout: std::time::Duration::from_secs(2),
                },
                Cancellation::default(),
            )
            .await;
        let NativeOpen::Ended(stale) = stale else {
            panic!("stale placement opened")
        };
        assert_eq!(stale.error.unwrap().kind, NativeErrorKind::StalePlacement);
        assert!(
            sent.try_recv().is_err(),
            "stale placement sent no ACP traffic"
        );

        let before = Cancellation::default();
        before.cancel();
        let NativeOpen::Ended(before) = mars
            .open(
                RunSpec {
                    instance: "cancelled-before".into(),
                    placement: Placement {
                        node: LOCAL.into(),
                        runtime: "runtime-a".into(),
                        generation: link.generation(),
                    },
                    cwd: "/work".into(),
                    mcp_servers: vec![],
                    meta: serde_json::Map::new(),
                    open_timeout: std::time::Duration::from_secs(2),
                    cleanup_timeout: std::time::Duration::from_secs(2),
                },
                before,
            )
            .await
        else {
            panic!("cancelled open started")
        };
        assert_eq!(before.error.unwrap().kind, NativeErrorKind::Cancelled);
        assert!(sent.try_recv().is_err());

        let during = Cancellation::default();
        let opening = {
            let mars = mars.clone();
            let during = during.clone();
            let generation = link.generation();
            tokio::spawn(async move {
                mars.open(
                    RunSpec {
                        instance: "cancelled-during".into(),
                        placement: Placement {
                            node: LOCAL.into(),
                            runtime: "runtime-a".into(),
                            generation,
                        },
                        cwd: "/work".into(),
                        mcp_servers: vec![],
                        meta: serde_json::Map::new(),
                        open_timeout: std::time::Duration::from_secs(2),
                        cleanup_timeout: std::time::Duration::from_secs(2),
                    },
                    during,
                )
                .await
            })
        };
        let pending = request(&mut sent, "session/new").await;
        during.cancel();
        let NativeOpen::Ended(during) = opening.await.unwrap() else {
            panic!("cancelled open became ready")
        };
        assert_eq!(during.error.unwrap().kind, NativeErrorKind::Cancelled);
        respond(&link, &pending, json!({"sessionId": "late-session"}));
    }

    #[tokio::test]
    async fn native_session_new_strips_front_metadata_and_keeps_mars_placement() {
        let meta = run_meta(
            serde_json::from_value(json!({"mentis/node": "wrong", "mars/backend": "wrong"}))
                .unwrap(),
            &Placement {
                node: "node-a".into(),
                runtime: "runtime-a".into(),
                generation: 1,
            },
            "instance-a".into(),
        );
        assert!(meta.get(NODE_META).is_none());
        assert_eq!(meta["mars/backend"], "runtime-a");
        let (link, mut sent) = Link::wire("node-a", None, Arc::new(Runs::new()));
        let (to_client, _from_link) = mpsc::unbounded_channel();
        assert!(link.add_client(1, to_client));
        let Value::Object(message) = json!({
            "jsonrpc": "2.0", "id": 1, "method": "session/new",
            "params": {"cwd": "/srv/work", "mcpServers": [], "_meta": {
                "mentis/instance": "instance-a", "mars/backend": "runtime-a"
            }}
        }) else {
            unreachable!()
        };
        link.take(1, message);
        let line: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
        assert_eq!(line["params"]["_meta"]["mars/backend"], "runtime-a");
        assert!(line["params"]["_meta"].get("mentis/instance").is_none());
        assert!(line["params"]["_meta"].get("mentis/node").is_none());
    }

    #[tokio::test]
    async fn native_event_bounds_report_channel_and_retention_truncation() {
        let (link, _sent) = Link::wire(LOCAL, None, Arc::new(Runs::new()));
        let (sender, receiver) = mpsc::unbounded_channel();
        let queued_updates = Arc::new(AtomicUsize::new(0));
        let mut receiver = NativeReceiver {
            receiver,
            queued_updates: queued_updates.clone(),
        };
        let dropped = Arc::new(AtomicU64::new(0));
        assert!(link.add_native_client(91, sender, queued_updates, dropped.clone()));
        for n in 0..200 {
            Link::send_client(
                &link.lock(),
                91,
                json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                    "sessionId": "s", "update": {"n": n}
                }})
                .to_string(),
            );
        }
        Link::send_client(
            &link.lock(),
            91,
            json!({"jsonrpc": "2.0", "id": 2, "result": {"stopReason": "end_turn"}}).to_string(),
        );
        let mut retained = Vec::new();
        let mut truncated = 0;
        let mut folded = evidence::Folded::default();
        let mut acknowledged = false;
        let seen = Arc::new(AtomicU64::new(0));
        let counted = seen.clone();
        let mut permission: Box<dyn FnMut(&Value) -> PermissionDecision + Send> =
            Box::new(|_| unreachable!());
        let mut on_update: Box<dyn FnMut(&TimedUpdate) + Send> = Box::new(move |_| {
            counted.fetch_add(1, Ordering::Relaxed);
        });
        native_wait_optional(
            &link,
            &mut receiver,
            91,
            &json!(2),
            &mut retained,
            &mut truncated,
            &mut folded,
            &mut acknowledged,
            None,
            "prompt",
            None,
            Some((&mut permission, &mut on_update)),
        )
        .await
        .unwrap();
        assert_eq!(
            seen.load(Ordering::Relaxed),
            200,
            "callback saw every accepted event"
        );
        assert_eq!(retained.len(), NATIVE_EVENT_RETAINED);
        assert_eq!(truncated, 200 - NATIVE_EVENT_RETAINED as u64);
        assert_eq!(
            folded.observed(),
            200,
            "the fold takes every update, bounded sample or not"
        );
        assert!(acknowledged);

        let (sender, receiver) = mpsc::unbounded_channel();
        let queued_updates = Arc::new(AtomicUsize::new(0));
        let mut receiver = NativeReceiver {
            receiver,
            queued_updates: queued_updates.clone(),
        };
        let channel_dropped = Arc::new(AtomicU64::new(0));
        assert!(link.add_native_client(92, sender, queued_updates, channel_dropped.clone()));
        for n in 0..(NATIVE_EVENT_CHANNEL + 10) {
            Link::send_client(
                &link.lock(),
                92,
                json!({"jsonrpc": "2.0", "method": "session/update", "params": {"n": n}})
                    .to_string(),
            );
        }
        Link::send_client(
            &link.lock(),
            92,
            json!({"jsonrpc": "2.0", "id": 99, "result": {"stopReason": "end_turn"}}).to_string(),
        );
        assert_eq!(channel_dropped.load(Ordering::Relaxed), 10);
        for _ in 0..NATIVE_EVENT_CHANNEL {
            assert!(receiver.recv().await.is_some());
        }
        let terminal: Value = serde_json::from_str(&receiver.recv().await.unwrap()).unwrap();
        assert_eq!(terminal["id"], 99);
    }

    /// A RUN WAITING FOR THE OWNER'S ANSWER DOES NOT STRAND THE SERVER'S OTHER WORK.
    ///
    /// The permission callback waits (synchronously) until the owner answers in the record. It
    /// was called on the run's runtime worker as it stood, so work that worker had just woken sat
    /// in its LIFO slot, which no other worker takes: on Linux the owner's own Deny
    /// (`POST /api/conversations/{c}/turns`) never answered while the run waited for it (mcpfix,
    /// 2026-12-04, gdb on devbox: one worker in `LivePolicy::wait_deciding`, seven parked). Here
    /// the callback wakes a task and then waits for it, as the answer's commit waited on the POST.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_permission_wait_does_not_strand_work_its_worker_woke() {
        let (link, _sent) = Link::wire(LOCAL, None, Arc::new(Runs::new()));
        let (sender, receiver) = mpsc::unbounded_channel();
        let queued_updates = Arc::new(AtomicUsize::new(0));
        let mut receiver = NativeReceiver {
            receiver,
            queued_updates: queued_updates.clone(),
        };
        assert!(link.add_native_client(94, sender, queued_updates, Arc::new(AtomicU64::new(0))));
        Link::send_client(
            &link.lock(),
            94,
            json!({"jsonrpc": "2.0", "id": 7, "method": "session/request_permission",
                   "params": {"sessionId": "s", "toolCall": {"toolCallId": "t", "title": "x"},
                              "options": []}})
            .to_string(),
        );
        Link::send_client(
            &link.lock(),
            94,
            json!({"jsonrpc": "2.0", "id": 2, "result": {"stopReason": "end_turn"}}).to_string(),
        );
        // The other work: a task waiting to be woken, as the owner's POST waited for its commit.
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
        let (wake_tx, wake_rx) = tokio::sync::oneshot::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let other = tokio::spawn(async move {
            let _ = ready_tx.send(());
            let _ = wake_rx.await;
            let _ = done_tx.send(());
        });
        ready_rx.await.unwrap();
        let ran = Arc::new(AtomicU64::new(0));
        let saw = ran.clone();
        let mut wake = Some(wake_tx);
        let mut permission: Box<dyn FnMut(&Value) -> PermissionDecision + Send> =
            Box::new(move |_| {
                let _ = wake.take().expect("one request").send(());
                if done_rx.recv_timeout(std::time::Duration::from_secs(10)).is_ok() {
                    saw.store(1, Ordering::SeqCst);
                }
                PermissionDecision {
                    result: json!({"outcome": {"outcome": "cancelled"}}),
                    reason: "test".into(),
                }
            });
        let mut on_update: Box<dyn FnMut(&TimedUpdate) + Send> = Box::new(|_| {});
        // On a runtime worker, as a run is (`front::dispatch::spawn`).
        let link_in_run = link.clone();
        tokio::spawn(async move {
            let mut retained = Vec::new();
            let mut truncated = 0;
            let mut folded = evidence::Folded::default();
            let mut acknowledged = false;
            native_wait_optional(
                &link_in_run,
                &mut receiver,
                94,
                &json!(2),
                &mut retained,
                &mut truncated,
                &mut folded,
                &mut acknowledged,
                None,
                "prompt",
                None,
                Some((&mut permission, &mut on_update)),
            )
            .await
            .unwrap();
        })
        .await
        .unwrap();
        other.await.unwrap();
        assert_eq!(
            ran.load(Ordering::SeqCst),
            1,
            "the task the waiting run woke ran while the run waited"
        );
    }

    /// A LONG, TOOL-HEAVY TURN KEEPS ALL OF ITS ANSWER.
    ///
    /// The shape that lost one: tool calls, then a final answer streamed as token-sized deltas,
    /// together far past the evidence sample's bound. Before the fold, `collected_text` was
    /// replayed from the retained sample, so the answer stopped mid-word at the bound and the run
    /// still ended a clean `reported_done` (the homelab design request, execution 256cefdc,
    /// 2026-12-03: 555 characters kept of a several-thousand-word answer).
    #[tokio::test]
    async fn a_long_tool_heavy_turn_keeps_every_word_past_the_event_bound() {
        let (link, _sent) = Link::wire(LOCAL, None, Arc::new(Runs::new()));
        let (sender, receiver) = mpsc::unbounded_channel();
        let queued_updates = Arc::new(AtomicUsize::new(0));
        let mut receiver = NativeReceiver {
            receiver,
            queued_updates: queued_updates.clone(),
        };
        let dropped = Arc::new(AtomicU64::new(0));
        assert!(link.add_native_client(93, sender, queued_updates, dropped.clone()));
        let words: Vec<String> = (0..400).map(|n| format!("word{n} ")).collect();
        // Streamed as a run streams, the reader draining behind the writer, so the native queue
        // ([`NATIVE_EVENT_CHANNEL`]) never backs up and this is only about the evidence bound.
        let writing = tokio::spawn({
            let link = link.clone();
            let words = words.clone();
            async move {
                let send = |update: Value| {
                    Link::send_client(
                        &link.lock(),
                        93,
                        json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                            "sessionId": "s", "update": update
                        }})
                        .to_string(),
                    );
                };
                // Fourteen tool calls, each with its completion, as the lost run made.
                for n in 0..14 {
                    let id = format!("toolu_{n}");
                    send(json!({"sessionUpdate": "tool_call", "toolCallId": id,
                                "title": "WebSearch", "kind": "fetch", "status": "in_progress"}));
                    tokio::task::yield_now().await;
                    send(json!({"sessionUpdate": "tool_call_update", "toolCallId": id,
                                "status": "completed"}));
                    tokio::task::yield_now().await;
                }
                // Then the answer, in token-sized deltas: far past NATIVE_EVENT_RETAINED.
                for word in &words {
                    send(json!({"sessionUpdate": "agent_message_chunk", "messageId": "m1",
                                "content": {"type": "text", "text": word}}));
                    tokio::task::yield_now().await;
                }
                Link::send_client(
                    &link.lock(),
                    93,
                    json!({"jsonrpc": "2.0", "id": 2, "result": {"stopReason": "end_turn"}})
                        .to_string(),
                );
            }
        });

        let mut retained = Vec::new();
        let mut truncated = 0;
        let mut folded = evidence::Folded::default();
        let mut acknowledged = false;
        native_wait_optional(
            &link,
            &mut receiver,
            93,
            &json!(2),
            &mut retained,
            &mut truncated,
            &mut folded,
            &mut acknowledged,
            None,
            "prompt",
            None,
            None,
        )
        .await
        .unwrap();
        writing.await.unwrap();

        let sent = 14 * 2 + words.len();
        assert_eq!(
            dropped.load(Ordering::Relaxed),
            0,
            "nothing was lost before the run read it"
        );
        assert_eq!(retained.len(), NATIVE_EVENT_RETAINED, "the sample is bounded");
        assert!(truncated > 0, "the run did pass the sample's bound");
        assert_eq!(folded.observed(), sent as u64);

        let mut outcome = ended_outcome();
        outcome.folded = folded;
        outcome.updates = retained;
        outcome.retention_truncated = truncated;
        let text = evidence::collected_text(&outcome);
        assert_eq!(text, words.concat(), "every word of the answer is kept");
        assert!(
            text.ends_with("word399 "),
            "the answer is not cut off at the bound: {}",
            &text[text.len().saturating_sub(40)..]
        );
    }

    /// An outcome with nothing of its own, for the measurement tests.
    fn ended_outcome() -> NativeOutcome {
        NativeOutcome {
            instance: "instance-a".into(),
            placement: Placement {
                node: LOCAL.into(),
                runtime: "claude".into(),
                generation: 0,
            },
            session: Some("s".into()),
            opened: None,
            updates: Vec::new(),
            folded: Default::default(),
            answer: Some(json!({"result": {"stopReason": "end_turn"}})),
            delivery: DeliveryEvidence {
                state: DeliveryState::Supplied,
                reservation: None,
                detail: None,
                acknowledged: true,
                sent_at: Some(1.0),
                acknowledged_at: Some(2.0),
                acknowledged_by: None,
            },
            error: None,
            cleanup_error: None,
            acknowledged: true,
            channel_truncated: 0,
            retention_truncated: 0,
            tooling: None,
            sent: None,
            clock: Default::default(),
        }
    }

    /// CR-3 (A-1): a writer that fails tells the line's waiter, and stops; one that writes the
    /// line, its newline and a flush tells it was written.
    #[tokio::test]
    async fn the_writer_tells_whether_a_line_was_written_whole() {
        struct Broken;
        impl AsyncWrite for Broken {
            fn poll_write(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                _: &[u8],
            ) -> std::task::Poll<std::io::Result<usize>> {
                std::task::Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "broken pipe",
                )))
            }
            fn poll_flush(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
            fn poll_shutdown(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
        }
        let (tell, told) = oneshot::channel();
        let out = Outgoing {
            line: "{\"method\":\"session/prompt\"}".into(),
            written: Some(tell),
        };
        assert!(!write_line(&mut Broken, out).await, "the writer stops");
        let said = told.await.unwrap().unwrap_err();
        assert!(said.contains("broken pipe"), "{said}");

        let mut wire: Vec<u8> = Vec::new();
        let (tell, told) = oneshot::channel();
        let out = Outgoing {
            line: "{\"method\":\"session/prompt\"}".into(),
            written: Some(tell),
        };
        assert!(write_line(&mut wire, out).await);
        assert_eq!(told.await.unwrap(), Ok(()));
        assert_eq!(wire, b"{\"method\":\"session/prompt\"}\n");
        // A line nobody waits on is written as before.
        let out = Outgoing {
            line: "x".into(),
            written: None,
        };
        assert!(write_line(&mut wire, out).await);
    }

    /// CR-3 (A-1): the `prompt-sent` receipt follows the transport's completed write of the
    /// `session/prompt` line, never its enqueueing. A write that fails -- or a transport that ends
    /// before writing it -- appends no receipt, and the end's `sent_digest` says the write failed
    /// (read as `send-failed`), with the digest of the exact text still kept.
    #[tokio::test]
    async fn the_sent_receipt_follows_the_completed_write_and_never_a_failed_one() {
        async fn request(sent: &mut mpsc::UnboundedReceiver<Outgoing>, method: &str) -> Outgoing {
            let out = tokio::time::timeout(std::time::Duration::from_secs(2), sent.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {method}"))
                .unwrap();
            let message: Value = serde_json::from_str(&out).unwrap();
            assert_eq!(message["method"], method, "{message}");
            out
        }
        fn respond(link: &Link, request: &Outgoing, result: Value) {
            let message: Value = serde_json::from_str(request).unwrap();
            link.from_mars(
                json!({"jsonrpc": "2.0", "id": message["id"], "result": result})
                    .to_string()
                    .as_bytes(),
            );
        }

        let mars = Arc::new(Mars::new(vec!["unused".into()], Arc::new(Runs::new())));
        let (link, mut sent) = Link::wire(LOCAL, None, mars.runs().clone());
        *mars.link.lock().await = Some(link.clone());
        let asking = {
            let mars = mars.clone();
            tokio::spawn(async move { mars.offers().await })
        };
        let initialize = request(&mut sent, "initialize").await;
        respond(&link, &initialize, json!({"protocolVersion": 1}));
        let backends = request(&mut sent, "_mars/backends").await;
        respond(
            &link,
            &backends,
            json!({"backends": [{"id": "runtime-a", "available": true}]}),
        );
        let capacity = request(&mut sent, "_mars/capacity").await;
        respond(&link, &capacity, json!({"capacity": {}}));
        asking.await.unwrap();

        // How the write goes: told written, told a broken pipe, or never reached (dropped); or
        // written whole with a receipt that could not be appended.
        enum Write {
            Whole,
            Broken,
            Dropped,
            ReceiptFailed,
        }
        // CR2-2: the run's grant, prepared before the send with what it held before (nothing),
        // takes the composition's sources only once the receipt is written.
        let grants = crate::front::native_grants::NativeGrants::default();
        for (case, write) in [
            ("written", Write::Whole),
            ("broken", Write::Broken),
            ("dropped", Write::Dropped),
            ("receipt-failed", Write::ReceiptFailed),
        ] {
            let opening = {
                let mars = mars.clone();
                let generation = link.generation();
                tokio::spawn(async move {
                    mars.open(
                        RunSpec {
                            instance: format!("instance-{case}"),
                            placement: Placement {
                                node: LOCAL.into(),
                                runtime: "runtime-a".into(),
                                generation,
                            },
                            cwd: "/work".into(),
                            mcp_servers: vec![],
                            meta: serde_json::Map::new(),
                            open_timeout: std::time::Duration::from_secs(2),
                            cleanup_timeout: std::time::Duration::from_secs(2),
                        },
                        Cancellation::default(),
                    )
                    .await
                })
            };
            let opened = request(&mut sent, "session/new").await;
            respond(&link, &opened, json!({"sessionId": format!("session-{case}")}));
            let NativeOpen::Ready(mut session) = opening.await.unwrap() else {
                panic!("{case}: session did not open")
            };
            let receipts = Arc::new(Mutex::new(Vec::<String>::new()));
            let receipting = receipts.clone();
            let appended = if matches!(write, Write::ReceiptFailed) {
                "failed"
            } else {
                "written"
            };
            let grant = grants
                .prepare(crate::front::grants::Grant {
                    corpus: "corpus".into(),
                    scope: "request".into(),
                    operations: Some(vec![]),
                    identity: Some(crate::front::grants::Identity {
                        instance: Some(format!("instance-{case}")),
                        ..Default::default()
                    }),
                    delivered: Some(vec![]),
                })
                .unwrap();
            grant.activate().unwrap();
            let key = grant.key().to_owned();
            session.set_on_sent(observe::committing(
                Box::new(move |prompt: &str| {
                    receipting.lock().unwrap().push(prompt.to_owned());
                    let mut sent = observe::sent_digest(prompt);
                    sent["receipt"] = json!(appended);
                    sent
                }),
                Some(grant.delivery()),
                vec!["ent-workflow-now".into()],
            ));
            let text = format!("do it ({case}) \u{1f600}\r\n");
            let turn = session.prompt(PromptSpec {
                prompt: text.clone(),
                reservation: None,
                turn_timeout: Some(std::time::Duration::from_secs(2)),
                permission: Box::new(|_| unreachable!()),
                on_update: Box::new(|_| {}),
                gate: Some(Box::new(|| Ok(()))),
                on_delivery: Box::new(|_| {}),
            });
            // Taken by the link: nothing is receipted before its writer has written it.
            assert!(receipts.lock().unwrap().is_empty(), "{case}: receipted on enqueue");
            let finishing = tokio::spawn(turn.finish());
            let prompted = request(&mut sent, "session/prompt").await;
            let prompted_value: Value = serde_json::from_str(&prompted).unwrap();
            assert_eq!(prompted_value["params"]["prompt"][0]["text"], text.as_str());
            let message = prompted.line.clone();
            match write {
                Write::Whole | Write::ReceiptFailed => prompted.tell(Ok(())),
                Write::Broken => prompted.tell(Err(
                    "writing the request to the transport failed: broken pipe".into(),
                )),
                Write::Dropped => drop(prompted),
            }
            // The turn's own end (a stand-in MARS answers it either way).
            link.from_mars(
                json!({"jsonrpc": "2.0", "id": serde_json::from_str::<Value>(&message).unwrap()["id"],
                       "result": {"stopReason": "end_turn"}})
                .to_string()
                .as_bytes(),
            );
            let close = request(&mut sent, "session/close").await;
            respond(&link, &close, json!({}));
            let outcome = finishing.await.unwrap();
            let sent_digest = outcome.sent.clone().expect("the digest is kept");
            assert_eq!(sent_digest["sha256"], observe::sent_digest(&text)["sha256"], "{case}");
            let held = grants.serve(&key).expect("the run's grant is held").grant.delivered;
            match write {
                Write::Whole => {
                    assert_eq!(*receipts.lock().unwrap(), vec![text.clone()], "{case}");
                    assert_eq!(sent_digest["receipt"], "written", "{sent_digest}");
                    assert_eq!(sent_digest["transport"], "written", "{sent_digest}");
                    assert_eq!(sent_digest["delivered_committed"], true, "{sent_digest}");
                    assert_eq!(held, Some(vec!["ent-workflow-now".to_owned()]), "{case}");
                }
                Write::ReceiptFailed => {
                    assert_eq!(*receipts.lock().unwrap(), vec![text.clone()], "{case}");
                    assert_eq!(sent_digest["receipt"], "failed", "{sent_digest}");
                    assert_eq!(sent_digest["delivered_committed"], false, "{sent_digest}");
                    assert_eq!(held, Some(vec![]), "{case}: the prior delivered set is kept");
                }
                Write::Broken | Write::Dropped => {
                    assert!(receipts.lock().unwrap().is_empty(), "{case}: a receipt for an unwritten prompt");
                    assert_eq!(sent_digest["receipt"], "not-written", "{sent_digest}");
                    assert_eq!(sent_digest["transport"], "write-failed", "{sent_digest}");
                    assert!(sent_digest["transport_error"].as_str().is_some(), "{sent_digest}");
                    assert_eq!(held, Some(vec![]), "{case}: the prior delivered set is kept");
                }
            }
            drop(grant);
        }
    }
}
