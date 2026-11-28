//! Live run state, held in the front (M1, `C:\Work\evidence\rust-first-2026-11-28\MIGRATION-PLAN.md`).
//!
//! Two halves, kept apart:
//!
//! - **What MARS reports**, observed here directly from the ACP traffic the front relays: which
//!   instances have a session open (`running`), each session's latest event (`last_event`) and
//!   what it is doing now (`activity`, `activity_at`). These are ported from Python's
//!   `MarsExecution.running`, `service._event_words` and `core.run_feed.RunFeed`, and are the
//!   high-volume half: every session update lands here, never in Python's snapshot.
//! - **What the dispatcher decided**, told by Python over the same relay connection as one
//!   `_mentis/live` notification whenever it changes (`mentis.execution.live_changed`): the runs it
//!   opened and their dispatch marks, its instance handles, and the live executions
//!   (`active_executions`). **Interim until M4**, when dispatch moves here and this half is written
//!   by Rust's own dispatcher.
//!
//! Nothing here is authority or a write decision. It feeds the pulse's live half and the
//! [`Overlay`](mentis_ops::overlay::Overlay) that Rust's reads join to the record.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_ops::overlay::{ActiveExecution, RunObservation, RunObservations};
use mentis_ops::pyjson::Py;
use mentis_ops::stored::Stored;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Entries one session's feed keeps, as `run_feed.KEPT`. Only what `activity` needs is held.
const KEPT: usize = 300;
/// Closed sessions kept for their run's observation after the session ends.
const CLOSED_KEPT: usize = 64;
/// `RunFeed._now`'s bound on an activity line, in characters.
const ACTIVITY_MOST: usize = 120;

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

/// One entry of a feed, as far as `activity` reads it.
#[derive(Clone, Debug)]
struct Entry {
    id: String,
    kind: &'static str,
    title: Option<String>,
    status: Option<String>,
    /// A tool call that starts a runtime-native worker, and the worker's report event.
    worker_event: Option<String>,
    worker_agent: Option<String>,
}

/// `RunFeed`, holding what its `activity` and `activity_at` are decided from.
#[derive(Debug, Default)]
struct Feed {
    entries: Vec<Entry>,
    n: u64,
    last_text: Option<String>,
    activity: Option<String>,
    activity_at: Option<f64>,
}

impl Feed {
    fn put(&mut self, entry: Entry) {
        self.entries.retain(|held| held.id != entry.id);
        self.entries.push(entry);
        if self.entries.len() > KEPT {
            let over = self.entries.len() - KEPT;
            self.entries.drain(..over);
        }
    }

    fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    fn fresh(&mut self, prefix: &str) -> String {
        self.n += 1;
        format!("{prefix}-{}", self.n)
    }

    fn tool_running(&self) -> Option<&Entry> {
        self.entries.iter().rev().find(|entry| {
            entry.kind == "tool" && matches!(entry.status.as_deref(), Some("pending" | "in_progress"))
        })
    }

    /// `RunFeed._now`.
    fn now_doing(&mut self, words: &str, at: f64, over_tool: bool) {
        if !over_tool && self.tool_running().is_some() {
            return;
        }
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        let line = if words.chars().count() <= ACTIVITY_MOST {
            words
        } else {
            let mut cut: String = words.chars().take(ACTIVITY_MOST - 1).collect();
            cut.push('…');
            cut
        };
        self.activity = Some(line);
        self.activity_at = Some(at);
    }

    /// `RunFeed._text`.
    fn text(&mut self, which: &'static str, at: f64) {
        let continues = self
            .last_text
            .as_deref()
            .and_then(|id| self.get(id))
            .filter(|last| last.kind == which)
            .cloned();
        match continues {
            Some(last) => self.put(last),
            None => {
                let id = self.fresh(which);
                self.put(Entry {
                    id: id.clone(),
                    kind: which,
                    title: None,
                    status: None,
                    worker_event: None,
                    worker_agent: None,
                });
                self.last_text = Some(id);
            }
        }
        let quiet = match self.activity.as_deref() {
            None | Some("") | Some("Writing" | "Thinking") => true,
            Some(_) => self.tool_running().is_none(),
        };
        if quiet {
            self.now_doing(if which == "message" { "Writing" } else { "Thinking" }, at, true);
        }
    }

    /// `RunFeed._tool`, with `MarsExecution._record_tool`'s reading of a native worker's start and
    /// end folded in, since that is where the status the feed sees is decided.
    fn tool(&mut self, data: &Value, at: f64) -> ToolSaid {
        let text = |key: &str| data.get(key).and_then(Value::as_str).map(str::to_owned);
        let tid = text("toolCallId")
            .or_else(|| text("tool_call_id"))
            .unwrap_or_else(|| self.fresh("t"));
        let id = format!("tool-{tid}");
        let mut entry = self.get(&id).cloned().unwrap_or(Entry {
            id: id.clone(),
            kind: "tool",
            title: None,
            status: None,
            worker_event: None,
            worker_agent: None,
        });
        if let Some(title) = text("title") {
            entry.title = Some(title);
        }
        if let Some(status) = text("status") {
            entry.status = Some(status);
        }
        let worker = data
            .get("_meta")
            .and_then(|meta| meta.get("mars/tool"))
            .and_then(|tool| tool.get("worker"))
            .filter(|worker| worker.is_object());
        if let Some(worker) = worker {
            if let Some(event) = worker.get("event").and_then(Value::as_str) {
                entry.worker_event = Some(event.to_owned());
            }
            if let Some(agent) = worker.get("agent_id").and_then(Value::as_str) {
                entry.worker_agent = Some(agent.to_owned());
            }
        }
        let mut said = ToolSaid {
            status: entry.status.clone(),
        };
        match entry.worker_event.as_deref() {
            Some("completed") => {
                let start = self.entries.iter().position(|held| {
                    held.id != id
                        && held.worker_event.as_deref() == Some("started")
                        && held.worker_agent.is_some()
                        && held.worker_agent == entry.worker_agent
                });
                if let Some(at_start) = start {
                    let mut ended = self.entries[at_start].clone();
                    ended.status = Some("completed".into());
                    ended.worker_event = Some("done".into());
                    self.put(ended);
                    entry.worker_event = None;
                }
            }
            Some("started" | "launched") if entry.status.as_deref() != Some("failed") => {
                entry.status = Some("in_progress".into());
                said.status = entry.status.clone();
            }
            _ => {}
        }
        let title = entry.title.clone();
        let status = entry.status.clone();
        self.put(entry);
        // Python's truthiness: an empty title says nothing, and `None == None` is a match.
        if matches!(status.as_deref(), None | Some("pending" | "in_progress"))
            && let Some(title) = title.as_deref().filter(|title| !title.is_empty())
        {
            self.now_doing(title, at, true);
        } else if self.activity == title
            && let Some(running) = self
                .tool_running()
                .and_then(|entry| entry.title.clone())
                .filter(|title| !title.is_empty())
        {
            self.now_doing(&running, at, true);
        }
        said
    }

    fn plan(&mut self, data: &Value, at: f64) {
        self.last_text = None;
        self.put(Entry {
            id: "plan".into(),
            kind: "plan",
            title: None,
            status: None,
            worker_event: None,
            worker_agent: None,
        });
        let step = data
            .get("entries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|entry| {
                entry.get("status").and_then(Value::as_str) == Some("in_progress")
                    && entry
                        .get("content")
                        .and_then(Value::as_str)
                        .is_some_and(|content| !content.is_empty())
            })
            .and_then(|entry| entry.get("content").and_then(Value::as_str))
            .map(str::to_owned);
        if let Some(step) = step {
            self.now_doing(&step, at, false);
        }
    }

    fn keyed(&mut self, id: &str, kind: &'static str) {
        self.put(Entry {
            id: id.into(),
            kind,
            title: None,
            status: None,
            worker_event: None,
            worker_agent: None,
        });
    }
}

/// What a tool event said, after the worker reading, for `_event_words`.
struct ToolSaid {
    status: Option<String>,
}

/// One ACP session the front relays.
#[derive(Debug)]
struct Session {
    instance: String,
    /// The dispatcher's run it carries, once known.
    run: Option<String>,
    open: bool,
    /// In the order sessions opened, so a run's latest session is found.
    order: u64,
    feed: Feed,
    /// `{"kind", "at", "what"}`, as `service.on_event` writes `last_event`.
    last_event: Option<(String, f64, String)>,
}

/// One run as Python's dispatcher holds it (`MentisService._runs`), with only its dispatch marks.
#[derive(Clone, Debug, Deserialize)]
struct DispatchRun {
    run: String,
    instance: String,
    opened_at: f64,
    performing_since: Option<f64>,
    ended_at: Option<f64>,
    stop: Stored,
    outcome: Stored,
    /// Absent until the run has opened (`consent_applied`) or ended (`tooling`); a `null` sent is
    /// kept apart from one not sent.
    #[serde(default, deserialize_with = "present")]
    consent_applied: Option<Stored>,
    #[serde(default, deserialize_with = "present")]
    tooling: Option<Stored>,
    #[serde(default)]
    permissions: Vec<Stored>,
}

fn present<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<Stored>, D::Error> {
    Stored::deserialize(from).map(Some)
}

/// What `_mentis/live` carries, in the text of one `json.dumps`.
#[derive(Clone, Debug, Default, Deserialize)]
struct Dispatch {
    /// `MentisService.live_now`: (instance, liveness).
    #[serde(default)]
    instances: Vec<(String, String)>,
    #[serde(default)]
    runs: Vec<DispatchRun>,
    /// `Conversations.active_execution_rows`.
    #[serde(default)]
    active: Vec<ActiveExecution>,
    /// `web.drain.peek`: the drain's public flag, or `null` when none stands. Absent when the
    /// dispatcher could not read it, which is not "not draining".
    #[serde(default, deserialize_with = "present")]
    draining: Option<Stored>,
    #[serde(default)]
    dispatches_held: Option<u64>,
}

#[derive(Debug, Default)]
struct Inner {
    /// The dispatcher's latest word, and which relay client said it.
    dispatch: Option<(u64, Dispatch)>,
    sessions: HashMap<String, Session>,
    /// Instances with a session asked for or open: what `MarsExecution.running` answers.
    running: HashMap<String, u32>,
    opened: u64,
    /// Moves whenever anything a reader could see moves.
    version: u64,
}

impl Inner {
    fn bind(&mut self) {
        let Some((_, dispatch)) = &self.dispatch else {
            return;
        };
        for session in self.sessions.values_mut().filter(|s| s.run.is_none()) {
            session.run = dispatch
                .runs
                .iter()
                .filter(|run| run.instance == session.instance && run.ended_at.is_none())
                .max_by(|a, b| a.opened_at.total_cmp(&b.opened_at))
                .map(|run| run.run.clone());
        }
    }

    fn latest_session_of(&self, run: &str) -> Option<&Session> {
        self.sessions
            .values()
            .filter(|session| session.run.as_deref() == Some(run))
            .max_by_key(|session| session.order)
    }

    fn running(&self, instance: &str) -> bool {
        self.running.get(instance).is_some_and(|count| *count > 0)
    }

    fn not_running(&mut self, instance: &str) {
        if let Some(count) = self.running.get_mut(instance) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.running.remove(instance);
            }
        }
    }

    fn prune(&mut self) {
        let wanted: Vec<String> = match &self.dispatch {
            Some((_, dispatch)) => dispatch.runs.iter().map(|run| run.run.clone()).collect(),
            None => Vec::new(),
        };
        let mut closed: Vec<(u64, String)> = self
            .sessions
            .iter()
            .filter(|(_, session)| !session.open)
            .filter(|(_, session)| session.run.as_ref().is_none_or(|run| !wanted.contains(run)))
            .map(|(id, session)| (session.order, id.clone()))
            .collect();
        if closed.len() > CLOSED_KEPT {
            closed.sort();
            for (_, id) in &closed[..closed.len() - CLOSED_KEPT] {
                self.sessions.remove(id);
            }
        }
    }

    fn event(&mut self, session: &str, kind: &str, what: String, at: f64) {
        if let Some(held) = self.sessions.get_mut(session) {
            held.last_event = Some((kind.to_owned(), at, what));
            self.version += 1;
        }
    }
}

/// The front's live run state. One per front, shared by the relay and every reader.
#[derive(Debug, Default)]
pub struct Runs {
    inner: Mutex<Inner>,
}

/// `_event_words`, for a session update.
fn event_words(kind: &str, data: &Value, status: Option<&str>) -> String {
    let text = |key: &str| {
        data.get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    match kind {
        "tool_call" | "tool_call_update" => {
            let named = text("title").or_else(|| text("kind")).unwrap_or("a tool");
            match status.filter(|status| !status.is_empty()) {
                Some(status) => format!("{kind}: {named} ({status})"),
                None => format!("{kind}: {named}"),
            }
        }
        "agent_message_chunk" => "the agent is writing".into(),
        other => other.into(),
    }
}

/// The live half of the pulse token: twelve hex digits of the SHA-256 of a stable JSON encoding.
/// **Not Python's `repr`** (`web._live_hash`): a pulse token is opaque and only ever compared with
/// one from the same server, so the encoding is the front's own and stable across builds.
pub fn live_hash(encoded: &str) -> String {
    let digest = Sha256::digest(encoded.as_bytes());
    let mut hex = String::with_capacity(12);
    for byte in &digest[..6] {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

impl Runs {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("no panic is held across this")
    }

    /// `_mentis/live` from relay client `client`: the dispatcher's whole state, replacing what it
    /// said before.
    pub fn dispatch(&self, client: u64, text: &str) -> Result<(), String> {
        let dispatch: Dispatch =
            serde_json::from_str(text).map_err(|error| format!("not a dispatch state: {error}"))?;
        let mut inner = self.lock();
        inner.dispatch = Some((client, dispatch));
        inner.bind();
        inner.prune();
        inner.version += 1;
        Ok(())
    }

    /// A relay client has gone: what it said of dispatch goes with it.
    pub fn client_gone(&self, client: u64) {
        let mut inner = self.lock();
        if inner.dispatch.as_ref().is_some_and(|(said, _)| *said == client) {
            inner.dispatch = None;
            inner.version += 1;
        }
    }

    /// `session/new` sent for `instance`.
    pub fn session_asked(&self, instance: &str) {
        let mut inner = self.lock();
        *inner.running.entry(instance.to_owned()).or_default() += 1;
        inner.version += 1;
    }

    /// `session/new` refused, or never answered because MARS went.
    pub fn session_refused(&self, instance: &str) {
        let mut inner = self.lock();
        inner.not_running(instance);
        inner.version += 1;
    }

    pub fn session_opened(&self, instance: &str, session: &str) {
        let mut inner = self.lock();
        inner.opened += 1;
        let order = inner.opened;
        inner.sessions.insert(
            session.to_owned(),
            Session {
                instance: instance.to_owned(),
                run: None,
                open: true,
                order,
                feed: Feed::default(),
                last_event: None,
            },
        );
        inner.bind();
        inner.version += 1;
    }

    /// `session/close` asked, or the session's client or MARS went.
    pub fn session_closed(&self, session: &str) {
        let mut inner = self.lock();
        let instance = match inner.sessions.get_mut(session) {
            Some(held) if held.open => {
                held.open = false;
                held.instance.clone()
            }
            _ => return,
        };
        inner.not_running(&instance);
        inner.prune();
        inner.version += 1;
    }

    /// One `session/update`'s `update`.
    pub fn update(&self, session: &str, update: &Value) {
        let at = now();
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("update")
            .to_owned();
        let mut inner = self.lock();
        let Some(held) = inner.sessions.get_mut(session) else {
            return;
        };
        let feed = &mut held.feed;
        let mut status = update
            .get("status")
            .and_then(Value::as_str)
            .map(str::to_owned);
        match kind.as_str() {
            "agent_message_chunk" => feed.text("message", at),
            "agent_thought_chunk" => feed.text("thought", at),
            "tool_call" | "tool_call_update" => {
                feed.last_text = None;
                let said = feed.tool(update, at);
                if update
                    .get("_meta")
                    .and_then(|meta| meta.get("mars/tool"))
                    .and_then(|tool| tool.get("worker"))
                    .and_then(|worker| worker.get("event"))
                    .and_then(Value::as_str)
                    .is_some_and(|event| matches!(event, "started" | "launched"))
                {
                    status = said.status;
                }
            }
            "plan" => feed.plan(update, at),
            "usage_update" => feed.keyed("usage", "usage"),
            _ => {}
        }
        let what = event_words(&kind, update, status.as_deref());
        inner.event(session, &kind, what, at);
    }

    /// The client answered a `session/request_permission`: Python's `permission` event.
    pub fn permission_answered(&self, session: &str) {
        let at = now();
        let mut inner = self.lock();
        if let Some(held) = inner.sessions.get_mut(session) {
            held.feed.last_text = None;
            let id = held.feed.fresh("permission");
            held.feed.keyed(&id, "permission");
        }
        inner.event(session, "permission", "permission".into(), at);
    }

    /// A `session/prompt` answer: its `mars/usage`, when MARS gave one, is Python's `turn_usage`
    /// event.
    pub fn turn_ended(&self, session: &str, result: &Value) {
        let usage = result
            .get("_meta")
            .and_then(|meta| meta.get("mars/usage"))
            .and_then(Value::as_object);
        let kept = usage.is_some_and(|usage| {
            ["tokens", "tokens_cover", "by_model", "cost", "context", "how"]
                .iter()
                .any(|key| usage.get(*key).is_some_and(|value| !value.is_null()))
        });
        if !kept {
            return;
        }
        let at = now();
        let mut inner = self.lock();
        if let Some(held) = inner.sessions.get_mut(session) {
            held.feed.keyed("turn-usage", "turn_usage");
        }
        inner.event(session, "turn_usage", "turn_usage".into(), at);
    }

    /// MARS has exited: no session of it is open, and nothing runs.
    pub fn mars_gone(&self) {
        let mut inner = self.lock();
        for session in inner.sessions.values_mut() {
            session.open = false;
        }
        inner.running.clear();
        inner.prune();
        inner.version += 1;
    }

    /// Instances with a session asked for or open, sorted.
    pub fn running(&self) -> Vec<String> {
        let inner = self.lock();
        let mut out: Vec<String> = inner.running.keys().cloned().collect();
        out.sort();
        out
    }

    /// `/api/working`'s `draining` and `dispatches_held`, as the dispatcher last told them
    /// (interim until M4, when the drain is the front's own). None when no dispatcher has said, or
    /// it could not read them: a reader then forwards rather than say "not draining".
    pub fn drain(&self) -> Option<(Stored, u64)> {
        let inner = self.lock();
        let (_, dispatch) = inner.dispatch.as_ref()?;
        Some((dispatch.draining.clone()?, dispatch.dispatches_held?))
    }

    /// Moves whenever anything here a reader could see does.
    pub fn version(&self) -> u64 {
        self.lock().version
    }

    /// `Conversations.active_execution_rows` and `MentisService.run_observations`, as the front holds
    /// them now, in Python's shapes and orders.
    pub fn observed(&self) -> (Arc<Vec<ActiveExecution>>, Arc<RunObservations>) {
        let mut inner = self.lock();
        inner.bind();
        let Some((_, dispatch)) = &inner.dispatch else {
            return (Arc::default(), Arc::default());
        };
        let rows = dispatch
            .runs
            .iter()
            .map(|run| {
                let session = inner.latest_session_of(&run.run);
                let last_event = session
                    .and_then(|session| session.last_event.as_ref())
                    .map_or_else(Stored::null, |(kind, at, what)| {
                        let event = Py::Dict(vec![
                            ("kind".into(), Py::str(kind.clone())),
                            ("at".into(), Py::Float(*at)),
                            ("what".into(), Py::str(what.clone())),
                        ]);
                        Stored::parse(&event.dumps()).expect("dumps makes JSON")
                    });
                RunObservation {
                    run: run.run.clone(),
                    instance: run.instance.clone(),
                    opened_at: run.opened_at,
                    performing_since: run.performing_since,
                    last_event,
                    ended_at: run.ended_at,
                    stop: run.stop.clone(),
                    outcome: run.outcome.clone(),
                    consent_applied: run.consent_applied.clone(),
                    tooling: run.tooling.clone(),
                    permission: run.permissions.first().cloned().unwrap_or_else(Stored::null),
                    permissions: run.permissions.clone(),
                    activity: session.and_then(|session| session.feed.activity.clone()),
                    activity_at: session.and_then(|session| session.feed.activity_at),
                    running: inner.running(&run.instance),
                }
            })
            .collect();
        (
            Arc::new(dispatch.active.clone()),
            Arc::new(RunObservations(rows)),
        )
    }

    /// The stable encoding the live hash is taken of: the instances, each run's marks (as
    /// `run_marks` lists them, sorted by run) and the live executions. Every one of them can change
    /// an answer a reader holds, so each moves the hash.
    pub fn encoded(&self) -> String {
        let (active, runs) = self.observed();
        let inner = self.lock();
        let instances: &[(String, String)] = match &inner.dispatch {
            Some((_, dispatch)) => &dispatch.instances,
            None => &[],
        };
        let mut instances = instances.to_vec();
        instances.sort();
        let mut marks: Vec<Value> = runs
            .0
            .iter()
            .map(|row| {
                let event_at = serde_json::from_str::<Value>(row.last_event.text())
                    .ok()
                    .and_then(|event| event.get("at").cloned())
                    .unwrap_or(Value::Null);
                serde_json::json!([
                    row.run,
                    row.performing_since,
                    event_at,
                    row.ended_at,
                    row.stop.truthy().unwrap_or(true),
                    row.permissions.len(),
                    row.activity,
                    row.running,
                ])
            })
            .collect();
        marks.sort_by(|a, b| a[0].as_str().cmp(&b[0].as_str()));
        serde_json::json!({
            "encoding": "mentis-live/1",
            "instances": instances,
            "runs": marks,
            "active": *active,
        })
        .to_string()
    }

    /// See [`live_hash`].
    pub fn hash(&self) -> String {
        live_hash(&self.encoded())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dispatch(run: &str, instance: &str, ended: Option<f64>) -> String {
        json!({
            "instances": [[instance, "busy"]],
            "runs": [{"run": run, "instance": instance, "opened_at": 10.5,
                      "performing_since": 11.0, "ended_at": ended, "stop": null,
                      "outcome": null, "permissions": []}],
            "active": [{"reference": "x-1", "participant": "ent-p", "conversation": "ent-c",
                        "runtime": "claude", "persona": null, "for_expectation": "ent-e"}],
        })
        .to_string()
    }

    #[test]
    fn a_session_is_bound_to_the_dispatcher_s_open_run_on_its_instance() {
        let runs = Runs::new();
        runs.dispatch(1, &dispatch("opr-1", "inst-1", None)).unwrap();
        runs.session_asked("inst-1");
        runs.session_opened("inst-1", "s-1");
        runs.update(
            "s-1",
            &json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run npm test",
                    "kind": "execute", "status": "pending"}),
        );
        let (active, observed) = runs.observed();
        assert_eq!(active.len(), 1);
        let row = observed.get("opr-1").unwrap();
        assert!(row.running);
        assert_eq!(row.activity.as_deref(), Some("Run npm test"));
        let event: Value = serde_json::from_str(row.last_event.text()).unwrap();
        assert_eq!(event["what"], "tool_call: Run npm test (pending)");
        assert_eq!(event["kind"], "tool_call");
        assert!(row.last_event.text().contains("\"kind\": \"tool_call\""), "Python's spacing");
    }

    #[test]
    fn a_session_opened_before_the_dispatcher_said_so_is_bound_when_it_does() {
        let runs = Runs::new();
        runs.session_asked("inst-1");
        runs.session_opened("inst-1", "s-1");
        runs.update(
            "s-1",
            &json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}}),
        );
        runs.dispatch(1, &dispatch("opr-1", "inst-1", None)).unwrap();
        let (_, observed) = runs.observed();
        assert_eq!(observed.get("opr-1").unwrap().activity.as_deref(), Some("Writing"));
    }

    #[test]
    fn activity_follows_run_feed_s_rules() {
        let mut feed = Feed::default();
        feed.text("message", 1.0);
        assert_eq!(feed.activity.as_deref(), Some("Writing"));
        feed.tool(&json!({"toolCallId": "a", "title": "Read  AGENTS.md", "status": "in_progress"}), 2.0);
        assert_eq!(feed.activity.as_deref(), Some("Read AGENTS.md"));
        // Text while a tool runs leaves the tool's words.
        feed.text("message", 3.0);
        assert_eq!(feed.activity.as_deref(), Some("Read AGENTS.md"));
        feed.tool(&json!({"toolCallId": "b", "title": "Edit x", "status": "pending"}), 4.0);
        feed.tool(&json!({"toolCallId": "b", "status": "completed"}), 5.0);
        // The finished call was the activity: the one still running is now.
        assert_eq!(feed.activity.as_deref(), Some("Read AGENTS.md"));
        feed.plan(
            &json!({"entries": [{"content": "step two", "status": "in_progress"}]}),
            6.0,
        );
        assert_eq!(feed.activity.as_deref(), Some("Read AGENTS.md"), "a plan never covers a tool");
        feed.tool(&json!({"toolCallId": "a", "status": "completed"}), 7.0);
        feed.plan(
            &json!({"entries": [{"content": "step two", "status": "in_progress"}]}),
            8.0,
        );
        assert_eq!(feed.activity.as_deref(), Some("step two"));
        let long = "x".repeat(200);
        feed.tool(&json!({"toolCallId": "c", "title": long, "status": "pending"}), 9.0);
        let said = feed.activity.clone().unwrap();
        assert_eq!(said.chars().count(), 120);
        assert!(said.ends_with('…'));
    }

    #[test]
    fn a_native_worker_s_start_reads_in_progress_until_its_end_is_reported() {
        let runs = Runs::new();
        runs.dispatch(1, &dispatch("opr-1", "inst-1", None)).unwrap();
        runs.session_asked("inst-1");
        runs.session_opened("inst-1", "s-1");
        runs.update(
            "s-1",
            &json!({"sessionUpdate": "tool_call", "toolCallId": "w", "title": "Agent: look",
                    "status": "completed",
                    "_meta": {"mars/tool": {"worker": {"event": "started", "agent_id": "a1"}}}}),
        );
        let (_, observed) = runs.observed();
        let row = observed.get("opr-1").unwrap();
        assert_eq!(row.activity.as_deref(), Some("Agent: look"));
        assert!(row.last_event.text().contains("(in_progress)"));
    }

    #[test]
    fn permissions_and_the_run_s_end_come_from_the_dispatcher_and_running_from_mars() {
        let runs = Runs::new();
        runs.dispatch(1, &dispatch("opr-1", "inst-1", None)).unwrap();
        runs.session_asked("inst-1");
        runs.session_opened("inst-1", "s-1");
        let before = runs.hash();
        runs.permission_answered("s-1");
        assert_ne!(runs.hash(), before, "an event moves the hash");
        runs.session_closed("s-1");
        let (_, observed) = runs.observed();
        let row = observed.get("opr-1").unwrap();
        assert!(!row.running);
        assert_eq!(row.ended_at, None, "ended is the dispatcher's word");
        runs.dispatch(1, &dispatch("opr-1", "inst-1", Some(20.0))).unwrap();
        let (_, observed) = runs.observed();
        assert_eq!(observed.get("opr-1").unwrap().ended_at, Some(20.0));
        assert!(
            observed.get("opr-1").unwrap().last_event.text().contains("permission"),
            "the closed session's last event stays with its run"
        );
    }

    #[test]
    fn a_client_that_goes_takes_its_dispatch_state_and_mars_going_ends_every_session() {
        let runs = Runs::new();
        runs.dispatch(7, &dispatch("opr-1", "inst-1", None)).unwrap();
        runs.session_asked("inst-1");
        runs.session_opened("inst-1", "s-1");
        runs.mars_gone();
        assert!(runs.running().is_empty());
        runs.client_gone(8);
        assert_eq!(runs.observed().1.0.len(), 1, "another client's going changes nothing");
        runs.client_gone(7);
        assert!(runs.observed().1.0.is_empty());
        assert!(runs.observed().0.is_empty());
    }

    #[test]
    fn the_hash_is_stable_and_moves_with_what_a_reader_sees() {
        let a = Runs::new();
        let b = Runs::new();
        assert_eq!(a.hash(), b.hash());
        assert_eq!(a.hash().len(), 12);
        a.dispatch(1, &dispatch("opr-1", "inst-1", None)).unwrap();
        b.dispatch(2, &dispatch("opr-1", "inst-1", None)).unwrap();
        assert_eq!(a.hash(), b.hash(), "the same state, the same hash");
        let held = a.hash();
        a.session_asked("inst-1");
        assert_ne!(a.hash(), held, "running moves it");
        assert!(a.dispatch(1, "not json").is_err());
    }

    #[test]
    fn the_drain_is_what_the_dispatcher_last_said_and_unknown_when_it_said_nothing() {
        let runs = Runs::new();
        assert!(runs.drain().is_none(), "no dispatcher");
        runs.dispatch(1, &dispatch("opr-1", "inst-1", None)).unwrap();
        assert!(runs.drain().is_none(), "a dispatcher that did not say");
        runs.dispatch(1, r#"{"draining": null, "dispatches_held": 2}"#)
            .unwrap();
        let (flag, held) = runs.drain().unwrap();
        assert_eq!((flag.text(), held), ("null", 2));
        runs.dispatch(
            1,
            r#"{"draining": {"phase": "draining", "since": 1.5}, "dispatches_held": 0}"#,
        )
        .unwrap();
        let (flag, held) = runs.drain().unwrap();
        assert_eq!((flag.text(), held), (r#"{"phase": "draining", "since": 1.5}"#, 0));
        runs.client_gone(1);
        assert!(runs.drain().is_none(), "its client went");
    }

    #[test]
    fn dispatch_members_keep_python_s_own_text() {
        let runs = Runs::new();
        let text = r#"{"instances": [], "runs": [{"run": "opr-1", "instance": "i", "opened_at": 1.0, "performing_since": null, "ended_at": null, "stop": {"by": "ent-o", "at": 2.5}, "outcome": null, "tooling": {"z": 1, "a": [1.10]}, "permissions": [{"form": "f", "asked_at": 3.25}]}], "active": []}"#;
        runs.dispatch(1, text).unwrap();
        let (_, observed) = runs.observed();
        let row = observed.get("opr-1").unwrap();
        assert_eq!(row.stop.text(), r#"{"by": "ent-o", "at": 2.5}"#);
        assert_eq!(row.tooling.as_ref().unwrap().text(), r#"{"z": 1, "a": [1.10]}"#);
        assert_eq!(row.permission.text(), r#"{"form": "f", "asked_at": 3.25}"#);
        assert!(row.consent_applied.is_none());
        let text = r#"{"runs": [{"run": "opr-2", "instance": "i", "opened_at": 1.0, "performing_since": null, "ended_at": null, "stop": null, "outcome": null, "consent_applied": null}]}"#;
        runs.dispatch(1, text).unwrap();
        let (_, observed) = runs.observed();
        assert_eq!(observed.get("opr-2").unwrap().consent_applied.as_ref().unwrap().text(), "null");
        assert!(row.last_event.is_null());
    }
}
