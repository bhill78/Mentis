//! Contract-complete run-end records derived from retained native ACP evidence.
//!
//! This does not post a reply and never claims completion. A successful caller first commits or
//! identifies the one reply Turn, then supplies it here. Unknown provider/model/effort observations
//! stay explicit `null` with reasons; they are not inferred from what was requested. Tool evidence
//! retains id/title/status metadata, native workers, and open-at-end state, and reasoning text is
//! counted rather than recorded. Full usage and telemetry parity matches Python's dispatch oracle.

use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::ActRecord;
use serde_json::{Map, Value};

use super::{DeliveryState, NativeOutcome};

#[derive(Clone, Debug)]
pub struct EndIdentity {
    actor: String,
    conversation: String,
    request_turn: String,
    request: String,
    start: String,
    instance: String,
    runtime: String,
    node: String,
    requested_model: Py,
    requested_effort: Py,
}

#[derive(Clone, Debug)]
pub struct Boundary {
    pub id: String,
    pub at: f64,
}

impl EndIdentity {
    pub fn from_start(start: &ActRecord) -> Result<Self, String> {
        if start.act != "execution-started" || start.id.is_empty() {
            return Err("native end evidence needs its execution-started act".into());
        }
        let detail = object(start.detail.as_ref(), "execution-started detail")?;
        let node = match get(detail, "node") {
            None | Some(Py::None) => super::LOCAL.into(),
            Some(Py::Str(node)) if !node.is_empty() => node.clone(),
            Some(_) => return Err("execution-started detail.node must be a node name".into()),
        };
        Ok(EndIdentity {
            actor: required(&start.actor, "start.actor")?.into(),
            conversation: required_opt(start.conversation.as_deref(), "start.conversation")?.into(),
            request_turn: required_opt(start.turn.as_deref(), "start.turn")?.into(),
            request: required_opt(start.caused_by.as_deref(), "start.caused_by")?.into(),
            start: start.id.clone(),
            instance: required_opt(start.execution.as_deref(), "start.execution")?.into(),
            runtime: required_opt(start.runtime.as_deref(), "start.runtime")?.into(),
            node,
            requested_model: get(detail, "requested_model").cloned().unwrap_or(Py::None),
            requested_effort: get(detail, "requested_effort").cloned().unwrap_or(Py::None),
        })
    }

    pub fn returned(
        &self,
        boundary: Boundary,
        reply_turn: impl Into<String>,
        response_owner: impl Into<String>,
        outcome: &NativeOutcome,
        continuity: Option<&super::continuity::Decision>,
    ) -> Result<ActRecord, String> {
        let reply_turn = reply_turn.into();
        let response_owner = response_owner.into();
        if boundary.id.is_empty() || !boundary.at.is_finite() {
            return Err("a native returned boundary needs its id and finite clock".into());
        }
        if reply_turn.is_empty() || response_owner.is_empty() {
            return Err("result-returned needs its reply Turn and response owner".into());
        }
        if outcome.delivery.state != DeliveryState::Supplied || outcome.error.is_some() {
            return Err("a native outcome that was not supplied ends as delivery-failed".into());
        }
        self.matches(outcome)?;
        let measured = Measured::from(outcome);
        let (obs_model, obs_model_how, obs_model_why_not) = observed_model_facts(outcome);
        let (obs_effort, obs_effort_why_not) = observed_effort_facts(outcome);
        let mut detail = dict([
            ("requested_model", self.requested_model.clone()),
            ("requested_effort", self.requested_effort.clone()),
            ("reasoning_items", Py::int(measured.reasoning_items)),
            ("tool_calls", Py::List(measured.tool_calls.clone())),
            ("tool_calls_observable", Py::Bool(true)),
            ("timing", timing_facts(&measured, outcome, boundary.at)),
            ("observed_model", obs_model),
            ("observed_model_how", obs_model_how),
            ("observed_model_why_not", obs_model_why_not),
            ("observed_effort", obs_effort),
            ("observed_effort_why_not", obs_effort_why_not),
            (
                "session_ref",
                outcome.session.clone().map_or(Py::None, Py::str),
            ),
            ("observed_provider", Py::None),
            (
                "observed_provider_how",
                Py::str(
                    "looked up in the local catalogue by the observed model slug; no runtime reports the provider that served a run",
                ),
            ),
            ("reply_turn", Py::str(&reply_turn)),
            ("response_owner", Py::str(response_owner)),
            ("collected_text", Py::str(measured.text.clone())),
        ]);
        if !measured.native_workers.is_empty() {
            detail.set("native_workers", Py::List(measured.native_workers.clone()));
        }
        if let Some(session) = runtime_session_facts(outcome, &self.runtime) {
            detail.set("runtime_session", session);
        }
        if let Some(audit) = audit_facts(outcome) {
            detail.set("audit", audit);
        }
        if let Some(usage) = get_usage(outcome) {
            apply_usage_facts(&mut detail, usage);
        }
        let kept = runtime_evidence(outcome, boundary.at);
        if !matches!(&kept, Py::Dict(fields) if fields.is_empty()) {
            detail.set("runtime_evidence", kept);
        }
        if let Some(continuity) = continuity {
            for (key, value) in super::continuity::returned_facts(continuity, outcome) {
                detail.set(key, value);
            }
        }
        Ok(ActRecord {
            id: boundary.id,
            at: boundary.at,
            actor: self.actor.clone(),
            act: "result-returned".into(),
            conversation: Some(self.conversation.clone()),
            turn: Some(reply_turn.clone()),
            execution: Some(self.instance.clone()),
            runtime: Some(self.runtime.clone()),
            caused_by: Some(self.start.clone()),
            because: Some("the native run supplied an answer boundary".into()),
            detail: Some(detail),
            ..ActRecord::default()
        })
    }

    pub fn failed(
        &self,
        boundary: Boundary,
        outcome: &NativeOutcome,
        continuity: Option<&super::continuity::Decision>,
    ) -> Result<ActRecord, String> {
        self.failed_with_answer(boundary, None, None, outcome, continuity)
    }

    pub fn failed_answered(
        &self,
        boundary: Boundary,
        reply_turn: impl Into<String>,
        response_owner: impl Into<String>,
        outcome: &NativeOutcome,
        continuity: Option<&super::continuity::Decision>,
    ) -> Result<ActRecord, String> {
        self.failed_with_answer(
            boundary,
            Some(reply_turn.into()),
            Some(response_owner.into()),
            outcome,
            continuity,
        )
    }

    fn failed_with_answer(
        &self,
        boundary: Boundary,
        reply_turn: Option<String>,
        response_owner: Option<String>,
        outcome: &NativeOutcome,
        continuity: Option<&super::continuity::Decision>,
    ) -> Result<ActRecord, String> {
        if boundary.id.is_empty() || !boundary.at.is_finite() {
            return Err("a native failed boundary needs its id and finite clock".into());
        }
        self.matches(outcome)?;
        let measured = Measured::from(outcome);
        let (obs_model, obs_model_how, obs_model_why_not) = observed_model_facts(outcome);
        let (obs_effort, obs_effort_why_not) = observed_effort_facts(outcome);
        let error = outcome.error.as_ref().map_or(Py::None, |error| {
            dict([
                ("kind", Py::str(kind_word(&error.kind))),
                ("phase", Py::str(error.phase)),
                ("message", Py::str(&error.message)),
            ])
        });
        let mut detail = dict([
            ("run", Py::str(&self.start)),
            ("request", Py::str(&self.request)),
            ("request_turn", Py::str(&self.request_turn)),
            ("reply_turn", reply_turn.map_or(Py::None, Py::str)),
            ("response_owner", response_owner.map_or(Py::None, Py::str)),
            ("collected_text", Py::str(measured.text.clone())),
            ("terminal", Py::str(failed_terminal(outcome))),
            ("error", error),
            ("timing", timing_facts(&measured, outcome, boundary.at)),
            ("requested_model", self.requested_model.clone()),
            ("requested_effort", self.requested_effort.clone()),
            ("reasoning_items", Py::int(measured.reasoning_items)),
            ("observed_model", obs_model),
            ("observed_model_how", obs_model_how),
            ("observed_model_why_not", obs_model_why_not),
            ("observed_effort", obs_effort),
            ("observed_effort_why_not", obs_effort_why_not),
            (
                "selected",
                dict([
                    ("runtime", Py::str(&self.runtime)),
                    ("model", self.requested_model.clone()),
                    ("effort", self.requested_effort.clone()),
                ]),
            ),
            ("tool_calls_observable", Py::Bool(true)),
        ]);
        if let Some(error) = outcome.error.as_ref() {
            detail.set(
                "failure_classification",
                Py::str(failure_classification(&error.kind)),
            );
            if let Some(terminated) = terminated_by(&error.kind) {
                detail.set("terminated_by", Py::str(terminated));
            }
        }
        if !measured.tool_calls.is_empty() {
            detail.set("tool_calls", Py::List(measured.tool_calls.clone()));
        }
        if !measured.native_workers.is_empty() {
            detail.set("native_workers", Py::List(measured.native_workers.clone()));
        }
        if let Some(audit) = audit_facts(outcome) {
            detail.set("audit", audit);
        }
        if let Some(session) = runtime_session_facts(outcome, &self.runtime) {
            detail.set("runtime_session", session);
        }
        if let Some(usage) = get_usage(outcome) {
            apply_usage_facts(&mut detail, usage);
        }
        let kept = runtime_evidence(outcome, boundary.at);
        if !matches!(&kept, Py::Dict(fields) if fields.is_empty()) {
            detail.set("runtime_evidence", kept);
        }
        if let Some(continuity) = continuity {
            for (key, value) in super::continuity::returned_facts(continuity, outcome) {
                detail.set(key, value);
            }
        }
        Ok(ActRecord {
            id: boundary.id,
            at: boundary.at,
            actor: self.actor.clone(),
            act: "delivery-failed".into(),
            conversation: Some(self.conversation.clone()),
            turn: Some(self.request_turn.clone()),
            execution: Some(self.instance.clone()),
            runtime: Some(self.runtime.clone()),
            caused_by: Some(self.start.clone()),
            because: outcome
                .error
                .as_ref()
                .map(|error| error.message.clone())
                .or_else(|| outcome.delivery.detail.clone())
                .or_else(|| {
                    Some(format!(
                        "native delivery ended {:?}",
                        outcome.delivery.state
                    ))
                }),
            detail: Some(detail),
            ..ActRecord::default()
        })
    }

    fn matches(&self, outcome: &NativeOutcome) -> Result<(), String> {
        if outcome.instance != self.instance
            || outcome.placement.runtime != self.runtime
            || outcome.placement.node != self.node
        {
            Err("native outcome identity does not match its durable start".into())
        } else {
            Ok(())
        }
    }
}

fn failed_terminal(outcome: &NativeOutcome) -> &'static str {
    match outcome.error.as_ref().map(|error| &error.kind) {
        Some(super::NativeErrorKind::Cancelled) => "cancelled",
        Some(super::NativeErrorKind::Timeout) => "stopped_at_deadline",
        Some(super::NativeErrorKind::Interrupted | super::NativeErrorKind::StalePlacement) => {
            "interrupted"
        }
        _ => "failed",
    }
}

fn failure_classification(kind: &super::NativeErrorKind) -> &'static str {
    match kind {
        super::NativeErrorKind::RateLimited => "quota",
        super::NativeErrorKind::AuthRequired => "auth_required",
        super::NativeErrorKind::Cancelled => "cancelled",
        super::NativeErrorKind::Timeout => "timeout",
        super::NativeErrorKind::Interrupted | super::NativeErrorKind::StalePlacement => {
            "interrupted"
        }
        super::NativeErrorKind::BackendUnavailable => "backend_unavailable",
        super::NativeErrorKind::AdmissionRefused => "admission_refused",
        _ => "failed",
    }
}

fn terminated_by(kind: &super::NativeErrorKind) -> Option<&'static str> {
    match kind {
        super::NativeErrorKind::Cancelled => Some("user"),
        super::NativeErrorKind::Timeout => Some("timeout"),
        _ => None,
    }
}

/// The enum's serde word (snake_case), as Python's `error_kind` reads: `auth_required`,
/// `backend_unavailable`, never a debug rendering.
fn kind_word(kind: &super::NativeErrorKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{kind:?}").to_lowercase())
}

/// The `runtime_evidence` of a native failure: the runtime's own kind and message, its session,
/// and the quota reset it reported (`retryAfterSeconds`, as an absolute time, as Python's
/// `_resets_at`). Only what was observed; nothing is inferred.
fn runtime_evidence(outcome: &NativeOutcome, ended_at: f64) -> Py {
    let mut evidence = Vec::new();
    if let Some(error) = outcome.error.as_ref() {
        evidence.push(("error_kind".into(), Py::str(kind_word(&error.kind))));
        evidence.push(("error".into(), Py::str(&error.message)));
        let retry_after = error
            .raw
            .as_ref()
            .and_then(|raw| {
                raw.pointer("/error/data/retryAfterSeconds")
                    .or_else(|| raw.pointer("/error/data/mars/retryAfterSeconds"))
                    .or_else(|| raw.pointer("/data/mars/retryAfterSeconds"))
            })
            .and_then(Value::as_f64)
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0);
        if let Some(seconds) = retry_after {
            evidence.push(("retry_after_s".into(), Py::Float(seconds)));
            evidence.push(("resets_at".into(), Py::Float(ended_at + seconds)));
        }
        if let Some(denied) = error
            .raw
            .as_ref()
            .and_then(|raw| {
                raw.pointer("/error/data/mars/deniedActions")
                    .or_else(|| raw.pointer("/data/mars/deniedActions"))
            })
            .and_then(Value::as_array)
        {
            if !denied.is_empty() {
                evidence.push(("denied".into(), json_to_py(&Value::Array(denied.clone()))));
            }
        }
    }
    if let Some(session) = outcome.session.as_ref() {
        evidence.push(("session_id".into(), Py::str(session)));
    }
    Py::Dict(evidence)
}

fn get_meta(value: &Option<Value>) -> Option<&serde_json::Map<String, Value>> {
    let val = value.as_ref()?;
    val.pointer("/result/_meta")
        .or_else(|| val.pointer("/_meta"))
        .or_else(|| val.pointer("/result/field_meta"))
        .or_else(|| val.pointer("/field_meta"))
        .and_then(Value::as_object)
}

fn get_usage<'a>(outcome: &'a NativeOutcome) -> Option<&'a serde_json::Map<String, Value>> {
    if let Some(meta) = get_meta(&outcome.answer) {
        if let Some(usage) = meta.get("mars/usage").and_then(Value::as_object) {
            return Some(usage);
        }
    }
    if let Some(usage) = outcome
        .answer
        .as_ref()
        .and_then(|a| a.get("usage"))
        .and_then(Value::as_object)
    {
        return Some(usage);
    }
    for update in outcome.updates.iter().rev() {
        let payload = update
            .message
            .pointer("/params/update")
            .unwrap_or(&update.message);
        if payload.get("sessionUpdate").and_then(Value::as_str) == Some("usage_update") {
            if let Some(obj) = payload.as_object() {
                return Some(obj);
            }
        }
    }
    None
}

fn apply_usage_facts(detail: &mut Py, usage: &serde_json::Map<String, Value>) {
    let (used, size) = if let Some(context) = usage.get("context").and_then(Value::as_object) {
        (
            context.get("used").and_then(Value::as_f64),
            context.get("size").and_then(Value::as_f64),
        )
    } else {
        (
            usage.get("used").and_then(Value::as_f64),
            usage.get("size").and_then(Value::as_f64),
        )
    };
    if let Some(used) = used {
        detail.set("context_used", Py::Float(used));
    }
    if let Some(size) = size {
        detail.set("context_size", Py::Float(size));
    }

    let turn = usage
        .get("turn")
        .and_then(Value::as_object)
        .unwrap_or(usage);

    let cost = turn
        .get("cost")
        .or_else(|| usage.get("cost"))
        .and_then(Value::as_object);
    if let Some(cost) = cost {
        if let Some(amount) = cost.get("amount").and_then(Value::as_f64) {
            let mut fields = vec![("amount".into(), Py::Float(amount))];
            if let Some(currency) = cost.get("currency").and_then(Value::as_str) {
                fields.push(("currency".into(), Py::str(currency)));
            }
            detail.set("cost", Py::Dict(fields));
        }
    }

    if let Some(tokens) = turn.get("tokens").and_then(Value::as_object) {
        if !tokens.is_empty() {
            detail.set("tokens", json_to_py(&Value::Object(tokens.clone())));
            if let Some(cover) = turn.get("tokens_cover").and_then(Value::as_str) {
                detail.set("tokens_cover", Py::str(cover));
            }
        }
    }

    if let Some(by_model) = turn.get("by_model").and_then(Value::as_array) {
        if !by_model.is_empty() {
            let rows: Vec<Py> = by_model
                .iter()
                .filter(|v| v.is_object())
                .take(20)
                .map(json_to_py)
                .collect();
            detail.set("tokens_by_model", Py::List(rows));
        }
    }

    for (k, v) in usage {
        if matches!(
            k.as_str(),
            "used"
                | "size"
                | "turn"
                | "cost"
                | "tokens"
                | "tokens_cover"
                | "by_model"
                | "context"
                | "how"
                | "model"
                | "effort"
        ) {
            continue;
        }
        match v {
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    detail.set(k, Py::int(i));
                } else if let Some(f) = n.as_f64() {
                    detail.set(k, Py::Float(f));
                }
            }
            Value::String(s) => {
                detail.set(k, Py::str(s));
            }
            _ => {}
        }
    }
}

fn observed_model_facts(outcome: &NativeOutcome) -> (Py, Py, Py) {
    if let Some(usage) = get_usage(outcome) {
        let turn = usage
            .get("turn")
            .and_then(Value::as_object)
            .unwrap_or(usage);
        if let Some(by_model) = turn.get("by_model").and_then(Value::as_array) {
            if let Some(first) = by_model
                .first()
                .and_then(|v| v.get("model"))
                .and_then(Value::as_str)
            {
                if !first.is_empty() {
                    return (
                        Py::str(first),
                        Py::str("reported by the provider"),
                        Py::None,
                    );
                }
            }
        }
        if let Some(m) = usage.get("model").and_then(Value::as_str) {
            if !m.is_empty() {
                return (
                    Py::str(m),
                    Py::str("reported by the provider"),
                    Py::None,
                );
            }
        }
    }
    if let Some(meta) = get_meta(&outcome.answer).or_else(|| get_meta(&outcome.opened)) {
        if let Some(tooling) = meta.get("mars/tooling").and_then(Value::as_object) {
            if let Some(model_obj) = tooling.get("model").and_then(Value::as_object) {
                if model_obj.get("by").and_then(Value::as_str) != Some("mentis") {
                    if let Some(id) = model_obj.get("id").and_then(Value::as_str) {
                        if !id.is_empty() {
                            return (
                                Py::str(id),
                                Py::str("declared by MARS"),
                                Py::None,
                            );
                        }
                    }
                }
            }
        }
    }
    (
        Py::None,
        Py::str("the native ACP outcome did not report a provider model observation"),
        Py::str("no provider model observation was retained"),
    )
}

fn observed_effort_facts(outcome: &NativeOutcome) -> (Py, Py) {
    if let Some(usage) = get_usage(outcome) {
        if let Some(effort) = usage.get("effort").and_then(Value::as_str) {
            if !effort.is_empty() {
                return (Py::str(effort), Py::None);
            }
        }
    }
    if let Some(meta) = get_meta(&outcome.answer) {
        if let Some(effort) = meta.get("mars/effort").and_then(Value::as_str) {
            if !effort.is_empty() {
                return (Py::str(effort), Py::None);
            }
        }
    }
    (
        Py::None,
        Py::str("no provider effort observation was retained"),
    )
}

fn runtime_session_facts(outcome: &NativeOutcome, runtime: &str) -> Option<Py> {
    let meta = get_meta(&outcome.answer).or_else(|| get_meta(&outcome.opened))?;
    let resume = meta.get("mars/resume").and_then(Value::as_object)?;
    let token = resume.get("token").and_then(Value::as_str)?;
    if token.is_empty() {
        return None;
    }
    let supported = resume
        .get("supported")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Some(pyjson::dict([
        ("token", Py::str(token)),
        ("backend", Py::str(runtime)),
        ("supported", Py::Bool(supported)),
    ]))
}

fn audit_facts(outcome: &NativeOutcome) -> Option<Py> {
    let meta = get_meta(&outcome.answer).or_else(|| get_meta(&outcome.opened))?;
    let audit = meta.get("mars/audit").or_else(|| meta.get("audit"))?;
    Some(json_to_py(audit))
}

fn timing_facts(measured: &Measured, outcome: &NativeOutcome, ended_at: f64) -> Py {
    let mut timing = vec![
        (
            "first_update_at".into(),
            measured.first_update.map_or(Py::None, Py::Float),
        ),
        (
            "last_update_at".into(),
            measured.last_update.map_or(Py::None, Py::Float),
        ),
        ("ended_at".into(), Py::Float(ended_at)),
    ];
    if let Some(sent) = outcome.delivery.sent_at {
        timing.push(("prompt_sent".into(), Py::Float(sent)));
    }
    if let Some(ack) = outcome.delivery.acknowledged_at {
        timing.push(("prompt_supplied".into(), Py::Float(ack)));
    }
    if let Some(meta) = get_meta(&outcome.answer) {
        if let Some(mars_timing) = meta.get("mars/timing").and_then(Value::as_object) {
            timing.push(("mars".into(), json_to_py(&Value::Object(mars_timing.clone()))));
        }
    }
    Py::Dict(timing)
}

struct ToolCallItem {
    id: String,
    title: String,
    kind: Option<String>,
    status: Option<String>,
    parent: Option<String>,
    worker: Option<Map<String, Value>>,
    worker_done: bool,
    open_at_end: bool,
}

struct Measured {
    text: String,
    reasoning_items: usize,
    tool_calls: Vec<Py>,
    native_workers: Vec<Py>,
    first_update: Option<f64>,
    last_update: Option<f64>,
}

impl Measured {
    fn from(outcome: &NativeOutcome) -> Self {
        let mut text = String::new();
        let mut reasoning_items = 0;
        let mut tool_calls_map: Vec<ToolCallItem> = Vec::new();
        for update in &outcome.updates {
            let payload = update
                .message
                .pointer("/params/update")
                .unwrap_or(&update.message);
            let session_update = payload.get("sessionUpdate").and_then(Value::as_str);
            match session_update {
                Some("agent_message_chunk") => {
                    if let Some(chunk) = payload.pointer("/content/text").and_then(Value::as_str) {
                        text.push_str(chunk);
                    }
                }
                Some("agent_thought_chunk") => reasoning_items += 1,
                Some(kind) if kind.starts_with("tool_call") => {
                    let tool_id = payload
                        .get("toolCallId")
                        .or_else(|| payload.get("tool_call_id"))
                        .or_else(|| payload.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if tool_id.is_empty() {
                        continue;
                    }
                    let meta = payload.get("_meta").or_else(|| payload.get("field_meta"));
                    let tool_meta = meta.and_then(|m| m.get("mars/tool"));
                    let parent = tool_meta
                        .and_then(|t| t.get("parent"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let worker_val = tool_meta
                        .and_then(|t| t.get("worker"))
                        .and_then(Value::as_object);

                    let idx = tool_calls_map.iter().position(|c| c.id == tool_id);
                    let pos = match idx {
                        Some(i) => i,
                        None => {
                            tool_calls_map.push(ToolCallItem {
                                id: tool_id.to_owned(),
                                title: String::new(),
                                kind: None,
                                status: None,
                                parent: None,
                                worker: None,
                                worker_done: false,
                                open_at_end: false,
                            });
                            tool_calls_map.len() - 1
                        }
                    };
                    let mut completed_agent_id = None;
                    {
                        let call = &mut tool_calls_map[pos];
                        if let Some(t) = payload.get("title").and_then(Value::as_str) {
                            call.title = t.to_owned();
                        }
                        if let Some(k) = payload.get("kind").and_then(Value::as_str) {
                            call.kind = Some(k.to_owned());
                        }
                        if let Some(s) = payload.get("status").and_then(Value::as_str) {
                            call.status = Some(s.to_owned());
                        }
                        if let Some(p) = parent {
                            call.parent = Some(p);
                        }
                        if let Some(w) = worker_val {
                            let existing = call.worker.get_or_insert_with(Map::new);
                            for (k, v) in w {
                                existing.insert(k.clone(), v.clone());
                            }
                        }

                        if let Some(worker) = call.worker.as_ref() {
                            let event = worker.get("event").and_then(Value::as_str);
                            let agent_id = worker.get("agent_id").and_then(Value::as_str);
                            if event == Some("completed") {
                                completed_agent_id = agent_id.map(str::to_owned);
                                call.worker = None;
                            } else if matches!(event, Some("started" | "launched"))
                                && call.status.as_deref() != Some("failed")
                                && !call.worker_done
                            {
                                call.status = Some("in_progress".into());
                            }
                        }
                    }

                    if let Some(agent_id_owned) = completed_agent_id {
                        if let Some(target) = tool_calls_map.iter_mut().find(|c| {
                            c.id != tool_id
                                && c.worker
                                    .as_ref()
                                    .and_then(|w| w.get("agent_id"))
                                    .and_then(Value::as_str)
                                    == Some(agent_id_owned.as_str())
                                && c.worker
                                    .as_ref()
                                    .and_then(|w| w.get("event"))
                                    .and_then(Value::as_str)
                                    == Some("started")
                        }) {
                            target.status = Some("completed".into());
                            target.worker_done = true;
                        }
                    }
                }
                _ => {}
            }
        }

        for call in &mut tool_calls_map {
            if matches!(
                call.status.as_deref(),
                None | Some("pending" | "in_progress")
            ) {
                call.open_at_end = true;
            }
        }

        let mut tool_calls = Vec::new();
        let mut native_workers = Vec::new();
        for call in &tool_calls_map {
            let mut fields = vec![
                ("tool_call_id".into(), Py::str(&call.id)),
                ("id".into(), Py::str(&call.id)),
                ("title".into(), Py::str(&call.title)),
                (
                    "status".into(),
                    call.status.as_deref().map_or(Py::None, Py::str),
                ),
            ];
            if let Some(kind) = &call.kind {
                fields.push(("kind".into(), Py::str(kind)));
            }
            if let Some(parent) = &call.parent {
                fields.push(("parent".into(), Py::str(parent)));
            }
            if let Some(worker) = &call.worker {
                fields.push(("worker".into(), json_to_py(&Value::Object(worker.clone()))));
            }
            if call.open_at_end {
                fields.push(("open_at_end".into(), Py::Bool(true)));
            }
            tool_calls.push(Py::Dict(fields));

            if let Some(worker) = &call.worker {
                let calls_seen = tool_calls_map
                    .iter()
                    .filter(|c| c.parent.as_deref() == Some(&call.id))
                    .count();
                let mut worker_fields = vec![
                    ("call".into(), Py::str(&call.id)),
                    ("title".into(), Py::str(&call.title)),
                    (
                        "status".into(),
                        call.status.as_deref().map_or(Py::None, Py::str),
                    ),
                ];
                if call.open_at_end {
                    worker_fields.push(("open_at_end".into(), Py::Bool(true)));
                }
                if let Some(parent) = &call.parent {
                    worker_fields.push(("parent".into(), Py::str(parent)));
                }
                for key in &[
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
                ] {
                    if let Some(val) = worker.get(*key) {
                        if !val.is_null() && !val.is_boolean() {
                            worker_fields.push(((*key).into(), json_to_py(val)));
                        }
                    }
                }
                worker_fields.push(("calls_seen".into(), Py::int(calls_seen)));
                native_workers.push(Py::Dict(worker_fields));
            }
        }
        if native_workers.len() > 50 {
            native_workers.truncate(50);
        }

        Measured {
            text,
            reasoning_items,
            tool_calls,
            native_workers,
            first_update: outcome.updates.first().map(|update| update.at),
            last_update: outcome.updates.last().map(|update| update.at),
        }
    }
}

fn json_to_py(value: &Value) -> Py {
    match value {
        Value::Null => Py::None,
        Value::Bool(b) => Py::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Py::int(i)
            } else if let Some(u) = n.as_u64() {
                Py::int(u)
            } else if let Some(f) = n.as_f64() {
                Py::Float(f)
            } else {
                Py::Int(n.to_string())
            }
        }
        Value::String(s) => Py::str(s),
        Value::Array(arr) => Py::List(arr.iter().map(json_to_py).collect()),
        Value::Object(obj) => {
            Py::Dict(obj.iter().map(|(k, v)| (k.clone(), json_to_py(v))).collect())
        }
    }
}

fn required<'a>(value: &'a str, name: &str) -> Result<&'a str, String> {
    if value.is_empty() {
        Err(format!("{name} is required"))
    } else {
        Ok(value)
    }
}

fn required_opt<'a>(value: Option<&'a str>, name: &str) -> Result<&'a str, String> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{name} is required"))
}

fn object<'a>(value: Option<&'a Py>, name: &str) -> Result<&'a [(String, Py)], String> {
    match value {
        Some(Py::Dict(fields)) => Ok(fields),
        _ => Err(format!("{name} must be an object")),
    }
}

fn get<'a>(fields: &'a [(String, Py)], name: &str) -> Option<&'a Py> {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::mars::{DeliveryEvidence, Placement, TimedUpdate};

    fn start() -> ActRecord {
        ActRecord {
            id: "opr-start".into(),
            actor: "ent-participant".into(),
            act: "execution-started".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-request-turn".into()),
            execution: Some("exe-native".into()),
            runtime: Some("codex".into()),
            caused_by: Some("opr-work".into()),
            detail: Some(dict([
                ("requested_model", Py::str("gpt")),
                ("requested_effort", Py::str("high")),
                ("node", Py::str("node-a")),
            ])),
            ..ActRecord::default()
        }
    }

    fn outcome(state: DeliveryState) -> NativeOutcome {
        NativeOutcome {
            instance: "exe-native".into(),
            placement: Placement {
                node: "node-a".into(),
                runtime: "codex".into(),
                generation: 1,
            },
            session: Some("session-a".into()),
            opened: Some(json!({"sessionId": "session-a"})),
            updates: vec![
                TimedUpdate {
                    at: 10.0,
                    message: json!({"params": {"update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": "hello "}
                    }}}),
                },
                TimedUpdate {
                    at: 11.0,
                    message: json!({"params": {"update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "content": {"type": "text", "text": "private"}
                    }}}),
                },
                TimedUpdate {
                    at: 12.0,
                    message: json!({"params": {"update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "call-a", "title": "Read"
                    }}}),
                },
                TimedUpdate {
                    at: 13.0,
                    message: json!({"params": {"update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": "world"}
                    }}}),
                },
            ],
            answer: Some(json!({"result": {"stopReason": "end_turn"}})),
            delivery: DeliveryEvidence {
                state,
                reservation: Some(json!({"id": "reservation"})),
                detail: None,
                acknowledged: true,
                sent_at: Some(11.0),
                acknowledged_at: Some(12.0),
            },
            error: None,
            cleanup_error: None,
            acknowledged: true,
            channel_truncated: 0,
            retention_truncated: 0,
        }
    }

    #[test]
    fn a_native_failure_records_runtime_evidence_for_selection_holds() {
        let identity = EndIdentity::from_start(&start()).unwrap();
        let mut auth = outcome(DeliveryState::Failed);
        auth.error = Some(super::super::NativeError {
            kind: super::super::NativeErrorKind::AuthRequired,
            phase: "prompt",
            message: "Authentication required".into(),
            raw: Some(json!({"error": {"code": -32000, "message": "Authentication required"}})),
        });
        let failed = identity
            .failed(
                Boundary {
                    id: "opr-auth".into(),
                    at: 20.0,
                },
                &auth,
                None,
            )
            .unwrap();
        let detail = object(failed.detail.as_ref(), "detail").unwrap();
        let evidence = get(detail, "runtime_evidence").expect("runtime_evidence");
        assert_eq!(
            evidence.get("error_kind").and_then(Py::as_str),
            Some("auth_required")
        );
        assert_eq!(
            evidence.get("session_id").and_then(Py::as_str),
            Some("session-a")
        );
        assert_eq!(failed.because.as_deref(), Some("Authentication required"));
        let error = get(detail, "error").expect("error");
        assert_eq!(error.get("kind").and_then(Py::as_str), Some("auth_required"));
        assert_eq!(
            get(detail, "failure_classification").and_then(Py::as_str),
            Some("auth_required")
        );

        let mut limited = outcome(DeliveryState::Failed);
        limited.error = Some(super::super::NativeError {
            kind: super::super::NativeErrorKind::RateLimited,
            phase: "prompt",
            message: "rate limited".into(),
            raw: Some(json!({"error": {"message": "rate limited",
                                       "data": {"mars": {"kind": "rate_limited"},
                                                "retryAfterSeconds": 90}}})),
        });
        let failed = identity
            .failed(
                Boundary {
                    id: "opr-quota".into(),
                    at: 30.0,
                },
                &limited,
                None,
            )
            .unwrap();
        let detail = object(failed.detail.as_ref(), "detail").unwrap();
        let evidence = get(detail, "runtime_evidence").expect("runtime_evidence");
        assert_eq!(
            evidence.get("error_kind").and_then(Py::as_str),
            Some("rate_limited")
        );
        assert_eq!(
            evidence.get("resets_at"),
            Some(&Py::Float(120.0)),
            "resets_at is the absolute time Python's `_resets_at` computes"
        );
        assert_eq!(
            get(detail, "failure_classification").and_then(Py::as_str),
            Some("quota")
        );

        let quiet = identity
            .failed(
                Boundary {
                    id: "opr-quiet".into(),
                    at: 31.0,
                },
                &{
                    let mut outcome = outcome(DeliveryState::Failed);
                    outcome.session = None;
                    outcome
                },
                None,
            )
            .unwrap();
        let detail = object(quiet.detail.as_ref(), "detail").unwrap();
        assert!(
            get(detail, "runtime_evidence").is_none(),
            "an empty evidence set is omitted, as Python omits it"
        );
    }

    #[test]
    fn full_execution_telemetry_parity_for_returned_and_failed() {
        let identity = EndIdentity::from_start(&start()).unwrap();
        let mut rich = outcome(DeliveryState::Supplied);
        rich.updates = vec![
            TimedUpdate {
                at: 10.0,
                message: json!({"params": {"update": {
                    "sessionUpdate": "agent_thought_chunk",
                    "content": {"type": "text", "text": "planning"}
                }}}),
            },
            TimedUpdate {
                at: 10.5,
                message: json!({"params": {"update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-worker-1",
                    "title": "Launch Subagent",
                    "status": "in_progress",
                    "_meta": {
                        "mars/tool": {
                            "worker": {
                                "event": "started",
                                "agent_id": "worker-abc",
                                "agent_type": "researcher",
                                "description": "research things"
                            }
                        }
                    }
                }}}),
            },
            TimedUpdate {
                at: 11.0,
                message: json!({"params": {"update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-child-1",
                    "title": "Read File",
                    "status": "completed",
                    "_meta": {
                        "mars/tool": {
                            "parent": "call-worker-1"
                        }
                    }
                }}}),
            },
            TimedUpdate {
                at: 12.0,
                message: json!({"params": {"update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-worker-done",
                    "title": "Worker Done",
                    "status": "completed",
                    "_meta": {
                        "mars/tool": {
                            "worker": {
                                "event": "completed",
                                "agent_id": "worker-abc"
                            }
                        }
                    }
                }}}),
            },
            TimedUpdate {
                at: 13.0,
                message: json!({"params": {"update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "all done"}
                }}}),
            },
        ];
        rich.answer = Some(json!({
            "result": {
                "stopReason": "end_turn",
                "_meta": {
                    "mars/usage": {
                        "tokens": {"input": 100, "output": 50},
                        "tokens_cover": "main_conversation_only",
                        "by_model": [{"model": "claude-3-opus", "tokens": {"input": 100, "output": 50}}],
                        "cost": {"amount": 0.015, "currency": "USD"},
                        "context": {"used": 2048, "size": 200000}
                    },
                    "mars/resume": {
                        "token": "tok-123",
                        "supported": true
                    },
                    "mars/timing": {
                        "server_duration_ms": 1500
                    }
                }
            }
        }));

        let returned = identity
            .returned(
                Boundary {
                    id: "opr-ret-rich".into(),
                    at: 14.0,
                },
                "ent-reply-1",
                "dispatch-completion",
                &rich,
                None,
            )
            .unwrap();

        let detail = object(returned.detail.as_ref(), "detail").unwrap();
        // Observed model from usage
        assert_eq!(
            get(detail, "observed_model").and_then(Py::as_str),
            Some("claude-3-opus")
        );
        assert_eq!(
            get(detail, "observed_model_how").and_then(Py::as_str),
            Some("reported by the provider")
        );
        // Telemetry usage facts
        assert_eq!(get(detail, "context_used"), Some(&Py::Float(2048.0)));
        assert_eq!(get(detail, "context_size"), Some(&Py::Float(200000.0)));
        assert_eq!(
            get(detail, "tokens_cover").and_then(Py::as_str),
            Some("main_conversation_only")
        );
        let tokens = get(detail, "tokens").expect("tokens object");
        assert_eq!(tokens.get("input"), Some(&Py::int(100)));
        assert_eq!(tokens.get("output"), Some(&Py::int(50)));
        let cost = get(detail, "cost").expect("cost object");
        assert_eq!(cost.get("amount"), Some(&Py::Float(0.015)));
        assert_eq!(cost.get("currency").and_then(Py::as_str), Some("USD"));

        // Tool calls & native workers
        let tool_calls = get(detail, "tool_calls").and_then(Py::as_list).unwrap();
        assert_eq!(tool_calls.len(), 3);
        let workers = get(detail, "native_workers").and_then(Py::as_list).unwrap();
        assert_eq!(workers.len(), 1);
        let worker_entry = match &workers[0] {
            Py::Dict(fields) => fields,
            _ => panic!("worker entry not dict"),
        };
        assert_eq!(
            get(worker_entry, "call").and_then(Py::as_str),
            Some("call-worker-1")
        );
        assert_eq!(
            get(worker_entry, "status").and_then(Py::as_str),
            Some("completed")
        );
        assert_eq!(
            get(worker_entry, "agent_id").and_then(Py::as_str),
            Some("worker-abc")
        );
        assert_eq!(get(worker_entry, "calls_seen"), Some(&Py::int(1)));

        // Session
        let session = get(detail, "runtime_session").expect("runtime_session");
        assert_eq!(
            session.get("token").and_then(Py::as_str),
            Some("tok-123")
        );
        assert_eq!(
            session.get("backend").and_then(Py::as_str),
            Some("codex")
        );

        // Timing
        let timing = get(detail, "timing").expect("timing");
        assert_eq!(timing.get("ended_at"), Some(&Py::Float(14.0)));
        assert!(timing.get("mars").is_some());

        // Now test failed outcome with the same rich telemetry
        let mut rich_failed = rich;
        rich_failed.error = Some(super::super::NativeError {
            kind: super::super::NativeErrorKind::RateLimited,
            phase: "prompt",
            message: "rate limit reached".into(),
            raw: Some(json!({"error": {"message": "rate limit reached", "data": {"retryAfterSeconds": 45}}})),
        });
        let failed = identity
            .failed(
                Boundary {
                    id: "opr-fail-rich".into(),
                    at: 15.0,
                },
                &rich_failed,
                None,
            )
            .unwrap();
        let fail_detail = object(failed.detail.as_ref(), "detail").unwrap();
        assert_eq!(
            get(fail_detail, "failure_classification").and_then(Py::as_str),
            Some("quota")
        );
        let selected = get(fail_detail, "selected").expect("selected");
        assert_eq!(
            selected.get("runtime").and_then(Py::as_str),
            Some("codex")
        );
        assert_eq!(
            get(fail_detail, "observed_model").and_then(Py::as_str),
            Some("claude-3-opus")
        );
        assert_eq!(get(fail_detail, "context_used"), Some(&Py::Float(2048.0)));
        assert!(get(fail_detail, "tool_calls").is_some());
        assert!(get(fail_detail, "native_workers").is_some());
        let runtime_ev = get(fail_detail, "runtime_evidence").expect("runtime_evidence");
        assert_eq!(
            runtime_ev.get("error_kind").and_then(Py::as_str),
            Some("rate_limited")
        );
        assert_eq!(runtime_ev.get("resets_at"), Some(&Py::Float(60.0)));
    }

    #[test]
    fn native_outcome_becomes_measured_returned_or_failed_evidence() {
        let identity = EndIdentity::from_start(&start()).unwrap();
        let returned = identity
            .returned(
                Boundary {
                    id: "opr-returned".into(),
                    at: 14.0,
                },
                "ent-reply-turn",
                "dispatch-completion",
                &outcome(DeliveryState::Supplied),
                None,
            )
            .unwrap();
        assert_eq!(returned.act, "result-returned");
        let detail = object(returned.detail.as_ref(), "detail").unwrap();
        assert_eq!(
            get(detail, "collected_text").and_then(Py::as_str),
            Some("hello world")
        );
        let mut cancelled = outcome(DeliveryState::Unconfirmed);
        cancelled.error = Some(super::super::NativeError {
            kind: super::super::NativeErrorKind::Cancelled,
            phase: "prompt",
            message: "owner stopped the run".into(),
            raw: None,
        });
        let cancelled = identity
            .failed(
                Boundary {
                    id: "opr-cancelled".into(),
                    at: 16.0,
                },
                &cancelled,
                None,
            )
            .unwrap();
        assert_eq!(
            get(
                object(cancelled.detail.as_ref(), "detail").unwrap(),
                "terminal"
            )
            .and_then(Py::as_str),
            Some("cancelled")
        );
        assert_eq!(
            get(
                object(cancelled.detail.as_ref(), "detail").unwrap(),
                "terminated_by"
            )
            .and_then(Py::as_str),
            Some("user")
        );
        assert_eq!(
            get(
                object(cancelled.detail.as_ref(), "detail").unwrap(),
                "failure_classification"
            )
            .and_then(Py::as_str),
            Some("cancelled")
        );

        let mut wrong_node = outcome(DeliveryState::Supplied);
        wrong_node.placement.node = "node-b".into();
        assert!(
            identity
                .returned(
                    Boundary {
                        id: "opr-wrong-node".into(),
                        at: 17.0,
                    },
                    "ent-reply-turn",
                    "dispatch-completion",
                    &wrong_node,
                    None,
                )
                .unwrap_err()
                .contains("identity")
        );
        assert_eq!(get(detail, "reasoning_items"), Some(&Py::int(1)));
        assert_eq!(
            get(detail, "tool_calls")
                .and_then(Py::as_list)
                .unwrap()
                .len(),
            1
        );

        let failed = identity
            .failed(
                Boundary {
                    id: "opr-failed".into(),
                    at: 15.0,
                },
                &outcome(DeliveryState::Failed),
                None,
            )
            .unwrap();
        assert_eq!(failed.act, "delivery-failed");
        assert_eq!(failed.turn.as_deref(), Some("ent-request-turn"));
        let detail = object(failed.detail.as_ref(), "detail").unwrap();
        assert_eq!(
            get(detail, "request").and_then(Py::as_str),
            Some("opr-work")
        );
        assert_eq!(
            get(detail, "collected_text").and_then(Py::as_str),
            Some("hello world")
        );
        assert_eq!(get(detail, "terminal").and_then(Py::as_str), Some("failed"));
    }
}
