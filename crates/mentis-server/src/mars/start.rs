//! Complete `execution-started` records from already-decided native dispatch facts.
//!
//! This selects nothing and supplies no defaults. Runtime binding, placement, continuity,
//! authority and model decisions belong to their policy owners; this builder only makes their
//! complete durable statement and refuses contradictory identity.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::ActRecord;

#[derive(Clone, Debug)]
pub struct StartIdentity {
    pub id: String,
    pub at: f64,
    pub participant: String,
    pub conversation: String,
    pub turn: String,
    pub request: String,
    pub execution: String,
    pub runtime: String,
    pub because: String,
}

#[derive(Clone, Debug)]
pub struct StartDecision {
    pub authority: Py,
    pub reused: bool,
    pub continuity: Vec<String>,
    pub requested_runtime: Option<String>,
    pub requested_model: Option<String>,
    pub selected_model: Option<String>,
    pub requested_effort: Option<String>,
    pub selected_effort: Option<String>,
    pub effective_model: Option<String>,
    pub provider: Option<String>,
    pub runtime_chosen_by_caller: bool,
    pub runtime_source: Option<String>,
    pub runtime_binding: Option<String>,
    pub model_chosen_by_caller: bool,
    pub selection_inputs: Py,
    pub selection_because: String,
}

#[derive(Clone, Debug, Default)]
pub struct StartContext {
    /// Record-derived production hand-off facts, checked again in the start transaction.
    pub admission: Option<Py>,
    pub workspace: Option<String>,
    pub node: Option<String>,
    /// The node the request named, as it named it (an id or a label). Absent when it named none.
    pub requested_node: Option<String>,
    pub persona: Option<String>,
    pub requires: Vec<String>,
    pub requires_from: Option<Py>,
    pub field_sources: Option<Py>,
    pub field_binding: Option<Py>,
    pub routing: Option<Py>,
    pub requirements: Option<Py>,
    pub selection: Option<Py>,
    pub timing: Option<Py>,
    pub execution_mode: Option<Py>,
}

pub fn record(
    identity: StartIdentity,
    decision: StartDecision,
    context: StartContext,
) -> Result<ActRecord, String> {
    for (name, value) in [
        ("start id", identity.id.as_str()),
        ("participant", identity.participant.as_str()),
        ("Conversation", identity.conversation.as_str()),
        ("Turn", identity.turn.as_str()),
        ("request", identity.request.as_str()),
        ("execution", identity.execution.as_str()),
        ("runtime", identity.runtime.as_str()),
        ("because", identity.because.as_str()),
        ("selection reason", decision.selection_because.as_str()),
    ] {
        if value.is_empty() {
            return Err(format!("native execution-started needs its {name}"));
        }
    }
    if !identity.at.is_finite() {
        return Err("native execution-started needs a finite clock".into());
    }
    for (name, value) in [
        ("requested runtime", decision.requested_runtime.as_deref()),
        ("requested model", decision.requested_model.as_deref()),
        ("selected model", decision.selected_model.as_deref()),
        ("requested effort", decision.requested_effort.as_deref()),
        ("selected effort", decision.selected_effort.as_deref()),
        ("effective model", decision.effective_model.as_deref()),
        ("provider", decision.provider.as_deref()),
        ("runtime source", decision.runtime_source.as_deref()),
        ("runtime binding", decision.runtime_binding.as_deref()),
    ] {
        if value.is_some_and(str::is_empty) {
            return Err(format!(
                "native execution-started {name} is absent or non-empty"
            ));
        }
    }
    if !matches!(decision.authority, Py::Dict(_)) {
        return Err("native execution-started authority must be an object".into());
    }
    if !matches!(decision.selection_inputs, Py::Dict(_)) {
        return Err("native execution-started selection_inputs must be an object".into());
    }
    let selected_runtime = identity.runtime.clone();
    let mut detail = pyjson::dict([
        ("instance", Py::str(&identity.execution)),
        ("authority", decision.authority),
        ("reused", Py::Bool(decision.reused)),
        (
            "continuity",
            Py::List(decision.continuity.iter().map(Py::str).collect()),
        ),
        (
            "requested_runtime",
            Py::opt_str(decision.requested_runtime.as_deref()),
        ),
        (
            "requested_model",
            Py::opt_str(decision.requested_model.as_deref()),
        ),
        (
            "selected_model",
            Py::opt_str(decision.selected_model.as_deref()),
        ),
        (
            "requested_effort",
            Py::opt_str(decision.requested_effort.as_deref()),
        ),
        (
            "selected_effort",
            Py::opt_str(decision.selected_effort.as_deref()),
        ),
        (
            "effective_model",
            Py::opt_str(decision.effective_model.as_deref()),
        ),
        ("provider", Py::opt_str(decision.provider.as_deref())),
        (
            "runtime_chosen_by_caller",
            Py::Bool(decision.runtime_chosen_by_caller),
        ),
        (
            "runtime_source",
            Py::opt_str(decision.runtime_source.as_deref()),
        ),
        (
            "runtime_binding",
            Py::opt_str(decision.runtime_binding.as_deref()),
        ),
        (
            "model_chosen_by_caller",
            Py::Bool(decision.model_chosen_by_caller),
        ),
        ("selected_runtime", Py::str(&selected_runtime)),
        ("selection_inputs", decision.selection_inputs),
        ("selection_because", Py::str(&decision.selection_because)),
    ]);
    optional_text(&mut detail, "workspace", context.workspace)?;
    if let Some(node) = context
        .node
        .filter(|node| !node.is_empty() && node != "local")
    {
        detail.set("node", Py::str(node));
    }
    optional_text(&mut detail, "requested_node", context.requested_node)?;
    optional_text(&mut detail, "persona", context.persona)?;
    if !context.requires.is_empty() {
        if context.requires.iter().any(String::is_empty) {
            return Err("native execution-started requirements must be non-empty names".into());
        }
        detail.set(
            "requires",
            Py::List(context.requires.iter().map(Py::str).collect()),
        );
    }
    for (name, value) in [
        ("dispatch_admission", context.admission),
        ("requires_from", context.requires_from),
        ("field_sources", context.field_sources),
        ("field_binding", context.field_binding),
        ("routing", context.routing),
        ("requirements", context.requirements),
        ("selection", context.selection),
        ("timing", context.timing),
        ("execution_mode", context.execution_mode),
    ] {
        if let Some(value) = value {
            detail.set(name, value);
        }
    }
    Ok(ActRecord {
        id: identity.id,
        at: identity.at,
        actor: identity.participant,
        act: "execution-started".into(),
        conversation: Some(identity.conversation),
        turn: Some(identity.turn),
        execution: Some(identity.execution),
        runtime: Some(identity.runtime),
        because: Some(identity.because),
        caused_by: Some(identity.request),
        detail: Some(detail),
        ..ActRecord::default()
    })
}

fn optional_text(detail: &mut Py, name: &str, value: Option<String>) -> Result<(), String> {
    if let Some(value) = value {
        if value.is_empty() {
            return Err(format!("native execution-started {name} must not be empty"));
        }
        detail.set(name, Py::str(value));
    }
    Ok(())
}
