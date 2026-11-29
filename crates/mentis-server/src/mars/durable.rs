//! The durable seam between M4 coordination and native MARS transport.
//!
//! Opening an ACP session is preparation. Prompt bytes may cross only after the writer transaction
//! supplied here rechecks authority and commits `execution-started`. The live projection is updated
//! only after that commit; an end is published only after its durable end act commits. This module
//! deliberately does not decide authority, stop, completion, or recovery: their ports supply the
//! transaction-local check and complete records, so no projection can become authority.

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_ops::overlay::ActiveExecution;
use mentis_ops::stored::Stored;
use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, Appended, Txn, WriteError, Writer};

use super::runs::{NativeRun, Runs};
use super::{DeliveryEvidence, DeliveryState, Placement, PromptSpec};

const START_FIELDS: [&str; 18] = [
    "instance",
    "authority",
    "reused",
    "continuity",
    "requested_runtime",
    "requested_model",
    "selected_model",
    "requested_effort",
    "selected_effort",
    "effective_model",
    "provider",
    "runtime_chosen_by_caller",
    "runtime_source",
    "runtime_binding",
    "model_chosen_by_caller",
    "selected_runtime",
    "selection_inputs",
    "selection_because",
];

const RETURNED_FIELDS: [&str; 17] = [
    "requested_model",
    "requested_effort",
    "reasoning_items",
    "tool_calls",
    "tool_calls_observable",
    "timing",
    "observed_model",
    "observed_model_how",
    "observed_model_why_not",
    "observed_effort",
    "observed_effort_why_not",
    "session_ref",
    "observed_provider",
    "observed_provider_how",
    "reply_turn",
    "response_owner",
    "collected_text",
];

// `_retained_end` plus the failure's own classification. Failures before observation cannot
// honestly manufacture model, effort or tool evidence, so the returned-only fields above do not
// apply to `delivery-failed`.
const FAILED_FIELDS: [&str; 9] = [
    "run",
    "request",
    "request_turn",
    "reply_turn",
    "response_owner",
    "collected_text",
    "terminal",
    "error",
    "timing",
];

/// The M4 policy check. It runs on the writer's transaction immediately before the start append.
pub type StartCheck =
    Box<dyn for<'a> FnOnce(&mut Txn<'a>) -> Result<(), WriteError> + Send + 'static>;

/// A write that belongs to the committed start transaction, after `execution-started` itself.
/// Managed dispatch uses this for the exact first-send reservation: the reservation may name the
/// run only after that run exists, while no edit, stop or grant change can commit between them.
pub type StartCommit =
    Box<dyn for<'a> FnOnce(&mut Txn<'a>) -> Result<(), WriteError> + Send + 'static>;

/// A synchronous audit after the start transaction rolls back. It deliberately runs outside the
/// failed transaction: a refusal and `execution-started` must never commit together.
pub type StartRefusal = Box<dyn FnOnce(&str) -> Result<(), String> + Send + 'static>;

#[derive(Clone, Debug)]
struct GateState {
    start: Option<Appended>,
    live_started: bool,
    error: Option<String>,
}

impl GateState {
    fn empty() -> Self {
        GateState {
            start: None,
            live_started: false,
            error: None,
        }
    }
}

/// A start ready to become a prompt's only durable gate.
pub struct DurableStart {
    pub writer: Writer,
    pub runs: Arc<Runs>,
    pub record: ActRecord,
    pub active: ActiveExecution,
    pub placement: Placement,
    pub check: StartCheck,
    pub after_start: Option<StartCommit>,
    pub on_refusal: Option<StartRefusal>,
    /// A front-owned run grant prepared before MARS opens. It is inert until this durable start
    /// commits, then remains live through the receipt's lifetime.
    pub grant: Option<crate::front::native_grants::Prepared>,
}

/// What remains after the prompt owns the gate. It records the end and then advances live state.
pub struct DurableReceipt {
    writer: Writer,
    runs: Arc<Runs>,
    run: String,
    instance: String,
    runtime: String,
    actor: String,
    conversation: String,
    state: Arc<Mutex<GateState>>,
    _grant: Option<crate::front::native_grants::Prepared>,
}

#[derive(Clone, Debug)]
pub struct DurableEnd {
    pub appended: Appended,
    /// A projection failure after the durable end committed. Recovery reads the record; it is not
    /// permission to rewrite or to pretend the end did not happen.
    pub live_error: Option<String>,
}

impl DurableStart {
    /// Install this as the prompt's gate and delivery observer. A caller-supplied gate is refused:
    /// authority has exactly one transactional seam, not two ordered checks with a gap between.
    pub fn prepare(self, mut prompt: PromptSpec) -> Result<(PromptSpec, DurableReceipt), String> {
        if prompt.gate.is_some() {
            return Err("native durable dispatch owns the prompt's only gate".into());
        }
        validate_start(&self.record, &self.active, &self.placement)?;

        let run = self.record.id.clone();
        let instance = self
            .record
            .execution
            .clone()
            .expect("validated execution-started has an execution");
        let runtime = self
            .record
            .runtime
            .clone()
            .expect("validated execution-started has a runtime");
        let actor = self.record.actor.clone();
        let conversation = self
            .record
            .conversation
            .clone()
            .expect("validated execution-started has a conversation");
        let state = Arc::new(Mutex::new(GateState::empty()));
        let gate_state = Arc::clone(&state);
        let writer = self.writer.clone();
        let runs = Arc::clone(&self.runs);
        let record = self.record;
        let active = self.active;
        let check = self.check;
        let after_start = self.after_start;
        let on_refusal = self.on_refusal;
        let grant = self.grant;
        let gate_grant = grant.clone();
        prompt.gate = Some(Box::new(move || {
            let start_record = record.clone();
            let committed = match writer.run(move |tx| {
                check(tx)?;
                let appended = tx.append_act(&start_record)?;
                if let Some(after_start) = after_start {
                    after_start(tx)?;
                }
                Ok(appended)
            }) {
                Ok(committed) => committed,
                Err(error) => {
                    let error = format!("execution-started was not committed: {error}");
                    if let Some(on_refusal) = on_refusal
                        && let Err(audit) = on_refusal(&error)
                    {
                        return Err(format!("{error}; refusal audit failed: {audit}"));
                    }
                    return Err(error);
                }
            };
            let mut held = gate_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            held.start = Some(committed);
            if let Some(grant) = gate_grant
                && let Err(error) = grant.activate()
            {
                held.error = Some(error.clone());
                return Err(format!(
                    "the durable start committed but its native grant did not activate: {error}"
                ));
            }
            match runs.native_started(NativeRun {
                run: record.id,
                instance: record.execution.expect("validated"),
                opened_at: record.at,
                active,
            }) {
                Ok(()) => {
                    held.live_started = true;
                    Ok(())
                }
                Err(error) => {
                    held.error = Some(error.clone());
                    Err(format!(
                        "the durable start committed but its live projection failed: {error}"
                    ))
                }
            }
        }));

        let mut observer = prompt.on_delivery;
        let observed_runs = Arc::clone(&self.runs);
        let observed_run = run.clone();
        prompt.on_delivery = Box::new(move |evidence: &DeliveryEvidence| {
            if evidence.state == DeliveryState::Sent {
                let _ = observed_runs.native_performing(&observed_run, now());
            }
            observer(evidence);
        });

        Ok((
            prompt,
            DurableReceipt {
                writer: self.writer,
                runs: self.runs,
                run,
                instance,
                runtime,
                actor,
                conversation,
                state,
                _grant: grant,
            },
        ))
    }
}

impl DurableReceipt {
    pub fn started(&self) -> Option<Appended> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .start
            .clone()
    }

    pub fn gate_error(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .error
            .clone()
    }

    /// Commit one normal or failed end and only then advance the live projection. Completion is a
    /// later record decision; a normal run end is not an outcome claim.
    pub fn finish(self, end: ActRecord) -> Result<DurableEnd, String> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if state.start.is_none() {
            return Err("no execution-started act committed, so no run end may be written".into());
        }
        validate_end(
            &end,
            &self.run,
            &self.instance,
            &self.runtime,
            &self.actor,
            &self.conversation,
        )?;
        let at = end.at;
        let live_outcome = end
            .detail
            .as_ref()
            .and_then(|detail| Stored::parse(&detail.dumps()));
        let appended = self
            .writer
            .append_act(end)
            .map_err(|error| format!("the run end was not committed: {error}"))?;
        let live_error = if state.live_started {
            self.runs.native_ended(&self.run, at, live_outcome).err()
        } else {
            state.error
        };
        Ok(DurableEnd {
            appended,
            live_error,
        })
    }
}

fn validate_start(
    record: &ActRecord,
    active: &ActiveExecution,
    placement: &Placement,
) -> Result<(), String> {
    if record.act != "execution-started" || record.id.is_empty() {
        return Err("the durable gate needs a named execution-started act".into());
    }
    if record.actor.is_empty()
        || record.conversation.as_deref().is_none_or(str::is_empty)
        || record.turn.as_deref().is_none_or(str::is_empty)
        || record.caused_by.as_deref().is_none_or(str::is_empty)
    {
        return Err(
            "execution-started needs its actor, conversation, request turn and caused_by request"
                .into(),
        );
    }
    if record.execution.as_deref().is_none_or(str::is_empty)
        || record.runtime.as_deref().is_none_or(str::is_empty)
    {
        return Err("execution-started needs its execution and runtime".into());
    }
    if record.execution.as_deref() != Some(active.reference.as_str()) {
        return Err("the active execution reference must be the start's execution".into());
    }
    if record.actor != active.participant
        || record.caused_by.as_deref() != active.for_expectation.as_deref()
    {
        return Err("the active execution must carry the start's actor and request".into());
    }
    if record.runtime.as_deref() != Some(placement.runtime.as_str())
        || active.runtime.as_deref() != Some(placement.runtime.as_str())
    {
        return Err("the start, active execution and placement must name one runtime".into());
    }
    if active.conversation != record.conversation {
        return Err("the active execution and start must name one conversation".into());
    }
    let detail = object(record.detail.as_ref(), "execution-started detail")?;
    require(detail, &START_FIELDS, "execution-started")?;
    if field(detail, "instance").and_then(Py::as_str) != record.execution.as_deref() {
        return Err("execution-started detail.instance must name its execution".into());
    }
    if field(detail, "selected_runtime").and_then(Py::as_str) != record.runtime.as_deref() {
        return Err("execution-started detail.selected_runtime must name its runtime".into());
    }
    if placement.node != super::LOCAL
        && field(detail, "node").and_then(Py::as_str) != Some(placement.node.as_str())
    {
        return Err("a remote execution-started act must name its node".into());
    }
    Ok(())
}

fn validate_end(
    record: &ActRecord,
    run: &str,
    instance: &str,
    runtime: &str,
    actor: &str,
    conversation: &str,
) -> Result<(), String> {
    if !matches!(record.act.as_str(), "result-returned" | "delivery-failed") {
        return Err("a native run ends with result-returned or delivery-failed".into());
    }
    if record.id.is_empty()
        || record.actor != actor
        || record.conversation.as_deref() != Some(conversation)
        || record.turn.as_deref().is_none_or(str::is_empty)
        || record.caused_by.as_deref() != Some(run)
        || record.execution.as_deref() != Some(instance)
        || record.runtime.as_deref() != Some(runtime)
    {
        return Err(
            "the run end must name its id, actor, conversation, turn, start, execution and runtime"
                .into(),
        );
    }
    let detail = object(record.detail.as_ref(), "run-end detail")?;
    if record.act == "result-returned" {
        require(detail, &RETURNED_FIELDS, "result-returned")
    } else {
        require(detail, &FAILED_FIELDS, "delivery-failed")
    }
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

fn require(fields: &[(String, Py)], names: &[&str], what: &str) -> Result<(), String> {
    let missing: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| field(fields, name).is_none())
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!("{what} is missing {}", missing.join(", ")))
    }
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mentis_record::pyjson;

    fn detail(names: &[&str]) -> Py {
        Py::Dict(
            names
                .iter()
                .map(|name| ((*name).into(), Py::None))
                .collect(),
        )
    }

    #[test]
    fn records_are_refused_before_the_gate_when_their_durable_contract_is_incomplete() {
        let placement = Placement {
            node: "node-a".into(),
            runtime: "codex".into(),
            generation: 1,
        };
        let mut fields = match detail(&START_FIELDS) {
            Py::Dict(fields) => fields,
            _ => unreachable!(),
        };
        for (key, value) in &mut fields {
            if key == "instance" {
                *value = Py::str("exe-a");
            } else if key == "selected_runtime" {
                *value = Py::str("codex");
            }
        }
        fields.push(("node".into(), Py::str("node-a")));
        let start = ActRecord {
            id: "opr-start".into(),
            act: "execution-started".into(),
            actor: "ent-p".into(),
            execution: Some("exe-a".into()),
            runtime: Some("codex".into()),
            conversation: Some("ent-c".into()),
            turn: Some("ent-turn".into()),
            caused_by: Some("opr-work".into()),
            detail: Some(Py::Dict(fields)),
            ..ActRecord::default()
        };
        let active = ActiveExecution {
            reference: "exe-a".into(),
            participant: "ent-p".into(),
            conversation: Some("ent-c".into()),
            runtime: Some("codex".into()),
            persona: None,
            for_expectation: Some("opr-work".into()),
        };
        assert!(validate_start(&start, &active, &placement).is_ok());
        let mut missing = start.clone();
        missing.detail = Some(pyjson::dict([("instance", Py::str("exe-a"))]));
        assert!(
            validate_start(&missing, &active, &placement)
                .unwrap_err()
                .contains("authority")
        );

        let end = ActRecord {
            id: "opr-end".into(),
            act: "result-returned".into(),
            actor: "ent-p".into(),
            caused_by: Some(start.id.clone()),
            execution: start.execution.clone(),
            runtime: start.runtime.clone(),
            conversation: start.conversation.clone(),
            turn: Some("ent-reply".into()),
            detail: Some(detail(&RETURNED_FIELDS)),
            ..ActRecord::default()
        };
        assert!(validate_end(&end, "opr-start", "exe-a", "codex", "ent-p", "ent-c").is_ok());
        let mut detached = end;
        detached.caused_by = Some("opr-other".into());
        assert!(validate_end(&detached, "opr-start", "exe-a", "codex", "ent-p", "ent-c").is_err());

        let failed = ActRecord {
            id: "opr-failed".into(),
            act: "delivery-failed".into(),
            actor: "ent-p".into(),
            caused_by: Some("opr-start".into()),
            execution: Some("exe-a".into()),
            runtime: Some("codex".into()),
            conversation: Some("ent-c".into()),
            turn: Some("ent-turn".into()),
            detail: Some(detail(&FAILED_FIELDS)),
            ..ActRecord::default()
        };
        assert!(validate_end(&failed, "opr-start", "exe-a", "codex", "ent-p", "ent-c").is_ok());
    }
}
