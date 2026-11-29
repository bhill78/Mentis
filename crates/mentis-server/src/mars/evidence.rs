//! Contract-complete run-end records derived from retained native ACP evidence.
//!
//! This does not post a reply and never claims completion. A successful caller first commits or
//! identifies the one reply Turn, then supplies it here. Unknown provider/model/effort observations
//! stay explicit `null` with reasons; they are not inferred from what was requested. Tool evidence
//! retains only id/title/status metadata, never arguments or raw updates, and reasoning text is
//! counted rather than recorded.

use mentis_record::pyjson::{Py, dict};
use mentis_record::write::ActRecord;
use serde_json::Value;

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
        let mut detail = dict([
            ("requested_model", self.requested_model.clone()),
            ("requested_effort", self.requested_effort.clone()),
            ("reasoning_items", Py::int(measured.reasoning_items)),
            ("tool_calls", Py::List(measured.tool_calls.clone())),
            ("tool_calls_observable", Py::Bool(true)),
            ("timing", measured.timing(boundary.at)),
            ("observed_model", Py::None),
            (
                "observed_model_how",
                Py::str("the native ACP outcome did not report a provider model observation"),
            ),
            (
                "observed_model_why_not",
                Py::str("no provider model observation was retained"),
            ),
            ("observed_effort", Py::None),
            (
                "observed_effort_why_not",
                Py::str("no provider effort observation was retained"),
            ),
            (
                "session_ref",
                outcome.session.clone().map_or(Py::None, Py::str),
            ),
            ("observed_provider", Py::None),
            (
                "observed_provider_how",
                Py::str("no runtime reports the provider that served a run"),
            ),
            ("reply_turn", Py::str(&reply_turn)),
            ("response_owner", Py::str(response_owner)),
            ("collected_text", Py::str(measured.text.clone())),
        ]);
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
        let error = outcome.error.as_ref().map_or(Py::None, |error| {
            dict([
                ("kind", Py::str(format!("{:?}", error.kind).to_lowercase())),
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
            ("timing", measured.timing(boundary.at)),
        ]);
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

struct Measured {
    text: String,
    reasoning_items: usize,
    tool_calls: Vec<Py>,
    first_update: Option<f64>,
    last_update: Option<f64>,
}

impl Measured {
    fn from(outcome: &NativeOutcome) -> Self {
        let mut text = String::new();
        let mut reasoning_items = 0;
        let mut tool_calls = Vec::new();
        for update in &outcome.updates {
            let payload = update
                .message
                .pointer("/params/update")
                .unwrap_or(&update.message);
            match payload.get("sessionUpdate").and_then(Value::as_str) {
                Some("agent_message_chunk") => {
                    if let Some(chunk) = payload.pointer("/content/text").and_then(Value::as_str) {
                        text.push_str(chunk);
                    }
                }
                Some("agent_thought_chunk") => reasoning_items += 1,
                Some(kind) if kind.starts_with("tool_call") => {
                    tool_calls.push(compact_tool(payload))
                }
                _ => {}
            }
        }
        Measured {
            text,
            reasoning_items,
            tool_calls,
            first_update: outcome.updates.first().map(|update| update.at),
            last_update: outcome.updates.last().map(|update| update.at),
        }
    }

    fn timing(&self, ended_at: f64) -> Py {
        dict([
            (
                "first_update_at",
                self.first_update.map_or(Py::None, Py::Float),
            ),
            (
                "last_update_at",
                self.last_update.map_or(Py::None, Py::Float),
            ),
            ("ended_at", Py::Float(ended_at)),
        ])
    }
}

fn compact_tool(value: &Value) -> Py {
    let mut fields = vec![(
        "session_update".into(),
        value
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .map_or(Py::None, Py::str),
    )];
    for (from, to) in [
        ("toolCallId", "tool_call_id"),
        ("tool_call_id", "tool_call_id"),
        ("title", "title"),
        ("status", "status"),
    ] {
        if fields.iter().any(|(held, _)| held == to) {
            continue;
        }
        if let Some(text) = value.get(from).and_then(Value::as_str) {
            fields.push((to.into(), Py::str(text)));
        }
    }
    Py::Dict(fields)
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
