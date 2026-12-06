//! Live run state, held in the front (M1, `C:\Work\evidence\rust-first-2026-11-28\MIGRATION-PLAN.md`).
//!
//! Two halves, kept apart:
//!
//! - **What MARS reports**, observed here directly from the ACP traffic the front relays: which
//!   instances have a session open (`running`), each session's latest event (`last_event`) and
//!   what it is doing now (`activity`, `activity_at`). These are ported from Python's
//!   `MarsExecution.running`, `service._event_words` and `core.run_feed.RunFeed`, and are the
//!   high-volume half: every session update lands here, never in Python's snapshot.
//! - **What native dispatch decided**, written here directly after its durable start: the runs it
//!   opened and their dispatch marks, instance handles, live executions, and drain state. The old
//!   Python `_mentis/live` snapshot parser is retained only as a named compatibility-test seam; the
//!   relay no longer accepts that notification.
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

/// Entries one session's feed keeps, as `run_feed.KEPT`.
const KEPT: usize = 300;
/// Characters one message or thought entry keeps (its tail), as `run_feed.TEXT_KEPT`.
const TEXT_KEPT: usize = 20_000;
/// Characters of a tool call's raw input or output kept in its entry, as `run_feed.FIELD_KEPT`.
const FIELD_KEPT: usize = 2_000;
/// Characters of `turn_usage` kept in its entry (`_clip(data, 8_000)`).
const TURN_USAGE_KEPT: usize = 8_000;
/// Closed sessions kept for their run's observation after the session ends.
const CLOSED_KEPT: usize = 64;
/// Recently ended Rust-dispatched runs kept for the same live/read hand-off as Python's service.
const NATIVE_ENDED_KEPT: usize = 64;
/// `RunFeed._now`'s bound on an activity line, in characters.
const ACTIVITY_MOST: usize = 120;

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

/// `WORKER_FACTS`: what MARS may say of a runtime-native worker, in the order `native_facts` keeps.
const WORKER_FACTS: [&str; 11] = [
    "description",
    "requested_model",
    "agent_type",
    "agent_id",
    "model",
    "elapsed_s",
    "duration_ms",
    "tool_calls",
    "context_tokens",
    "event",
    "count",
];
/// What `RunFeed.workers` says of a worker, of what it holds.
const WORKER_SAID: [&str; 9] = [
    "model",
    "requested_model",
    "agent_type",
    "elapsed_s",
    "duration_ms",
    "tool_calls",
    "context_tokens",
    "event",
    "count",
];

/// A dict, in insertion order, as `{**a, **b}` merges it.
type Facts = Vec<(String, Py)>;

fn merge(into: &mut Facts, from: &[(String, Py)]) {
    for (key, value) in from {
        match into.iter_mut().find(|(held, _)| held == key) {
            Some((_, held)) => *held = value.clone(),
            None => into.push((key.clone(), value.clone())),
        }
    }
}

fn fact<'a>(facts: &'a Facts, key: &str) -> Option<&'a Py> {
    facts
        .iter()
        .find(|(held, _)| held == key)
        .map(|(_, value)| value)
}

fn says(facts: &Facts, key: &str, word: &str) -> bool {
    fact(facts, key).and_then(Py::as_str) == Some(word)
}

/// A JSON scalar as `json.loads` reads it and `native_facts` keeps it: text and numbers, never a
/// bool.
fn scalar(value: &Value) -> Option<Py> {
    match value {
        Value::String(text) => Some(Py::str(text.clone())),
        Value::Number(n) if n.is_i64() || n.is_u64() => Some(Py::int(n)),
        Value::Number(n) => n.as_f64().map(Py::Float),
        _ => None,
    }
}

/// `native_facts(meta)`: the `parent` and `worker` MARS said of a tool call (`_meta["mars/tool"]`).
fn native_facts(update: &Value) -> (Option<String>, Option<Facts>) {
    let Some(tool) = update
        .get("_meta")
        .and_then(|meta| meta.get("mars/tool"))
        .filter(|tool| tool.is_object())
    else {
        return (None, None);
    };
    let parent = tool
        .get("parent")
        .and_then(Value::as_str)
        .filter(|parent| !parent.is_empty())
        .map(str::to_owned);
    let worker = tool.get("worker").and_then(Value::as_object).map(|worker| {
        WORKER_FACTS
            .iter()
            .filter_map(|key| Some(((*key).to_owned(), scalar(worker.get(*key)?)?)))
            .collect()
    });
    (parent, worker)
}

/// Convert a `serde_json::Value` to `Py`, preserving object order and numeric types.
fn json_to_py(value: &Value) -> Py {
    match value {
        Value::Null => Py::None,
        Value::Bool(b) => Py::Bool(*b),
        Value::Number(n) if n.is_i64() || n.is_u64() => Py::int(n),
        Value::Number(n) => n.as_f64().map_or(Py::None, Py::Float),
        Value::String(s) => Py::str(s.clone()),
        Value::Array(items) => Py::List(items.iter().map(json_to_py).collect()),
        Value::Object(map) => Py::Dict(
            map.iter()
                .map(|(k, v)| (k.clone(), json_to_py(v)))
                .collect(),
        ),
    }
}

/// `run_feed._clip(value, limit)`.
fn clip(value: Py, limit: usize) -> Py {
    match value {
        Py::Str(text) => {
            if text.chars().count() <= limit {
                Py::Str(text)
            } else {
                let mut cut: String = text.chars().take(limit).collect();
                cut.push('…');
                Py::Str(cut)
            }
        }
        Py::Dict(_) | Py::List(_) => {
            let text = value.dumps();
            if text.chars().count() <= limit {
                value
            } else {
                let mut cut: String = text.chars().take(limit).collect();
                cut.push('…');
                Py::Str(cut)
            }
        }
        other => other,
    }
}

/// Keep the last `limit` Unicode scalar values (`text[-TEXT_KEPT:]`).
fn tail_chars(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        text.to_owned()
    } else {
        text.chars().skip(count - limit).collect()
    }
}

/// `run_feed._text_of(data)`.
fn text_of(data: &Value) -> &str {
    if let Some(text) = data.get("text").and_then(Value::as_str) {
        return text;
    }
    if let Some(text) = data
        .get("content")
        .and_then(|c| c.get("text"))
        .and_then(Value::as_str)
    {
        return text;
    }
    ""
}

/// One entry of a feed, carrying both the summary fields (`activity`/`workers`) and the full
/// `RunFeed` payload for `GET /api/runs/<run>/feed`.
#[derive(Clone, Debug)]
struct Entry {
    id: String,
    kind: &'static str,
    seq: u64,
    title: Option<String>,
    status: Option<String>,
    started_at: f64,
    at: f64,
    /// The native worker's entry this call belongs to.
    parent: Option<String>,
    /// This call starts a native worker: what was reported of it.
    worker: Option<Facts>,
    /// The exact `RunFeed` dict sent in `events`.
    payload: Py,
}

impl Entry {
    fn with_payload(id: String, kind: &'static str, at: f64, payload: Py) -> Self {
        Entry {
            id,
            kind,
            seq: 0,
            title: None,
            status: None,
            started_at: at,
            at,
            parent: None,
            worker: None,
            payload,
        }
    }
}

/// `MarsExecution._record_tool`'s record of one call: what decides the status the feed is told.
#[derive(Clone, Debug)]
struct ToolRecord {
    id: String,
    status: Option<String>,
    worker: Option<Facts>,
    worker_done: bool,
}

/// What `_record_tool` adds to an event's data.
#[derive(Default)]
struct Placed {
    parent: Option<String>,
    worker: Option<Facts>,
    /// `Some` where the launch decides the call's status, which may be `None`.
    status: Option<Option<String>>,
    worker_ended: Option<String>,
}

/// `RunFeed`, holding the bounded sequenced feed, `activity`, `activity_at`, `workers`, and the
/// session's `_record_tool` records.
#[derive(Debug, Default)]
struct Feed {
    entries: Vec<Entry>,
    seq: u64,
    n: u64,
    last_text: Option<String>,
    activity: Option<String>,
    activity_at: Option<f64>,
    /// `state.tools`, in the order the calls were first seen.
    tools: Vec<ToolRecord>,
    tool_at: HashMap<String, usize>,
}

impl Feed {
    fn put(&mut self, mut entry: Entry) {
        self.seq += 1;
        entry.seq = self.seq;
        entry.payload.set("seq", Py::int(self.seq));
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
            entry.kind == "tool"
                && matches!(entry.status.as_deref(), Some("pending" | "in_progress"))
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
    fn text(&mut self, which: &'static str, text: &str, at: f64) {
        let continues = self
            .last_text
            .as_deref()
            .and_then(|id| self.get(id))
            .filter(|last| last.kind == which)
            .cloned();
        match continues {
            Some(mut last) => {
                let prev = last
                    .payload
                    .get("text")
                    .and_then(Py::as_str)
                    .unwrap_or("");
                let joined = tail_chars(&format!("{prev}{text}"), TEXT_KEPT);
                last.at = at;
                last.payload.set("text", Py::Str(joined));
                last.payload.set("at", Py::Float(at));
                self.put(last);
            }
            None => {
                let id = self.fresh(which);
                let payload = Py::Dict(vec![
                    ("id".into(), Py::str(&id)),
                    ("kind".into(), Py::str(which)),
                    ("at".into(), Py::Float(at)),
                    ("text".into(), Py::Str(tail_chars(text, TEXT_KEPT))),
                ]);
                self.put(Entry::with_payload(id.clone(), which, at, payload));
                self.last_text = Some(id);
            }
        }
        let quiet = match self.activity.as_deref() {
            None | Some("") | Some("Writing" | "Thinking") => true,
            Some(_) => self.tool_running().is_none(),
        };
        if quiet {
            self.now_doing(
                if which == "message" {
                    "Writing"
                } else {
                    "Thinking"
                },
                at,
                true,
            );
        }
    }

    /// `MarsExecution._record_tool`: the call's record, and what MARS said of its place in the run.
    fn record(&mut self, tool_id: &str, update: &Value) -> Placed {
        let at = match self.tool_at.get(tool_id) {
            Some(at) => *at,
            None => {
                self.tools.push(ToolRecord {
                    id: tool_id.to_owned(),
                    status: None,
                    worker: None,
                    worker_done: false,
                });
                self.tool_at
                    .insert(tool_id.to_owned(), self.tools.len() - 1);
                self.tools.len() - 1
            }
        };
        if let Some(status) = update.get("status").and_then(Value::as_str) {
            self.tools[at].status = Some(status.to_owned());
        }
        let (parent, worker) = native_facts(update);
        if let Some(facts) = &worker {
            merge(self.tools[at].worker.get_or_insert_with(Vec::new), facts);
        }
        let held = self.tools[at].worker.clone().unwrap_or_default();
        if says(&held, "event", "completed") {
            let agent = fact(&held, "agent_id").map(Py::dumps);
            let start = self.tools.iter().position(|r| {
                let Some(w) = r.worker.as_ref() else {
                    return false;
                };
                r.id != tool_id
                    && says(w, "event", "started")
                    && fact(w, "agent_id").is_some_and(Py::truthy)
                    && fact(w, "agent_id").map(Py::dumps) == agent
            });
            if let Some(start) = start {
                let start_id = self.tools[start].id.clone();
                self.tools[start].status = Some("completed".into());
                self.tools[start].worker_done = true;
                self.tools[at].worker = None;
                return Placed {
                    parent: Some(start_id.clone()),
                    worker_ended: Some(start_id),
                    ..Placed::default()
                };
            }
        } else if (says(&held, "event", "started") || says(&held, "event", "launched"))
            && self.tools[at].status.as_deref() != Some("failed")
        {
            if !self.tools[at].worker_done {
                self.tools[at].status = Some("in_progress".into());
            }
            return Placed {
                parent,
                worker: Some(held),
                status: Some(self.tools[at].status.clone()),
                worker_ended: None,
            };
        }
        Placed {
            parent,
            worker,
            ..Placed::default()
        }
    }

    /// `_record_tool`, then `RunFeed._tool` with what it said. Returns the status the event is
    /// worded with.
    fn tool(&mut self, data: &Value, at: f64) -> Option<String> {
        let text = |key: &str| data.get(key).and_then(Value::as_str).map(str::to_owned);
        let given = text("toolCallId").or_else(|| text("tool_call_id"));
        let placed = match &given {
            Some(tool_id) => self.record(tool_id, data),
            None => Placed::default(),
        };
        let tid = given
            .filter(|tid| !tid.is_empty())
            .unwrap_or_else(|| self.fresh("t"));
        let id = format!("tool-{tid}");
        let mut entry = self.get(&id).cloned().unwrap_or_else(|| {
            let payload = Py::Dict(vec![
                ("id".into(), Py::str(&id)),
                ("kind".into(), Py::str("tool")),
                ("started_at".into(), Py::Float(at)),
            ]);
            Entry::with_payload(id.clone(), "tool", at, payload)
        });
        if let Some(title_val) = data.get("title").filter(|v| !v.is_null()) {
            entry.payload.set("title", json_to_py(title_val));
            if let Some(title) = title_val.as_str() {
                entry.title = Some(title.to_owned());
            }
        }
        if let Some(kind_val) = data.get("kind").filter(|v| !v.is_null()) {
            entry.payload.set("tool_kind", json_to_py(kind_val));
        }
        let status = match &placed.status {
            Some(status) => status.clone(),
            None => text("status"),
        };
        if let Some(status) = &status {
            entry.status = Some(status.clone());
            entry.payload.set("status", Py::str(status.clone()));
        } else if placed.status.is_none()
            && let Some(status_val) = data.get("status").filter(|v| !v.is_null())
        {
            entry.payload.set("status", json_to_py(status_val));
        }
        if let Some(raw_in) = data
            .get("raw_input")
            .or_else(|| data.get("rawInput"))
            .filter(|v| !v.is_null())
        {
            entry
                .payload
                .set("raw_input", clip(json_to_py(raw_in), FIELD_KEPT));
        }
        if let Some(raw_out) = data
            .get("raw_output")
            .or_else(|| data.get("rawOutput"))
            .filter(|v| !v.is_null())
        {
            entry
                .payload
                .set("raw_output", clip(json_to_py(raw_out), FIELD_KEPT));
        }
        if let Some(locs) = data
            .get("locations")
            .and_then(Value::as_array)
            .filter(|locs| !locs.is_empty())
        {
            let paths: Vec<Py> = locs
                .iter()
                .filter_map(|loc| loc.get("path"))
                .filter(|path| match path {
                    Value::String(s) => !s.is_empty(),
                    Value::Null | Value::Bool(false) => false,
                    _ => true,
                })
                .take(10)
                .map(json_to_py)
                .collect();
            entry.payload.set("locations", Py::List(paths));
        }
        if let Some(parent) = &placed.parent {
            let parent_id = format!("tool-{parent}");
            entry.parent = Some(parent_id.clone());
            entry.payload.set("parent", Py::str(parent_id));
        }
        if let Some(worker) = &placed.worker {
            let held_worker = entry.worker.get_or_insert_with(Vec::new);
            merge(held_worker, worker);
            entry.payload.set("worker", Py::Dict(held_worker.clone()));
        }
        if let Some(ended) = &placed.worker_ended {
            let ended_id = format!("tool-{ended}");
            if let Some(mut ended) = self.get(&ended_id).cloned()
                && ended.status.as_deref() != Some("completed")
            {
                let began = ended.started_at;
                ended.status = Some("completed".into());
                ended.at = at;
                let worker = ended.worker.get_or_insert_with(Vec::new);
                if fact(worker, "duration_ms").is_none() {
                    // `int((at - began) * 1000)`
                    let ms = ((at - began) * 1000.0).trunc() as i64;
                    worker.push(("duration_ms".into(), Py::int(ms)));
                    worker.push(("duration_how".into(), Py::str("between-reports")));
                }
                let worker_py = Py::Dict(worker.clone());
                ended.payload.set("status", Py::str("completed"));
                ended.payload.set("at", Py::Float(at));
                ended.payload.set("worker", worker_py);
                self.put(ended);
            }
        }
        entry.at = at;
        entry.payload.set("at", Py::Float(at));
        let title = entry.title.clone();
        let now_status = entry.status.clone();
        self.put(entry);
        // Python's truthiness: an empty title says nothing, and `None == None` is a match.
        if matches!(
            now_status.as_deref(),
            None | Some("pending" | "in_progress")
        ) && let Some(title) = title.as_deref().filter(|title| !title.is_empty())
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
        status
    }

    /// `RunFeed.workers`: the run's native workers still in the feed, oldest first, each in a few
    /// facts.
    fn workers(&self) -> Vec<Py> {
        let mut starts: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|entry| entry.kind == "tool" && entry.worker.is_some())
            .collect();
        // `sorted(key=started_at)` is stable
        starts.sort_by(|a, b| a.started_at.total_cmp(&b.started_at));
        starts
            .into_iter()
            .map(|e| {
                let own: Vec<&Entry> = self
                    .entries
                    .iter()
                    .filter(|c| c.kind == "tool" && c.parent.as_deref() == Some(e.id.as_str()))
                    .collect();
                let running = own
                    .iter()
                    .rev()
                    .find(|c| matches!(c.status.as_deref(), Some("pending" | "in_progress")));
                let mut out: Facts = vec![
                    ("id".into(), Py::str(e.id.clone())),
                    ("title".into(), Py::opt_str(e.title.as_deref())),
                    ("status".into(), Py::opt_str(e.status.as_deref())),
                    ("started_at".into(), Py::Float(e.started_at)),
                    ("at".into(), Py::Float(e.at)),
                ];
                let said: Facts = e
                    .worker
                    .iter()
                    .flatten()
                    .filter(|(key, _)| WORKER_SAID.contains(&key.as_str()))
                    .cloned()
                    .collect();
                merge(&mut out, &said);
                out.push(("calls_seen".into(), Py::int(own.len())));
                if let Some(title) = running
                    .and_then(|c| c.title.as_deref())
                    .filter(|title| !title.is_empty())
                {
                    out.push(("now".into(), Py::str(title)));
                }
                Py::Dict(out)
            })
            .collect()
    }

    fn plan(&mut self, data: &Value, at: f64) {
        self.last_text = None;
        let entries: Vec<Py> = data
            .get("entries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|e| e.is_object())
            .map(|e| {
                Py::Dict(vec![
                    (
                        "content".into(),
                        e.get("content").map_or(Py::None, json_to_py),
                    ),
                    (
                        "status".into(),
                        e.get("status").map_or(Py::None, json_to_py),
                    ),
                    (
                        "priority".into(),
                        e.get("priority").map_or(Py::None, json_to_py),
                    ),
                ])
            })
            .collect();
        let payload = Py::Dict(vec![
            ("id".into(), Py::str("plan")),
            ("kind".into(), Py::str("plan")),
            ("at".into(), Py::Float(at)),
            ("entries".into(), Py::List(entries)),
        ]);
        self.put(Entry::with_payload("plan".into(), "plan", at, payload));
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

    fn usage(&mut self, data: &Value, at: f64) {
        let mut usage: Facts = Vec::new();
        if let Some(map) = data.as_object() {
            for (k, v) in map {
                if k == "sessionUpdate" || k == "_meta" {
                    continue;
                }
                if matches!(v, Value::Number(_) | Value::String(_) | Value::Bool(_)) {
                    usage.push((k.clone(), json_to_py(v)));
                }
            }
            if let Some(cost) = map.get("cost").and_then(Value::as_object)
                && let Some(amount) = cost
                    .get("amount")
                    .filter(|v| matches!(v, Value::Number(_) | Value::Bool(_)))
            {
                merge(&mut usage, &[("cost_amount".into(), json_to_py(amount))]);
                if let Some(currency) = cost.get("currency").and_then(Value::as_str) {
                    merge(
                        &mut usage,
                        &[("cost_currency".into(), Py::str(currency.to_owned()))],
                    );
                }
            }
        }
        let payload = Py::Dict(vec![
            ("id".into(), Py::str("usage")),
            ("kind".into(), Py::str("usage")),
            ("at".into(), Py::Float(at)),
            ("usage".into(), Py::Dict(usage)),
        ]);
        self.put(Entry::with_payload("usage".into(), "usage", at, payload));
    }

    fn turn_usage(&mut self, kept: Facts, at: f64) {
        let payload = Py::Dict(vec![
            ("id".into(), Py::str("turn-usage")),
            ("kind".into(), Py::str("turn_usage")),
            ("at".into(), Py::Float(at)),
            ("turn".into(), clip(Py::Dict(kept), TURN_USAGE_KEPT)),
        ]);
        self.put(Entry::with_payload(
            "turn-usage".into(),
            "turn_usage",
            at,
            payload,
        ));
    }

    fn permission(
        &mut self,
        title: Option<&str>,
        parent: Option<&str>,
        outcome: Option<&str>,
        answered_by: Option<&str>,
        option: Option<&str>,
        at: f64,
    ) {
        self.last_text = None;
        let id = self.fresh("permission");
        let mut fields = vec![
            ("id".into(), Py::str(&id)),
            ("kind".into(), Py::str("permission")),
            ("at".into(), Py::Float(at)),
            ("title".into(), Py::opt_str(title)),
        ];
        if let Some(parent) = parent.filter(|p| !p.is_empty()) {
            fields.push(("parent".into(), Py::str(format!("tool-{parent}"))));
        }
        fields.push(("outcome".into(), Py::opt_str(outcome)));
        fields.push(("answered_by".into(), Py::opt_str(answered_by)));
        fields.push(("option".into(), Py::opt_str(option)));
        self.put(Entry::with_payload(id, "permission", at, Py::Dict(fields)));
    }
}

/// A session as the front holds it: the execution node it runs on, and MARS's id for it there. Two
/// nodes' MARS may give the same id, so neither is a session's name alone.
type Key = (String, String);

fn key(node: &str, session: &str) -> Key {
    (node.to_owned(), session.to_owned())
}

/// One ACP session the front relays.
#[derive(Debug)]
struct Session {
    instance: String,
    /// Set when its node went away with the session open: the run on it is over, `interrupted`.
    interrupted: bool,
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

/// The durable identity of a run started by Rust's dispatcher. This is written into the live
/// projection only after the `execution-started` act commits; it is observation, never authority.
#[derive(Clone, Debug)]
pub struct NativeRun {
    pub run: String,
    pub instance: String,
    pub opened_at: f64,
    pub active: ActiveExecution,
}

fn present<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<Stored>, D::Error> {
    Stored::deserialize(from).map(Some)
}

/// Historical `_mentis/live` payload, retained only for compatibility-test projections.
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
    /// A compatibility-test dispatch snapshot and its synthetic client.
    dispatch: Option<(u64, Dispatch)>,
    /// Runs whose durable start was written by Rust. Kept apart from Python's interim snapshot so
    /// losing the relay client cannot erase native state.
    native_runs: Vec<DispatchRun>,
    native_active: Vec<(String, ActiveExecution)>,
    /// The front-owned drain once native dispatch is selected. It takes precedence over the
    /// interim Python snapshot and is present from boot, including when no drain stands.
    native_drain: Option<(Stored, u64)>,
    sessions: HashMap<Key, Session>,
    /// Instances with a session asked for or open: what `MarsExecution.running` answers.
    running: HashMap<String, u32>,
    opened: u64,
    /// Moves whenever anything a reader could see moves.
    version: u64,
}

impl Inner {
    fn bind(&mut self) {
        for session in self.sessions.values_mut().filter(|s| s.run.is_none()) {
            session.run = self
                .dispatch
                .iter()
                .flat_map(|(_, dispatch)| dispatch.runs.iter())
                .chain(self.native_runs.iter())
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
        }
        .into_iter()
        .chain(self.native_runs.iter().map(|run| run.run.clone()))
        .collect();
        let mut closed: Vec<(u64, Key)> = self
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

    fn prune_native(&mut self) {
        let excess = self
            .native_runs
            .iter()
            .filter(|run| run.ended_at.is_some())
            .count()
            .saturating_sub(NATIVE_ENDED_KEPT);
        if excess == 0 {
            return;
        }
        let mut left = excess;
        self.native_runs.retain(|run| {
            if left > 0 && run.ended_at.is_some() {
                left -= 1;
                false
            } else {
                true
            }
        });
    }

    fn event(&mut self, session: &Key, kind: &str, what: String, at: f64) {
        if let Some(held) = self.sessions.get_mut(session) {
            held.last_event = Some((kind.to_owned(), at, what));
            self.version += 1;
        }
    }
}

/// A session on one node, as [`Runs::sessions_on`] says it.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct NodeSession {
    pub session: String,
    pub instance: String,
    pub run: Option<String>,
    pub open: bool,
    pub interrupted: bool,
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

    /// Install a historical dispatcher snapshot for compatibility projection tests. There is no
    /// production caller: the retired relay notification is ignored.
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

    /// Publish the front-owned native drain state directly, without the M1 `_mentis/live` seam.
    pub fn native_drain(&self, draining: Option<&serde_json::Value>, held: u64) {
        let mut inner = self.lock();
        inner.native_drain = Some((draining.map_or_else(Stored::null, Stored::of), held));
        inner.version += 1;
    }

    /// Publish a Rust-started run after its durable `execution-started` act commits. The session
    /// may already be open: binding is repeated here so the prompt's live events have this run.
    pub fn native_started(&self, run: NativeRun) -> Result<(), String> {
        if run.run.is_empty() || run.instance.is_empty() || run.active.reference.is_empty() {
            return Err("a native run needs its run, instance and active reference".into());
        }
        let mut inner = self.lock();
        let interim_has = inner
            .dispatch
            .as_ref()
            .is_some_and(|(_, dispatch)| dispatch.runs.iter().any(|held| held.run == run.run));
        if interim_has || inner.native_runs.iter().any(|held| held.run == run.run) {
            return Err(format!("run {} is already live", run.run));
        }
        inner.native_active.push((run.run.clone(), run.active));
        inner.native_runs.push(DispatchRun {
            run: run.run,
            instance: run.instance,
            opened_at: run.opened_at,
            performing_since: None,
            ended_at: None,
            stop: Stored::null(),
            outcome: Stored::null(),
            consent_applied: None,
            tooling: None,
            permissions: Vec::new(),
        });
        inner.bind();
        inner.version += 1;
        Ok(())
    }

    /// The durable gate has committed and the prompt has crossed to MARS.
    pub fn native_performing(&self, run: &str, at: f64) -> Result<(), String> {
        let mut inner = self.lock();
        let held = inner
            .native_runs
            .iter_mut()
            .find(|held| held.run == run)
            .ok_or_else(|| format!("native run {run} is not live"))?;
        if held.ended_at.is_some() {
            return Err(format!("native run {run} already ended"));
        }
        held.performing_since.get_or_insert(at);
        inner.version += 1;
        Ok(())
    }

    /// Publish a Rust-written run end. The recently ended row remains observable, while its active
    /// execution is removed exactly once. Durable completion is decided elsewhere from the record.
    pub fn native_ended(&self, run: &str, at: f64, outcome: Option<Stored>) -> Result<(), String> {
        let mut inner = self.lock();
        let held = inner
            .native_runs
            .iter_mut()
            .find(|held| held.run == run)
            .ok_or_else(|| format!("native run {run} is not live"))?;
        if held.ended_at.is_some() {
            return Err(format!("native run {run} already ended"));
        }
        held.ended_at = Some(at);
        if let Some(outcome) = outcome {
            held.outcome = outcome;
        }
        inner.native_active.retain(|(held, _)| held != run);
        inner.prune_native();
        inner.prune();
        inner.version += 1;
        Ok(())
    }

    /// A relay client has gone: what it said of dispatch goes with it.
    pub fn client_gone(&self, client: u64) {
        let mut inner = self.lock();
        if inner
            .dispatch
            .as_ref()
            .is_some_and(|(said, _)| *said == client)
        {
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
        self.session_opened_on(super::LOCAL, instance, session);
    }

    /// [`Runs::session_opened`], on execution node `node`.
    pub fn session_opened_on(&self, node: &str, instance: &str, session: &str) {
        let mut inner = self.lock();
        inner.opened += 1;
        let order = inner.opened;
        inner.sessions.insert(
            key(node, session),
            Session {
                instance: instance.to_owned(),
                interrupted: false,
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
        self.session_closed_on(super::LOCAL, session);
    }

    /// [`Runs::session_closed`], on execution node `node`.
    pub fn session_closed_on(&self, node: &str, session: &str) {
        let mut inner = self.lock();
        let instance = match inner.sessions.get_mut(&key(node, session)) {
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
        self.update_at(session, update, now());
    }

    /// [`Runs::update`], as observed at `at`.
    pub fn update_at(&self, session: &str, update: &Value, at: f64) {
        self.update_on(super::LOCAL, session, update, at);
    }

    /// [`Runs::update_at`], on execution node `node`.
    pub fn update_on(&self, node: &str, session: &str, update: &Value, at: f64) {
        let session = &key(node, session);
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
            "agent_message_chunk" => feed.text("message", text_of(update), at),
            "agent_thought_chunk" => feed.text("thought", text_of(update), at),
            "tool_call" | "tool_call_update" => {
                feed.last_text = None;
                status = feed.tool(update, at);
            }
            "plan" => feed.plan(update, at),
            "usage_update" => feed.usage(update, at),
            _ => {}
        }
        let what = event_words(&kind, update, status.as_deref());
        inner.event(session, &kind, what, at);
    }

    /// The client answered a `session/request_permission`: Python's `permission` event.
    pub fn permission_answered(&self, session: &str) {
        self.permission_answered_on(super::LOCAL, session);
    }

    /// [`Runs::permission_answered`], on execution node `node`.
    pub fn permission_answered_on(&self, node: &str, session: &str) {
        self.permission_answered_detail_on(node, session, None, None, None, None, None, now());
    }

    /// [`Runs::permission_answered_on`] with the permission entry fields `RunFeed` keeps.
    #[allow(clippy::too_many_arguments)]
    pub fn permission_answered_detail_on(
        &self,
        node: &str,
        session: &str,
        title: Option<&str>,
        parent: Option<&str>,
        outcome: Option<&str>,
        answered_by: Option<&str>,
        option: Option<&str>,
        at: f64,
    ) {
        let session = &key(node, session);
        let mut inner = self.lock();
        if let Some(held) = inner.sessions.get_mut(session) {
            held.feed
                .permission(title, parent, outcome, answered_by, option, at);
        }
        inner.event(session, "permission", "permission".into(), at);
    }

    /// A `session/prompt` answer: its `mars/usage`, when MARS gave one, is Python's `turn_usage`
    /// event.
    pub fn turn_ended(&self, session: &str, result: &Value) {
        self.turn_ended_on(super::LOCAL, session, result);
    }

    /// [`Runs::turn_ended`], on execution node `node`.
    pub fn turn_ended_on(&self, node: &str, session: &str, result: &Value) {
        let session = &key(node, session);
        let Some(usage) = result
            .get("_meta")
            .and_then(|meta| meta.get("mars/usage"))
            .and_then(Value::as_object)
        else {
            return;
        };
        let kept: Facts = [
            "tokens",
            "tokens_cover",
            "by_model",
            "cost",
            "context",
            "how",
        ]
        .iter()
        .filter_map(|key| {
            let val = usage.get(*key).filter(|value| !value.is_null())?;
            Some(((*key).to_owned(), json_to_py(val)))
        })
        .collect();
        if kept.is_empty() {
            return;
        }
        let at = now();
        let mut inner = self.lock();
        if let Some(held) = inner.sessions.get_mut(session) {
            held.feed.turn_usage(kept, at);
        }
        inner.event(session, "turn_usage", "turn_usage".into(), at);
    }

    /// MARS has exited: no session of it is open, and nothing runs.
    pub fn mars_gone(&self) {
        self.node_gone(super::LOCAL);
    }

    /// Execution node `node`'s MARS is gone (the local child exited, or a node's link dropped):
    /// none of its sessions is open, and nothing runs on it. A session open on a remote node that
    /// went is `interrupted`, as a run cut off with the front is. Returns those sessions' ids.
    pub fn node_gone(&self, node: &str) -> Vec<String> {
        let mut inner = self.lock();
        let mut cut = Vec::new();
        let mut instances = Vec::new();
        for ((on, id), session) in inner.sessions.iter_mut() {
            if on == node && session.open {
                session.open = false;
                if node != super::LOCAL {
                    session.interrupted = true;
                }
                cut.push(id.clone());
                instances.push(session.instance.clone());
            }
        }
        let others_open = inner
            .sessions
            .iter()
            .any(|((on, _), session)| on != node && session.open);
        if node == super::LOCAL && !others_open {
            // One node: exactly as before nodes, nothing runs.
            inner.running.clear();
        } else {
            for instance in &instances {
                inner.not_running(instance);
            }
        }
        inner.prune();
        inner.version += 1;
        cut.sort();
        cut
    }

    /// The remote node a session was cut off on, if it was: what is said to it after is refused.
    pub fn cut_off(&self, session: &str) -> Option<String> {
        let inner = self.lock();
        inner
            .sessions
            .iter()
            .find(|((_, id), held)| id == session && held.interrupted)
            .map(|((node, _), _)| node.clone())
    }

    /// Every session the front holds on node `node`, oldest first.
    pub fn sessions_on(&self, node: &str) -> Vec<NodeSession> {
        let mut inner = self.lock();
        inner.bind();
        let mut held: Vec<(u64, NodeSession)> = inner
            .sessions
            .iter()
            .filter(|((on, _), _)| on == node)
            .map(|((_, id), session)| {
                (
                    session.order,
                    NodeSession {
                        session: id.clone(),
                        instance: session.instance.clone(),
                        run: session.run.clone(),
                        open: session.open,
                        interrupted: session.interrupted,
                    },
                )
            })
            .collect();
        held.sort_by_key(|(order, _)| *order);
        held.into_iter().map(|(_, session)| session).collect()
    }

    /// Instances with a session asked for or open, sorted.
    pub fn running(&self) -> Vec<String> {
        let inner = self.lock();
        let mut out: Vec<String> = inner.running.keys().cloned().collect();
        out.sort();
        out
    }

    /// `/api/working`'s `draining` and `dispatches_held`, as the dispatcher last told them
    /// (the native drain takes precedence). None when no compatibility snapshot has said, or
    /// it could not read them: a reader then forwards rather than say "not draining".
    pub fn drain(&self) -> Option<(Stored, u64)> {
        let inner = self.lock();
        if let Some(native) = &inner.native_drain {
            return Some(native.clone());
        }
        let (_, dispatch) = inner.dispatch.as_ref()?;
        Some((dispatch.draining.clone()?, dispatch.dispatches_held?))
    }

    pub fn native_drain_state(&self) -> Option<(Stored, u64)> {
        self.lock().native_drain.clone()
    }

    /// Moves whenever anything here a reader could see does.
    pub fn version(&self) -> u64 {
        self.lock().version
    }

    /// `MentisService.agents_run_feed(run, after)`: what this server holds of `run` since
    /// sequence `after`. `None` when this process does not hold `run`.
    pub fn feed(&self, run: &str, after: i128) -> Option<Py> {
        let mut inner = self.lock();
        inner.bind();
        let held = inner
            .dispatch
            .iter()
            .flat_map(|(_, dispatch)| dispatch.runs.iter())
            .chain(inner.native_runs.iter())
            .find(|r| r.run == run)?;
        let running = inner.running(&held.instance);
        let session = inner.latest_session_of(run);
        let (events, seq, activity, activity_at) = match session {
            Some(s) => {
                let events = s
                    .feed
                    .entries
                    .iter()
                    .filter(|entry| i128::from(entry.seq) > after)
                    .map(|entry| entry.payload.clone())
                    .collect();
                (events, s.feed.seq, s.feed.activity.clone(), s.feed.activity_at)
            }
            None => (Vec::new(), 0, None, None),
        };
        let stop = mentis_ops::pyjson::loads(held.stop.text()).unwrap_or(Py::None);
        let outcome = mentis_ops::pyjson::loads(held.outcome.text()).unwrap_or(Py::None);
        let permissions: Vec<Py> = held
            .permissions
            .iter()
            .map(|p| mentis_ops::pyjson::loads(p.text()).unwrap_or(Py::None))
            .collect();
        let permission = permissions.first().cloned().unwrap_or(Py::None);
        Some(Py::Dict(vec![
            ("run".into(), Py::str(run)),
            ("held_here".into(), Py::Bool(true)),
            ("running".into(), Py::Bool(running)),
            (
                "performing_since".into(),
                held.performing_since.map_or(Py::None, Py::Float),
            ),
            ("ended_at".into(), held.ended_at.map_or(Py::None, Py::Float)),
            ("activity".into(), Py::opt_str(activity.as_deref())),
            (
                "activity_at".into(),
                activity_at.map_or(Py::None, Py::Float),
            ),
            ("stop".into(), stop),
            ("outcome".into(), outcome),
            ("permission".into(), permission),
            ("permissions".into(), Py::List(permissions)),
            ("events".into(), Py::List(events)),
            ("next".into(), Py::int(seq)),
        ]))
    }

    /// `Conversations.active_execution_rows` and `MentisService.run_observations`, as the front holds
    /// them now, in Python's shapes and orders.
    pub fn observed(&self) -> (Arc<Vec<ActiveExecution>>, Arc<RunObservations>) {
        let mut inner = self.lock();
        inner.bind();
        let rows = inner
            .dispatch
            .iter()
            .flat_map(|(_, dispatch)| dispatch.runs.iter())
            .chain(inner.native_runs.iter())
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
                    permission: run
                        .permissions
                        .first()
                        .cloned()
                        .unwrap_or_else(Stored::null),
                    permissions: run.permissions.clone(),
                    activity: session.and_then(|session| session.feed.activity.clone()),
                    activity_at: session.and_then(|session| session.feed.activity_at),
                    running: inner.running(&run.instance),
                    workers: Some(
                        Stored::parse(
                            &Py::List(session.map(|s| s.feed.workers()).unwrap_or_default())
                                .dumps(),
                        )
                        .expect("dumps makes JSON"),
                    ),
                }
            })
            .collect();
        let active = inner
            .dispatch
            .iter()
            .flat_map(|(_, dispatch)| dispatch.active.iter().cloned())
            .chain(inner.native_active.iter().map(|(_, active)| active.clone()))
            .collect();
        (Arc::new(active), Arc::new(RunObservations(rows)))
    }

    /// `MentisService.live_now` as the front holds it: each instance and its liveness, those the
    /// dispatcher reported and every native run still open (busy).
    pub fn instances(&self) -> Vec<(String, String)> {
        let inner = self.lock();
        let mut instances = inner
            .dispatch
            .as_ref()
            .map_or_else(Vec::new, |(_, dispatch)| dispatch.instances.clone());
        instances.extend(
            inner
                .native_runs
                .iter()
                .filter(|run| run.ended_at.is_none())
                .map(|run| (run.instance.clone(), "busy".into())),
        );
        instances.sort();
        instances.dedup();
        instances
    }

    /// The stable encoding the live hash is taken of: the instances, each run's marks (as
    /// `run_marks` lists them, sorted by run) and the live executions. Every one of them can change
    /// an answer a reader holds, so each moves the hash.
    pub fn encoded(&self) -> String {
        let (active, runs) = self.observed();
        let inner = self.lock();
        let mut instances = inner
            .dispatch
            .as_ref()
            .map_or_else(Vec::new, |(_, dispatch)| dispatch.instances.clone());
        instances.extend(
            inner
                .native_runs
                .iter()
                .filter(|run| run.ended_at.is_none())
                .map(|run| (run.instance.clone(), "busy".into())),
        );
        instances.sort();
        instances.dedup();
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
    use crate::mars::LOCAL;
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
        runs.dispatch(1, &dispatch("opr-1", "inst-1", None))
            .unwrap();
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
        assert!(
            row.last_event.text().contains("\"kind\": \"tool_call\""),
            "Python's spacing"
        );
    }

    #[test]
    fn native_runs_coexist_with_and_outlive_the_interim_python_snapshot() {
        let runs = Runs::new();
        runs.dispatch(7, &dispatch("opr-python", "inst-python", None))
            .unwrap();

        // Native MARS opens before the durable send gate commits its execution-started act.
        runs.session_asked("inst-native");
        runs.session_opened_on("node-a", "inst-native", "session-native");
        runs.native_started(NativeRun {
            run: "opr-native".into(),
            instance: "inst-native".into(),
            opened_at: 20.0,
            active: ActiveExecution {
                reference: "exe-native".into(),
                participant: "ent-agent".into(),
                conversation: Some("ent-conversation".into()),
                runtime: Some("codex".into()),
                persona: None,
                for_expectation: Some("opr-expectation".into()),
            },
        })
        .unwrap();
        runs.native_performing("opr-native", 21.0).unwrap();
        runs.update_on(
            "node-a",
            "session-native",
            &json!({"sessionUpdate": "agent_message_chunk", "content": {"text": "hi"}}),
            22.0,
        );

        let (active, observed) = runs.observed();
        assert_eq!(active.len(), 2, "interim and native executions coexist");
        let native = observed.get("opr-native").unwrap();
        assert_eq!(native.performing_since, Some(21.0));
        assert_eq!(native.activity.as_deref(), Some("Writing"));
        assert!(native.running);

        runs.client_gone(7);
        let (active, observed) = runs.observed();
        assert_eq!(
            active.as_slice(),
            [ActiveExecution {
                reference: "exe-native".into(),
                participant: "ent-agent".into(),
                conversation: Some("ent-conversation".into()),
                runtime: Some("codex".into()),
                persona: None,
                for_expectation: Some("opr-expectation".into()),
            }]
        );
        assert!(observed.get("opr-python").is_none());
        assert!(observed.get("opr-native").is_some());

        runs.native_ended(
            "opr-native",
            23.0,
            Some(Stored::parse(r#"{"terminal": "reported_done"}"#).unwrap()),
        )
        .unwrap();
        runs.session_closed_on("node-a", "session-native");
        let (active, observed) = runs.observed();
        assert!(active.is_empty());
        let native = observed.get("opr-native").unwrap();
        assert_eq!(native.ended_at, Some(23.0));
        assert!(!native.running);
        assert!(native.outcome.text().contains("reported_done"));
        assert!(runs.native_ended("opr-native", 24.0, None).is_err());
        assert_eq!(
            runs.observed().1.get("opr-native").unwrap().ended_at,
            Some(23.0),
            "a duplicate end cannot rewrite the first observation"
        );
    }

    #[test]
    fn native_recently_ended_runs_are_bounded() {
        let runs = Runs::new();
        for n in 0..(NATIVE_ENDED_KEPT + 6) {
            let run = format!("opr-native-{n}");
            runs.native_started(NativeRun {
                run: run.clone(),
                instance: format!("inst-{n}"),
                opened_at: n as f64,
                active: ActiveExecution {
                    reference: format!("exe-{n}"),
                    participant: "ent-agent".into(),
                    conversation: None,
                    runtime: Some("codex".into()),
                    persona: None,
                    for_expectation: None,
                },
            })
            .unwrap();
            runs.native_ended(&run, n as f64 + 0.5, None).unwrap();
        }
        let (active, observed) = runs.observed();
        assert!(active.is_empty());
        assert_eq!(observed.0.len(), NATIVE_ENDED_KEPT);
        assert!(observed.get("opr-native-5").is_none());
        assert!(observed.get("opr-native-6").is_some());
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
        runs.dispatch(1, &dispatch("opr-1", "inst-1", None))
            .unwrap();
        let (_, observed) = runs.observed();
        assert_eq!(
            observed.get("opr-1").unwrap().activity.as_deref(),
            Some("Writing")
        );
    }

    #[test]
    fn activity_follows_run_feed_s_rules() {
        let mut feed = Feed::default();
        feed.text("message", "", 1.0);
        assert_eq!(feed.activity.as_deref(), Some("Writing"));
        feed.tool(
            &json!({"toolCallId": "a", "title": "Read  AGENTS.md", "status": "in_progress"}),
            2.0,
        );
        assert_eq!(feed.activity.as_deref(), Some("Read AGENTS.md"));
        // Text while a tool runs leaves the tool's words.
        feed.text("message", "", 3.0);
        assert_eq!(feed.activity.as_deref(), Some("Read AGENTS.md"));
        feed.tool(
            &json!({"toolCallId": "b", "title": "Edit x", "status": "pending"}),
            4.0,
        );
        feed.tool(&json!({"toolCallId": "b", "status": "completed"}), 5.0);
        // The finished call was the activity: the one still running is now.
        assert_eq!(feed.activity.as_deref(), Some("Read AGENTS.md"));
        feed.plan(
            &json!({"entries": [{"content": "step two", "status": "in_progress"}]}),
            6.0,
        );
        assert_eq!(
            feed.activity.as_deref(),
            Some("Read AGENTS.md"),
            "a plan never covers a tool"
        );
        feed.tool(&json!({"toolCallId": "a", "status": "completed"}), 7.0);
        feed.plan(
            &json!({"entries": [{"content": "step two", "status": "in_progress"}]}),
            8.0,
        );
        assert_eq!(feed.activity.as_deref(), Some("step two"));
        let long = "x".repeat(200);
        feed.tool(
            &json!({"toolCallId": "c", "title": long, "status": "pending"}),
            9.0,
        );
        let said = feed.activity.clone().unwrap();
        assert_eq!(said.chars().count(), 120);
        assert!(said.ends_with('…'));
    }

    #[test]
    fn a_native_worker_s_start_reads_in_progress_until_its_end_is_reported() {
        let runs = Runs::new();
        runs.dispatch(1, &dispatch("opr-1", "inst-1", None))
            .unwrap();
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
        runs.dispatch(1, &dispatch("opr-1", "inst-1", None))
            .unwrap();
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
        runs.dispatch(1, &dispatch("opr-1", "inst-1", Some(20.0)))
            .unwrap();
        let (_, observed) = runs.observed();
        assert_eq!(observed.get("opr-1").unwrap().ended_at, Some(20.0));
        assert!(
            observed
                .get("opr-1")
                .unwrap()
                .last_event
                .text()
                .contains("permission"),
            "the closed session's last event stays with its run"
        );
    }

    #[test]
    fn a_client_that_goes_takes_its_dispatch_state_and_mars_going_ends_every_session() {
        let runs = Runs::new();
        runs.dispatch(7, &dispatch("opr-1", "inst-1", None))
            .unwrap();
        runs.session_asked("inst-1");
        runs.session_opened("inst-1", "s-1");
        runs.mars_gone();
        assert!(runs.running().is_empty());
        runs.client_gone(8);
        assert_eq!(
            runs.observed().1.0.len(),
            1,
            "another client's going changes nothing"
        );
        runs.client_gone(7);
        assert!(runs.observed().1.0.is_empty());
        assert!(runs.observed().0.is_empty());
    }

    #[test]
    fn sessions_are_held_by_node_and_a_node_going_interrupts_only_its_own() {
        let runs = Runs::new();
        runs.session_asked("inst-local");
        runs.session_opened("inst-local", "s-1");
        runs.session_asked("inst-remote");
        runs.session_opened_on("node-a", "inst-remote", "s-1");
        runs.update_on(
            "node-a",
            "s-1",
            &json!({"sessionUpdate": "agent_message_chunk"}),
            1.0,
        );
        assert_eq!(runs.running(), ["inst-local", "inst-remote"]);
        assert_eq!(runs.node_gone("node-a"), ["s-1"]);
        assert_eq!(runs.running(), ["inst-local"], "the local run goes on");
        let cut = runs.sessions_on("node-a");
        assert_eq!(cut.len(), 1);
        assert!(cut[0].interrupted && !cut[0].open);
        assert!(!runs.sessions_on(LOCAL)[0].interrupted);
        assert!(runs.sessions_on(LOCAL)[0].open);
        assert_eq!(runs.cut_off("s-1").as_deref(), Some("node-a"));
        runs.mars_gone();
        assert!(runs.running().is_empty());
        assert!(
            !runs.sessions_on(LOCAL)[0].interrupted,
            "the front's own MARS: as before nodes"
        );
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
        runs.dispatch(1, &dispatch("opr-1", "inst-1", None))
            .unwrap();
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
        assert_eq!(
            (flag.text(), held),
            (r#"{"phase": "draining", "since": 1.5}"#, 0)
        );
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
        assert_eq!(
            row.tooling.as_ref().unwrap().text(),
            r#"{"z": 1, "a": [1.10]}"#
        );
        assert_eq!(row.permission.text(), r#"{"form": "f", "asked_at": 3.25}"#);
        assert!(row.consent_applied.is_none());
        let text = r#"{"runs": [{"run": "opr-2", "instance": "i", "opened_at": 1.0, "performing_since": null, "ended_at": null, "stop": null, "outcome": null, "consent_applied": null}]}"#;
        runs.dispatch(1, text).unwrap();
        let (_, observed) = runs.observed();
        assert_eq!(
            observed
                .get("opr-2")
                .unwrap()
                .consent_applied
                .as_ref()
                .unwrap()
                .text(),
            "null"
        );
        assert!(row.last_event.is_null());
    }
}
