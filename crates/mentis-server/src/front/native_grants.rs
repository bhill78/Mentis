//! Live grants owned by the native dispatcher.
//!
//! Python's mirror remains only for compatibility sessions and dispatcher-oracle tests. Native
//! runs do not enter it: their opaque token is prepared before MARS opens, activated only after
//! the durable start commits, and revoked when the run stops. A served answer holds the grant
//! through the socket tail, so revocation and the last accepted response byte are ordered.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use mentis_record::pyjson::Py;
use mentis_record::write::ActRecord;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::grants::{Grant, Identity};
use super::tail::{Barrier, Refused};

#[derive(Default)]
struct State {
    by_key: HashMap<String, Arc<Entry>>,
    by_execution: HashMap<String, String>,
}

struct Entry {
    grant: Grant,
    /// THE SOURCES THIS RUN WAS DELIVERED, as committed so far (A-1): what the grant was prepared
    /// with until [`Delivery::commit`] replaces it, once the run's prompt-sent receipt is written.
    delivered: Mutex<Option<Vec<String>>>,
    live: Mutex<Live>,
}

impl Entry {
    /// The grant as it stands: its identity and operations as prepared, its delivered sources as
    /// committed.
    fn current(&self) -> Grant {
        let mut grant = self.grant.clone();
        grant.delivered = self
            .delivered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        grant
    }
}

#[derive(Default)]
struct Live {
    active: bool,
    holds: usize,
}

/// The front-local grant table. It is deliberately not durable: its lifetime is the native run.
#[derive(Clone, Default)]
pub struct NativeGrants {
    state: Arc<Mutex<State>>,
}

/// The only scope choices native production composition may make. Ordinary scope is read from the
/// start's record-authoritative authority. Managed scope is a mechanical function of the verified
/// Magnet id and whether its selector carries a Perspective.
pub enum Scope<'a> {
    Recorded,
    Magnet { id: &'a str, synthesis: bool },
}

/// The longest handed-over grant: Python reads no header line past 65,536 bytes.
const HANDOVER_MOST: usize = 60_000;

/// `worker.SESSION_SCOPE`: a hand-started session's grant (`crate::session_grant`).
pub const SESSION_SCOPE: &str = crate::session_grant::SESSION_SCOPE;

/// The header a forwarded call tells Python which hand-started sessions this front holds the
/// grants of ([`NativeGrants::sessions_said`]); Python believes it only beside the boot secret.
pub const SESSIONS_HELD_HEADER: &str = "X-Mentis-Sessions-Held";

/// A hand-started session's grant as `authority._session_shape` holds it: its own execution, the
/// runtime and host it asked as, its Participant, `worker.AUTHORITY`, and no request,
/// Conversation, run, Persona or delivered source.
pub fn session_grant(
    corpus: &str,
    execution: &str,
    participant: &str,
    runtime: &str,
    host: &str,
) -> Grant {
    Grant {
        corpus: corpus.to_owned(),
        scope: SESSION_SCOPE.to_owned(),
        operations: Some(mentis_ops::rules::permitted::authority()),
        identity: Some(Identity {
            instance: Some(execution.to_owned()),
            participant: Some(participant.to_owned()),
            runtime: Some(runtime.to_owned()),
            expectation: None,
            conversation: None,
            run: None,
            persona: None,
            host: Some(host.to_owned()),
        }),
        delivered: Some(Vec::new()),
    }
}

const MCP_POLICY_FILE: &str = "mcp-policy.json";
const MCP_POLICY_FORMAT: &str = "mentis.mcp-policy";
const MCP_POLICY_VERSION: u64 = 1;
const DEFAULT_MENTIS_SERVERS: [&str; 5] = [
    "127.0.0.1:8760",
    "127.0.0.1:18760",
    "127.0.0.1:8770",
    "127.0.0.1:8773",
    "127.0.0.1:8790",
];

/// The complete MCP input for one native MARS session: its only client server and the policy
/// statement that excludes unintended user-level Mentis registrations.
#[derive(Debug, PartialEq)]
pub struct RunMcp {
    pub servers: Vec<Value>,
    pub statement: Value,
}

/// Build the exact door grant from a complete decided start. No caller supplies identity,
/// operations, or a free-form scope.
pub fn from_start(
    corpus: &str,
    start: &ActRecord,
    scope: Scope<'_>,
    delivered: Vec<String>,
) -> Result<Grant, String> {
    if corpus.is_empty() || start.act != "execution-started" || start.id.is_empty() {
        return Err("a native grant needs its corpus and named execution-started".into());
    }
    let detail = object(start.detail.as_ref(), "execution-started detail")?;
    let authority = object(field(detail, "authority"), "execution-started authority")?;
    let recorded_scope = text(field(authority, "scope"), "authority.scope")?;
    let operations = strings(field(authority, "organising"), "authority.organising")?;
    if operations.iter().any(String::is_empty) || has_duplicates(&operations) {
        return Err("execution-started authority has invalid organising operations".into());
    }
    let scope = match scope {
        Scope::Recorded => recorded_scope.to_owned(),
        Scope::Magnet { id, synthesis } => {
            if id.is_empty() || id.chars().any(char::is_whitespace) {
                return Err("a managed native grant needs its Magnet id".into());
            }
            format!(
                "{}{}",
                if synthesis {
                    "magnet-synthesis:"
                } else {
                    "magnet:"
                },
                id
            )
        }
    };
    if delivered.iter().any(String::is_empty) || has_duplicates(&delivered) {
        return Err("a native grant's delivered ids must be non-empty and unique".into());
    }
    Ok(Grant {
        corpus: corpus.to_owned(),
        scope,
        operations: Some(operations),
        identity: Some(Identity {
            instance: Some(required(start.execution.as_deref(), "execution")?.into()),
            participant: Some(required(Some(&start.actor), "participant")?.into()),
            runtime: Some(required(start.runtime.as_deref(), "runtime")?.into()),
            expectation: Some(required(start.caused_by.as_deref(), "expectation")?.into()),
            conversation: Some(required(start.conversation.as_deref(), "Conversation")?.into()),
            run: Some(start.id.clone()),
            persona: optional_text(field(detail, "persona"), "persona")?.map(str::to_owned),
            host: None,
        }),
        delivered: Some(delivered),
    })
}

/// Build a managed grant from the frozen selector itself. In particular, a saved Perspective is
/// synthesis and cannot be widened to an ordinary Magnet scope by a caller-shaped grant.
pub fn managed_from_start(
    corpus: &str,
    start: &ActRecord,
    frozen: &Py,
    delivered: Vec<String>,
) -> Result<Grant, String> {
    let fields = object(Some(frozen), "managed context")?;
    let magnet = text(field(fields, "magnet"), "managed context.magnet")?;
    let selector = object(field(fields, "selector"), "managed context.selector")?;
    let synthesis = !matches!(field(selector, "perspective"), None | Some(Py::None));
    from_start(
        corpus,
        start,
        Scope::Magnet {
            id: magnet,
            synthesis,
        },
        delivered,
    )
}

/// An opaque token reserved for one execution but not yet accepted by the worker door.
#[derive(Clone)]
pub struct Prepared {
    inner: Arc<PreparedInner>,
}

struct PreparedInner {
    table: NativeGrants,
    key: String,
    execution: String,
    token: String,
    /// Outlives this handle ([`Prepared::keep`]): a session's grant, retired by its end.
    kept: std::sync::atomic::AtomicBool,
}

/// A currently active grant retained through one worker request.
pub struct Granted {
    pub grant: Grant,
    entry: Arc<Entry>,
}

/// The tail hold. Revocation marks the entry inactive before a new hold can be obtained; a hold
/// already obtained lives until the whole response is accepted or the connection is aborted.
pub struct Hold {
    entry: Arc<Entry>,
}

impl NativeGrants {
    /// Reserve an OS-random token. The token cannot authorize anything until [`Prepared::activate`].
    pub fn prepare(&self, grant: Grant) -> Result<Prepared, String> {
        let token = crate::session_grant::token()
            .map_err(|error| format!("could not mint a native run grant: {error}"))?;
        self.prepare_with(grant, token)
    }

    /// Reserve a hand-started session's grant under the token its write job minted
    /// (`session_grant::World::token`), unusable until [`Prepared::activate`]. THE FRONT'S TABLE IS
    /// THE SESSION'S ONLY GRANT (M3): Python holds none, and is handed this one for each call it
    /// still answers, as a native run's is ([`NativeGrants::handover`]). Refused for anything but
    /// a `manual-session` grant, and for an execution this table already holds a grant for.
    pub fn prepare_session(&self, grant: Grant, token: String) -> Result<Prepared, String> {
        if grant.scope != SESSION_SCOPE {
            return Err("a session grant has the session scope".into());
        }
        if token.len() != 43 {
            return Err("a session grant's token is token_urlsafe(32)".into());
        }
        self.prepare_with(grant, token)
    }

    fn prepare_with(&self, grant: Grant, token: String) -> Result<Prepared, String> {
        let execution = grant
            .identity
            .as_ref()
            .and_then(|identity| identity.instance.as_deref())
            .filter(|execution| !execution.is_empty())
            .ok_or("a native grant needs its execution identity")?
            .to_owned();
        if grant.corpus.is_empty() || grant.scope.is_empty() {
            return Err("a native grant needs its corpus and scope".into());
        }
        let key = key_of(&token);
        let entry = Arc::new(Entry {
            delivered: Mutex::new(grant.delivered.clone()),
            grant,
            live: Mutex::new(Live::default()),
        });
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.by_execution.contains_key(&execution) {
            return Err(format!("execution {execution} already has a native grant"));
        }
        if state.by_key.insert(key.clone(), entry).is_some() {
            return Err("the OS repeated an opaque native grant token".into());
        }
        state.by_execution.insert(execution.clone(), key.clone());
        Ok(Prepared {
            inner: Arc::new(PreparedInner {
                table: self.clone(),
                key,
                execution,
                token,
                kept: std::sync::atomic::AtomicBool::new(false),
            }),
        })
    }

    /// Look up only an active grant. The presented token itself is never retained as a table key.
    pub fn serve(&self, key: &str) -> Option<Granted> {
        let entry = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_key
            .get(key)
            .cloned()?;
        let live = entry
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !live.active {
            return None;
        }
        drop(live);
        Some(Granted {
            grant: entry.current(),
            entry,
        })
    }

    /// The live grant `token` carries, as Python is handed it for one call it answers: the same
    /// identity, scope, operations and delivered sources, bound to the token's digest. `None` for
    /// a token no active run holds, and for a grant too large for one header line (Python then
    /// refuses the call, as it would without it). The Brain is not said: Python names its own.
    pub fn handover(&self, token: &str) -> Option<String> {
        let key = key_of(token);
        let granted = self.serve(&key)?;
        let grant = &granted.grant;
        let identity = grant.identity.as_ref()?;
        let text = |value: &Option<String>| Py::opt_str(value.as_deref());
        let texts = |values: &Option<Vec<String>>| {
            values.as_ref().map_or(Py::None, |values| {
                Py::List(values.iter().map(Py::str).collect())
            })
        };
        let said = mentis_record::pyjson::dict([
            ("key", Py::str(&key)),
            (
                "grant",
                mentis_record::pyjson::dict([
                    ("instance", text(&identity.instance)),
                    ("scope", Py::str(&grant.scope)),
                    ("operations", texts(&grant.operations)),
                    ("expectation", text(&identity.expectation)),
                    ("run", text(&identity.run)),
                    ("conversation", text(&identity.conversation)),
                    ("participant", text(&identity.participant)),
                    ("runtime", text(&identity.runtime)),
                    ("persona", text(&identity.persona)),
                    ("host", text(&identity.host)),
                    ("delivered", texts(&grant.delivered)),
                ]),
            ),
        ])
        .dumps();
        (said.len() <= HANDOVER_MOST && said.bytes().all(|b| (b' '..=b'~').contains(&b)))
            .then_some(said)
    }

    /// Whether this table holds a hand-started session's grant naming `execution`, live, being
    /// issued or being ended (`authority.session_held`): what decides whether that session's
    /// leases hold, and that no second grant is issued for it.
    pub fn session_held(&self, execution: &str) -> bool {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .by_execution
            .get(execution)
            .and_then(|key| state.by_key.get(key))
            .is_some_and(|entry| entry.grant.scope == SESSION_SCOPE)
    }

    /// What Python is told of the sessions this table holds, beside a forwarded call that may ask
    /// `authority.session_held` ([`SESSIONS_HELD_HEADER`]): their executions as a sorted JSON
    /// list, `None` when it holds none, and `true` (every execution held) when the list would not
    /// fit one header line. Failing toward "held" keeps a lease a little longer and refuses a
    /// second grant; failing toward "not held" could issue a second grant for a held session.
    pub fn sessions_said(&self) -> Option<String> {
        let mut held: Vec<String> = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state
                .by_key
                .values()
                .filter(|entry| entry.grant.scope == SESSION_SCOPE)
                .filter_map(|entry| entry.grant.identity.as_ref()?.instance.clone())
                .collect()
        };
        if held.is_empty() {
            return None;
        }
        held.sort();
        let said = Value::from(held).to_string();
        Some(
            if said.len() <= HANDOVER_MOST && said.bytes().all(|b| (b' '..=b'~').contains(&b)) {
                said
            } else {
                "true".to_owned()
            },
        )
    }

    /// Begin ending the live session grant `key` names (`authority.end_session`): no call is
    /// admitted under it from here on, and the grant it was is returned for the end's write job.
    /// `None` for a key that is no live session grant here. [`NativeGrants::ended`] retires it once
    /// the end is recorded; [`NativeGrants::not_ended`] makes it live again if it could not be.
    pub fn ending_session(&self, key: &str) -> Option<Grant> {
        let entry = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_key
            .get(key)
            .cloned()?;
        if entry.grant.scope != SESSION_SCOPE {
            return None;
        }
        let mut live = entry
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !live.active {
            return None;
        }
        live.active = false;
        Some(entry.current())
    }

    /// The session's end is recorded: its grant goes.
    pub fn ended(&self, key: &str) {
        let execution = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_key
            .get(key)
            .and_then(|entry| entry.grant.identity.as_ref()?.instance.clone());
        if let Some(execution) = execution {
            self.remove(key, &execution);
        }
    }

    /// The session's end could not be recorded (a busy writer): its grant is live again, so the
    /// session can ask to end once more and nothing it holds was given up unrecorded.
    pub fn not_ended(&self, key: &str) {
        let entry = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_key
            .get(key)
            .cloned();
        if let Some(entry) = entry {
            entry
                .live
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .active = true;
        }
    }

    fn remove(&self, key: &str, execution: &str) {
        let entry = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = state.by_key.remove(key);
            if state
                .by_execution
                .get(execution)
                .is_some_and(|held| held == key)
            {
                state.by_execution.remove(execution);
            }
            entry
        };
        if let Some(entry) = entry {
            entry
                .live
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .active = false;
        }
    }
}

/// Where a run's delivered sources are committed to its grant once its prompt-sent receipt is
/// written (A-1). It holds no grant alive: a grant already retired takes no commit.
#[derive(Clone)]
pub struct Delivery {
    table: NativeGrants,
    key: String,
}

impl Delivery {
    /// Replace the grant's delivered sources with `delivered`, the composition whose receipt was
    /// written. False when the grant is no longer held (the run ended first), or `delivered` is
    /// not a valid set; the grant is then left as it was.
    pub fn commit(&self, delivered: Vec<String>) -> bool {
        if delivered.iter().any(String::is_empty) || has_duplicates(&delivered) {
            return false;
        }
        let entry = self
            .table
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_key
            .get(&self.key)
            .cloned();
        let Some(entry) = entry else {
            return false;
        };
        *entry
            .delivered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(delivered);
        true
    }
}

impl Prepared {
    /// Where this grant's delivered sources are committed after the send ([`Delivery`]).
    pub fn delivery(&self) -> Delivery {
        Delivery {
            table: self.inner.table.clone(),
            key: self.inner.key.clone(),
        }
    }

    pub fn token(&self) -> &str {
        &self.inner.token
    }

    pub fn key(&self) -> &str {
        &self.inner.key
    }

    /// The one Rust MCP bridge this run gives MARS. The opaque token appears only in the child
    /// process argument; the execution key carries only its digest, as Python's `run_identity`.
    pub fn mcp_server(
        &self,
        bridge: &str,
        record: &str,
        via: &str,
        project: Option<&str>,
    ) -> Result<Value, String> {
        if bridge.is_empty() || record.is_empty() || via.is_empty() {
            return Err("a native MCP bridge needs its executable, record and server".into());
        }
        let entry = self
            .inner
            .table
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_key
            .get(&self.inner.key)
            .cloned()
            .ok_or("the prepared native grant was retired")?;
        let mut args = vec![
            "--record".to_owned(),
            record.to_owned(),
            "--via".to_owned(),
            via.to_owned(),
            "--capability".to_owned(),
            self.inner.token.clone(),
        ];
        let permits = mentis_ops::rules::permitted::permitted(
            Some(&entry.grant.scope),
            entry.grant.operations.as_deref(),
        );
        if !permits.is_empty() {
            args.extend(["--permits".into(), permits.join(",")]);
        }
        if let Some(project) = project.filter(|project| !project.is_empty()) {
            args.extend(["--project".into(), project.into()]);
        }
        args.extend([
            "--execution".into(),
            format!("{}:{}", self.inner.execution, &self.inner.key[..16]),
        ]);
        Ok(json!({"name": "mentis", "command": bridge, "args": args, "env": []}))
    }

    /// Compose the bridge and the record-adjacent owner MCP policy as one session input. An
    /// unreadable policy fails closed for user servers exactly as Python's `mcp_policy.statement`.
    pub fn mcp(
        &self,
        bridge: &str,
        record: &str,
        via: &str,
        project: Option<&str>,
    ) -> Result<RunMcp, String> {
        Ok(RunMcp {
            servers: vec![self.mcp_server(bridge, record, via, project)?],
            statement: mcp_statement(record, via, &self.inner.execution),
        })
    }

    /// Make this exact prepared grant current. A second activation is refused.
    pub fn activate(&self) -> Result<(), String> {
        let entry = self
            .inner
            .table
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_key
            .get(&self.inner.key)
            .cloned()
            .ok_or("the prepared native grant was retired")?;
        let mut live = entry
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if live.active {
            return Err("the prepared native grant is already active".into());
        }
        live.active = true;
        Ok(())
    }

    /// Let the grant outlive this handle. A run's grant ends when the run's handle goes; a
    /// hand-started session has no such handle, and its grant ends with the session
    /// ([`NativeGrants::ending_session`], [`NativeGrants::ended`]) or this process.
    pub fn keep(&self) {
        self.inner
            .kept
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Retire the grant. Existing tail holds remain valid; no later request can acquire one.
    pub fn revoke(&self) {
        self.inner
            .table
            .remove(&self.inner.key, &self.inner.execution);
    }
}

/// Python `mentis.execution.mcp_policy.statement`, including its fail-closed file handling.
pub fn mcp_statement(record: &str, server: &str, execution: &str) -> Value {
    let (user, servers, unreadable) = read_mcp_policy(record);
    let mut intended = serde_json::Map::new();
    if !record.is_empty() {
        intended.insert("brain".into(), Value::String(record.into()));
    }
    if !server.is_empty() {
        intended.insert("server".into(), Value::String(server.into()));
    }
    if !execution.is_empty() {
        intended.insert("execution".into(), Value::String(execution.into()));
    }
    let mut out = serde_json::Map::from_iter([
        ("user".into(), user),
        ("intended".into(), Value::Object(intended)),
        (
            "mentis_servers".into(),
            Value::Array(servers.into_iter().map(Value::String).collect()),
        ),
    ]);
    if let Some(why) = unreadable {
        out.insert("policy_unreadable".into(), Value::String(why));
    }
    Value::Object(out)
}

fn read_mcp_policy(record: &str) -> (Value, Vec<String>, Option<String>) {
    let defaults = || {
        DEFAULT_MENTIS_SERVERS
            .iter()
            .map(|server| (*server).to_owned())
            .collect::<Vec<_>>()
    };
    let path = Path::new(record).join(MCP_POLICY_FILE);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (json!({"default": "allow"}), defaults(), None);
        }
        Err(error) => {
            let kind = if path.is_dir() {
                "IsADirectoryError"
            } else if error.kind() == std::io::ErrorKind::PermissionDenied {
                "PermissionError"
            } else {
                "OSError"
            };
            return closed_mcp_policy(
                defaults(),
                format!("mcp-policy.json could not be read ({kind})"),
            );
        }
    };
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(_) => {
            return closed_mcp_policy(
                defaults(),
                "mcp-policy.json could not be read (UnicodeDecodeError)".into(),
            );
        }
    };
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => {
            return closed_mcp_policy(
                defaults(),
                "mcp-policy.json could not be read (JSONDecodeError)".into(),
            );
        }
    };
    match parse_mcp_policy(&value, defaults()) {
        Ok((user, servers)) => (user, servers, None),
        Err(detail) => {
            let why = format!("mcp-policy.json is not an MCP policy: {detail}");
            closed_mcp_policy(defaults(), why)
        }
    }
}

fn closed_mcp_policy(defaults: Vec<String>, why: String) -> (Value, Vec<String>, Option<String>) {
    (json!({"default": "deny"}), defaults, Some(why))
}

fn parse_mcp_policy(
    value: &Value,
    mut servers: Vec<String>,
) -> Result<(Value, Vec<String>), String> {
    let root = value
        .as_object()
        .ok_or_else(|| format!("it is not {MCP_POLICY_FORMAT} version {MCP_POLICY_VERSION}"))?;
    let version_is_one = root.get("version").is_some_and(|version| match version {
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() == Some(MCP_POLICY_VERSION as f64),
        _ => false,
    });
    if root.get("format").and_then(Value::as_str) != Some(MCP_POLICY_FORMAT) || !version_is_one {
        return Err(format!(
            "it is not {MCP_POLICY_FORMAT} version {MCP_POLICY_VERSION}"
        ));
    }
    let unknown = root
        .keys()
        .filter(|key| {
            !matches!(
                key.as_str(),
                "format" | "version" | "user_servers" | "mentis_servers"
            )
        })
        .map(|key| format!("'{key}'"))
        .collect::<Vec<_>>();
    if !unknown.is_empty() {
        return Err(format!("unknown keys [{}]", unknown.join(", ")));
    }
    let user = match root.get("user_servers") {
        None | Some(Value::Null) => serde_json::Map::new(),
        Some(Value::Object(user)) => user.clone(),
        Some(_) => {
            return Err("user_servers must be an object of default/allow/deny/other_brains".into());
        }
    };
    for key in user.keys() {
        if !matches!(key.as_str(), "default" | "allow" | "deny" | "other_brains") {
            return Err("user_servers must be an object of default/allow/deny/other_brains".into());
        }
    }
    let mode = user
        .get("default")
        .and_then(Value::as_str)
        .unwrap_or("allow");
    if !matches!(mode, "allow" | "deny") {
        return Err("user_servers.default must be \"allow\" or \"deny\"".into());
    }
    let mut parsed_user =
        serde_json::Map::from_iter([("default".into(), Value::String(mode.into()))]);
    for key in ["allow", "deny", "other_brains"] {
        let names = string_list(user.get(key), &format!("user_servers.{key}"))?;
        if !names.is_empty() {
            parsed_user.insert(
                key.into(),
                Value::Array(names.into_iter().map(Value::String).collect()),
            );
        }
    }
    for server in string_list(root.get("mentis_servers"), "mentis_servers")? {
        if !servers.contains(&server) {
            servers.push(server);
        }
    }
    Ok((Value::Object(parsed_user), servers))
}

fn string_list(value: Option<&Value>, name: &str) -> Result<Vec<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{name} must be a list of names"))
            })
            .collect(),
        Some(_) => Err(format!("{name} must be a list of names")),
    }
}

impl Drop for PreparedInner {
    fn drop(&mut self) {
        if !self.kept.load(std::sync::atomic::Ordering::SeqCst) {
            self.table.remove(&self.key, &self.execution);
        }
    }
}

impl Barrier for Granted {
    type Hold = Hold;

    fn check(&self) -> Result<Hold, Refused> {
        let mut live = self
            .entry
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !live.active {
            return Err(Refused::Forward("native grant retired"));
        }
        live.holds += 1;
        Ok(Hold {
            entry: Arc::clone(&self.entry),
        })
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut live = self
            .entry
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        live.holds = live.holds.saturating_sub(1);
    }
}

pub(crate) fn key_of(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn object<'a>(value: Option<&'a Py>, name: &str) -> Result<&'a [(String, Py)], String> {
    match value {
        Some(Py::Dict(fields)) => Ok(fields),
        _ => Err(format!("{name} must be an object")),
    }
}

fn field<'a>(fields: &'a [(String, Py)], name: &str) -> Option<&'a Py> {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn text<'a>(value: Option<&'a Py>, name: &str) -> Result<&'a str, String> {
    match value {
        Some(Py::Str(value)) if !value.is_empty() => Ok(value),
        _ => Err(format!("{name} must be non-empty text")),
    }
}

fn optional_text<'a>(value: Option<&'a Py>, name: &str) -> Result<Option<&'a str>, String> {
    match value {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(value)) if !value.is_empty() => Ok(Some(value)),
        _ => Err(format!("{name} must be non-empty text when present")),
    }
}

fn strings(value: Option<&Py>, name: &str) -> Result<Vec<String>, String> {
    match value {
        Some(Py::List(values)) => values
            .iter()
            .map(|value| match value {
                Py::Str(value) => Ok(value.clone()),
                _ => Err(format!("{name} must contain only text")),
            })
            .collect(),
        _ => Err(format!("{name} must be a list")),
    }
}

fn has_duplicates(values: &[String]) -> bool {
    let mut seen = std::collections::HashSet::new();
    values.iter().any(|value| !seen.insert(value))
}

fn required<'a>(value: Option<&'a str>, name: &str) -> Result<&'a str, String> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("a native grant needs its {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(execution: &str) -> Grant {
        Grant {
            corpus: "brain".into(),
            scope: "worker".into(),
            operations: Some(vec!["respond".into()]),
            identity: Some(Identity {
                instance: Some(execution.into()),
                participant: Some("ent-participant".into()),
                runtime: Some("codex".into()),
                expectation: Some("opr-request".into()),
                conversation: Some("ent-conversation".into()),
                run: Some("opr-run".into()),
                persona: None,
                host: None,
            }),
            delivered: Some(vec!["ent-governance".into()]),
        }
    }

    /// What Python is handed is the grant as held, only while the run holds it.
    #[test]
    fn a_grant_is_handed_over_as_held_and_only_while_it_is_live() {
        let table = NativeGrants::default();
        let prepared = table.prepare(grant("execution-handed")).unwrap();
        let token = prepared.inner.token.clone();
        assert_eq!(table.handover(&token), None, "not before it is activated");
        prepared.activate().unwrap();
        let said = table.handover(&token).expect("a live grant");
        let said: Value = serde_json::from_str(&said).unwrap();
        assert_eq!(said["key"], key_of(&token));
        assert_eq!(
            said["grant"],
            json!({"instance": "execution-handed", "scope": "worker", "operations": ["respond"],
                "expectation": "opr-request", "run": "opr-run",
                "conversation": "ent-conversation", "participant": "ent-participant",
                "runtime": "codex", "persona": null, "host": null,
                "delivered": ["ent-governance"]})
        );
        assert_eq!(table.handover("another-token"), None);
        prepared.revoke();
        assert_eq!(table.handover(&token), None, "not after the run's end");
    }

    fn start() -> ActRecord {
        ActRecord {
            id: "opr-run".into(),
            actor: "ent-participant".into(),
            act: "execution-started".into(),
            conversation: Some("ent-conversation".into()),
            execution: Some("execution-a".into()),
            runtime: Some("codex".into()),
            caused_by: Some("opr-request".into()),
            detail: Some(Py::Dict(vec![(
                "authority".into(),
                Py::Dict(vec![
                    ("scope".into(), Py::str("organising")),
                    ("organising".into(), Py::List(vec![Py::str("respond")])),
                ]),
            )])),
            ..ActRecord::default()
        }
    }

    #[test]
    fn grant_identity_and_operations_come_only_from_the_decided_start() {
        let ordinary = from_start(
            "brain",
            &start(),
            Scope::Recorded,
            vec!["ent-governance".into()],
        )
        .unwrap();
        let mut expected = grant("execution-a");
        expected.scope = "organising".into();
        assert_eq!(ordinary, expected);
        let managed = from_start(
            "brain",
            &start(),
            Scope::Magnet {
                id: "mag-123",
                synthesis: true,
            },
            Vec::new(),
        )
        .unwrap();
        assert_eq!(managed.scope, "magnet-synthesis:mag-123");
        assert_eq!(managed.operations, Some(vec!["respond".into()]));

        let mut malformed = start();
        malformed.execution = None;
        assert!(from_start("brain", &malformed, Scope::Recorded, Vec::new()).is_err());
        assert!(
            from_start(
                "brain",
                &start(),
                Scope::Magnet {
                    id: "bad id",
                    synthesis: false,
                },
                Vec::new()
            )
            .is_err()
        );
    }

    #[test]
    fn prepared_grant_is_the_native_bridge_capability_and_only_its_digest_is_identity() {
        let table = NativeGrants::default();
        let prepared = table.prepare(grant("execution-a")).unwrap();
        let server = prepared
            .mcp_server(
                "/release/bin/mentis-mcp",
                "C:/Brain",
                "http://127.0.0.1:8760",
                Some("C:/Work"),
            )
            .unwrap();
        let args = server.get("args").and_then(Value::as_array).unwrap();
        assert_eq!(server.get("name").and_then(Value::as_str), Some("mentis"));
        assert_eq!(args[5].as_str(), Some(prepared.token()));
        assert!(
            args[7]
                .as_str()
                .unwrap()
                .split(',')
                .any(|op| op == "orient")
        );
        let identity = format!("execution-a:{}", &prepared.key()[..16]);
        assert_eq!(args[11].as_str(), Some(identity.as_str()));
        assert!(!server.to_string().contains(&prepared.key()[16..]));

        let composed = prepared
            .mcp(
                "/release/bin/mentis-mcp",
                "C:/Brain",
                "http://127.0.0.1:8760",
                Some("C:/Work"),
            )
            .unwrap();
        assert_eq!(composed.servers, [server]);
        assert_eq!(
            composed.statement["intended"],
            json!({
                "brain": "C:/Brain",
                "server": "http://127.0.0.1:8760",
                "execution": "execution-a"
            })
        );
    }

    #[test]
    fn prepared_is_inert_active_is_served_and_drop_retires() {
        let table = NativeGrants::default();
        let prepared = table.prepare(grant("execution-a")).unwrap();
        let key = prepared.key().to_owned();
        assert!(table.serve(prepared.key()).is_none());
        prepared.activate().unwrap();
        let served = table.serve(prepared.key()).unwrap();
        assert_eq!(served.grant, grant("execution-a"));
        drop(prepared);
        assert!(table.serve(&key).is_none());
        assert!(matches!(
            served.check(),
            Err(Refused::Forward("native grant retired"))
        ));
    }

    /// CR2-2 (A-1): a grant prepared before the send holds what it held before; the composition's
    /// sources are committed to it only through its `Delivery`, which keeps no grant alive and
    /// commits nothing to a grant already retired, nor an invalid set.
    #[test]
    fn delivered_is_committed_after_the_send_and_never_to_a_retired_grant() {
        let table = NativeGrants::default();
        let prepared = table
            .prepare(Grant {
                delivered: Some(vec![]),
                ..grant("execution-a")
            })
            .unwrap();
        prepared.activate().unwrap();
        let key = prepared.key().to_owned();
        let delivery = prepared.delivery();
        assert_eq!(table.serve(&key).unwrap().grant.delivered, Some(vec![]));
        assert!(!delivery.commit(vec!["ent-a".into(), "ent-a".into()]));
        assert!(!delivery.commit(vec![String::new()]));
        assert_eq!(table.serve(&key).unwrap().grant.delivered, Some(vec![]));
        assert!(delivery.commit(vec!["ent-governance".into()]));
        assert_eq!(table.serve(&key).unwrap().grant, grant("execution-a"));
        let handed: Value =
            serde_json::from_str(&table.handover(prepared.token()).unwrap()).unwrap();
        assert_eq!(handed["grant"]["delivered"], json!(["ent-governance"]));
        drop(prepared);
        assert!(table.serve(&key).is_none(), "the Delivery keeps no grant alive");
        assert!(!delivery.commit(vec!["ent-later".into()]));
    }

    #[test]
    fn one_execution_has_one_live_or_prepared_grant() {
        let table = NativeGrants::default();
        let first = table.prepare(grant("execution-a")).unwrap();
        assert!(matches!(
            table.prepare(grant("execution-a")),
            Err(error) if error.contains("already")
        ));
        drop(first);
        assert!(table.prepare(grant("execution-a")).is_ok());
    }

    #[test]
    fn a_tail_hold_survives_retirement_but_no_new_hold_starts() {
        let table = NativeGrants::default();
        let prepared = table.prepare(grant("execution-a")).unwrap();
        let key = prepared.key().to_owned();
        prepared.activate().unwrap();
        let served = table.serve(&key).unwrap();
        let hold = served.check().unwrap();
        prepared.revoke();
        assert!(table.serve(&key).is_none());
        assert!(served.check().is_err());
        drop(hold);
    }

    /// A hand-started session's grant: reserved under its job's token, live once activated, said
    /// to Python as held, handed over in exactly `authority._session_shape`, and ended in two steps
    /// that can be undone if the end isn't recorded.
    #[test]
    fn a_session_grant_is_held_here_from_issue_to_end() {
        let table = NativeGrants::default();
        assert_eq!(table.sessions_said(), None);
        let token = crate::session_grant::token().unwrap();
        let session = session_grant("brain", "exe-s", "ent-p", "claude", "devbox");
        assert!(
            table.prepare_session(grant("exe-w"), token.clone()).is_err(),
            "only the session scope"
        );
        assert!(table.prepare_session(session.clone(), "short".into()).is_err());
        let prepared = table.prepare_session(session.clone(), token.clone()).unwrap();
        assert!(table.session_held("exe-s"), "held while it is issued");
        assert!(
            table
                .prepare_session(session.clone(), crate::session_grant::token().unwrap())
                .is_err(),
            "never a second grant for the execution"
        );
        let key = key_of(&token);
        assert!(table.serve(&key).is_none(), "nothing admitted before it commits");
        prepared.activate().unwrap();
        prepared.keep();
        drop(prepared);
        assert!(table.serve(&key).is_some(), "a kept grant outlives its handle");
        assert_eq!(table.sessions_said().as_deref(), Some(r#"["exe-s"]"#));
        let said: Value = serde_json::from_str(&table.handover(&token).unwrap()).unwrap();
        assert_eq!(
            said["grant"],
            json!({"instance": "exe-s", "scope": "manual-session",
                   "operations": ["open_topic", "open_conversation", "summon_participant",
                                  "propose_material", "respond", "write_source", "coordinate"],
                   "expectation": null, "run": null, "conversation": null,
                   "participant": "ent-p", "runtime": "claude", "persona": null,
                   "host": "devbox", "delivered": []})
        );
        // A run's grant is never ended as a session's.
        let run = table.prepare(grant("exe-w")).unwrap();
        run.activate().unwrap();
        assert!(table.ending_session(run.key()).is_none());
        assert!(!table.session_held("exe-w"));
        // Ending: no call admitted meanwhile; undone if not recorded; then gone.
        assert_eq!(table.ending_session(&key), Some(session));
        assert!(table.serve(&key).is_none());
        assert!(table.ending_session(&key).is_none(), "one end at a time");
        table.not_ended(&key);
        assert!(table.serve(&key).is_some(), "live again");
        assert!(table.ending_session(&key).is_some());
        table.ended(&key);
        assert!(table.serve(&key).is_none());
        assert!(!table.session_held("exe-s"));
        assert_eq!(table.sessions_said(), None);
        assert!(table.handover(&token).is_none());
    }

    /// Too many sessions to say on one line are said as all of them held.
    #[test]
    fn sessions_too_many_to_say_are_said_as_all_held() {
        let table = NativeGrants::default();
        for n in 0..1700 {
            let execution = format!("{n:036}");
            let prepared = table
                .prepare_session(
                    session_grant("brain", &execution, "ent-p", "codex", "h"),
                    crate::session_grant::token().unwrap(),
                )
                .unwrap();
            prepared.activate().unwrap();
            prepared.keep();
        }
        assert_eq!(table.sessions_said().as_deref(), Some("true"));
    }
}
