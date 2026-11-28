//! MARS as the front's child (M1). The front starts `mars stdio`, speaks ACP with it over stdio, and
//! relays it to Python, which still dispatches until M4: Python's `MarsExecution` connects to
//! `POST /private/mars` on the public port (loopback, with the boot secret) and, after `101`, speaks
//! the same newline-delimited JSON-RPC it spoke to `mars stdio` before. Every message passes through
//! here, so the front holds live run state ([`runs::Runs`]) without asking Python for it.
//!
//! **The interim interface, and its removal point (M4):**
//! - Python asks for a run with ACP itself: `session/new` (carrying `_meta["mentis/instance"]`,
//!   the handle the run is performed on, which the front strips before MARS sees it), then
//!   `session/prompt`; it stops one with `session/cancel`. It receives the run's events as ACP
//!   `session/update` and `session/request_permission`, which it answers as before.
//! - Python tells the front what only the dispatcher knows (its runs' dispatch marks, its instance
//!   handles, the live executions) as one `_mentis/live` notification, `{"text": <json.dumps>}`,
//!   whenever that changes. It never reaches MARS.
//!
//! **What this is not.** It restarts nothing and watches nothing. MARS is started when a relay client
//! connects and none is running, once per connection, as Python's `_ensure_connection` made "exactly
//! one fresh start attempt" per call. If MARS exits, every relay connection is closed; the next one
//! Python opens starts MARS again. No loop, timer or retry is behind that.

pub mod runs;

use std::collections::HashMap;
use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};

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
/// Python's notification of the dispatcher's state.
pub const LIVE_METHOD: &str = "_mentis/live";

/// The front's MARS: its command, and the one process when running.
pub struct Mars {
    command: Vec<String>,
    runs: Arc<Runs>,
    link: tokio::sync::Mutex<Option<Arc<Link>>>,
    clients: AtomicU64,
    started: AtomicU64,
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

impl Mars {
    pub fn new(command: Vec<String>, runs: Arc<Runs>) -> Self {
        Self {
            command,
            runs,
            link: tokio::sync::Mutex::new(None),
            clients: AtomicU64::new(0),
            started: AtomicU64::new(0),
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

    /// Relay one client until it or MARS ends. `already` is what the client sent after its head.
    pub async fn relay<R, W>(&self, link: Arc<Link>, reader: R, mut writer: W, already: Vec<u8>)
    where
        R: AsyncRead + Unpin + Send,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let client = self.clients.fetch_add(1, Ordering::Relaxed) + 1;
        let (to_client, mut outbound) = mpsc::unbounded_channel::<String>();
        if !link.add_client(client, to_client) {
            return;
        }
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
        loop {
            line.clear();
            let read = tokio::select! {
                read = read_line(&mut lines, &mut line) => read,
                _ = dead.wait_for(|dead| *dead) => break,
            };
            match read {
                Ok(true) => link.from_client(client, &line),
                Ok(false) | Err(_) => break,
            }
        }
        link.client_gone(client);
        let _ = writing.await;
    }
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
}

#[derive(Debug, Default)]
enum Init {
    #[default]
    None,
    /// The first client's `initialize` is with MARS; these wait for its answer.
    Asking(Vec<(u64, Value)>),
    Done(Value),
}

#[derive(Debug, Default)]
struct State {
    next_id: u64,
    pending: HashMap<u64, Pending>,
    clients: HashMap<u64, mpsc::UnboundedSender<String>>,
    /// Session -> the client that opened it.
    sessions: HashMap<String, u64>,
    /// MARS's requests to a client, by their id's JSON: (client, session, method).
    asks: HashMap<String, (u64, Option<String>, String)>,
    init: Init,
    dead: bool,
}

/// One running `mars stdio`.
pub struct Link {
    to_mars: mpsc::UnboundedSender<String>,
    state: Mutex<State>,
    dead: watch::Sender<bool>,
    runs: Arc<Runs>,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link")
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

fn answer(id: &Value, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

fn error(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

impl Link {
    fn start(command: &[String], runs: Arc<Runs>) -> Result<Arc<Link>, String> {
        let Some((program, args)) = command.split_first() else {
            return Err("no MARS command".into());
        };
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
        let (to_mars, mut lines) = mpsc::unbounded_channel::<String>();
        let (dead, _) = watch::channel(false);
        let link = Arc::new(Link {
            to_mars,
            state: Mutex::new(State::default()),
            dead,
            runs,
        });
        tokio::spawn(async move {
            while let Some(line) = lines.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err()
                    || stdin.write_all(b"\n").await.is_err()
                {
                    break;
                }
                let _ = stdin.flush().await;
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

    pub fn is_dead(&self) -> bool {
        self.lock().dead
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("no panic is held across this")
    }

    fn add_client(&self, client: u64, sender: mpsc::UnboundedSender<String>) -> bool {
        let mut state = self.lock();
        if state.dead {
            return false;
        }
        state.clients.insert(client, sender);
        true
    }

    fn send_mars(&self, line: String) {
        let _ = self.to_mars.send(line);
    }

    fn send_client(state: &State, client: u64, line: String) {
        if let Some(sender) = state.clients.get(&client) {
            let _ = sender.send(line);
        }
    }

    /// One message from relay client `client`.
    fn from_client(&self, client: u64, line: &[u8]) {
        let Ok(Value::Object(message)) = serde_json::from_slice::<Value>(line) else {
            say("relay: a client line that is not a JSON-RPC message was dropped");
            return;
        };
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let id = message.get("id").cloned();
        let mut state = self.lock();
        match (method, id) {
            (Some(method), Some(id)) if method == "initialize" => match &mut state.init {
                Init::Done(result) => {
                    let line = answer(&id, result.clone());
                    Self::send_client(&state, client, line);
                }
                Init::Asking(waiting) => waiting.push((client, id)),
                Init::None => {
                    state.init = Init::Asking(vec![(client, id.clone())]);
                    self.forward_request(&mut state, Some(client), id, method, message);
                }
            },
            (Some(method), Some(id)) if method.starts_with("_mentis/") => {
                let line = error(&id, -32601, "the front answers no such request");
                Self::send_client(&state, client, line);
            }
            (Some(method), Some(id)) => {
                self.forward_request(&mut state, Some(client), id, method, message);
            }
            (Some(method), None) if method == LIVE_METHOD => {
                let text = message
                    .get("params")
                    .and_then(|params| params.get("text"))
                    .and_then(Value::as_str);
                match text.map(|text| self.runs.dispatch(client, text)) {
                    Some(Ok(())) => {}
                    Some(Err(why)) => say(&format!("relay: {LIVE_METHOD} not taken: {why}")),
                    None => say(&format!("relay: {LIVE_METHOD} without its text")),
                }
            }
            (Some(_), None) => self.send_mars(Value::Object(message).to_string()),
            (None, Some(id)) => {
                if let Some((_, session, method)) = state.asks.remove(&id.to_string())
                    && method == "session/request_permission"
                    && let Some(session) = session
                {
                    self.runs.permission_answered(&session);
                }
                self.send_mars(Value::Object(message).to_string());
            }
            (None, None) => {}
        }
    }

    fn forward_request(
        &self,
        state: &mut State,
        client: Option<u64>,
        id: Value,
        method: String,
        mut message: serde_json::Map<String, Value>,
    ) {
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
            self.runs.session_closed(session);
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
            },
        );
        message.insert("id".into(), json!(ours));
        self.send_mars(Value::Object(message).to_string());
    }

    /// One message from MARS.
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
            let owner = session.as_ref().and_then(|s| state.sessions.get(s).copied());
            if method == "session/update"
                && let (Some(session), Some(update)) = (
                    &session,
                    message.get("params").and_then(|params| params.get("update")),
                )
            {
                self.runs.update(session, update);
            }
            match (message.get("id").cloned(), owner) {
                (Some(id), Some(owner)) if state.clients.contains_key(&owner) => {
                    state
                        .asks
                        .insert(id.to_string(), (owner, session, method.clone()));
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
        let Some(pending) = state.pending.remove(&ours) else {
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
                        self.runs.session_opened(instance, session);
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
                    self.runs.turn_ended(session, result);
                }
            }
            "session/close" => {
                if let Some(session) = &pending.session {
                    state.sessions.remove(session);
                }
            }
            _ => {}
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
        self.forward_request(state, None, Value::Null, "session/close".into(), close);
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
        let asked: Vec<(String, Option<String>, String)> = state
            .asks
            .iter()
            .filter(|(_, (owner, _, _))| *owner == client)
            .map(|(id, (_, session, method))| (id.clone(), session.clone(), method.clone()))
            .collect();
        for (id, _, method) in asked {
            state.asks.remove(&id);
            let id: Value = serde_json::from_str(&id).unwrap_or(Value::Null);
            self.send_mars(if method == "session/request_permission" {
                answer(&id, json!({"outcome": {"outcome": "cancelled"}}))
            } else {
                error(&id, -32603, "the Mentis client that held this session has gone")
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

    /// MARS has exited: every client is let go, and what was asked of it is answered nowhere.
    fn gone(&self) {
        let mut state = self.lock();
        state.dead = true;
        for pending in state.pending.values() {
            if let (Some(instance), "session/new") = (&pending.instance, pending.method.as_str()) {
                self.runs.session_refused(instance);
            }
        }
        state.pending.clear();
        state.clients.clear();
        state.sessions.clear();
        state.asks.clear();
        drop(state);
        self.runs.mars_gone();
        self.dead.send_replace(true);
    }
}

#[cfg(test)]
mod tests {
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
}
