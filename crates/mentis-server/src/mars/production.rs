//! One pre-open owner for a native production run.
//!
//! The caller supplies authored/record-derived facts, not placement outcomes. This module chooses
//! a node and runtime, resolves only that node's workspace and contract, completes the durable
//! start, derives its door grant and MCP statement, and builds the exact MARS session input. A
//! caller cannot accidentally select against one backend and open another.

use std::path::PathBuf;
use std::time::Duration;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::ActRecord;
use serde_json::{Map, Value};

use crate::front::native_grants::{self, NativeGrants};

use super::mode;
use super::permissions::{LivePolicy, RunIdentity};
use super::selection;
use super::start::{self, StartContext, StartDecision, StartIdentity};
use super::workspace;
use super::{NodeOffer, Placement, RunSpec};

pub enum GrantContext {
    Ordinary,
    Managed(Py),
}

pub struct Request {
    pub identity: StartIdentity,
    pub decision: StartDecision,
    pub context: StartContext,
    pub selection: selection::Request,
    pub declared_workspace: Option<String>,
    pub local_workspace: Option<PathBuf>,
    pub execution_mode: Option<mode::Selection>,
    pub request_by_owner: bool,
    pub grant: GrantContext,
    pub delivered: Vec<String>,
    pub bridge: String,
    pub corpus: String,
    pub record: String,
    pub via: String,
    pub project: Option<String>,
    /// Other authoritative session metadata (`mars/consent`, `mars/limits`, tooling). This owner
    /// overwrites `mars/options` and `mars/mcp`; neither may be injected by a caller.
    pub meta: Map<String, Value>,
    pub open_timeout: Duration,
    pub cleanup_timeout: Duration,
}

pub struct PreparedDispatch {
    pub start: ActRecord,
    pub placement: Placement,
    pub workspace: String,
    pub selected: selection::Decision,
    pub mode: mode::Decision,
    pub grant: native_grants::Prepared,
    pub run: RunSpec,
}

impl PreparedDispatch {
    /// Construct the only production permission callback from this exact decided start.
    pub fn permissions(
        &self,
        writer: mentis_record::write::Writer,
        root: impl AsRef<std::path::Path>,
        wait: Duration,
    ) -> Result<LivePolicy, String> {
        LivePolicy::new(
            writer,
            root,
            RunIdentity {
                run: self.start.id.clone(),
                at: self.start.at,
                actor: self.start.actor.clone(),
                conversation: self
                    .start
                    .conversation
                    .clone()
                    .ok_or("the composed start has no Conversation")?,
                turn: self
                    .start
                    .turn
                    .clone()
                    .ok_or("the composed start has no Turn")?,
                execution: self
                    .start
                    .execution
                    .clone()
                    .ok_or("the composed start has no execution")?,
                runtime: self
                    .start
                    .runtime
                    .clone()
                    .ok_or("the composed start has no runtime")?,
            },
            Some(std::path::Path::new(&self.workspace)),
            wait,
        )
    }
}

pub fn compose(
    offers: &[NodeOffer],
    grants: &NativeGrants,
    mut request: Request,
) -> Result<PreparedDispatch, String> {
    if request.meta.contains_key("mars/options") || request.meta.contains_key("mars/mcp") {
        return Err("native production composition owns mars/options and mars/mcp".into());
    }
    let selected = selection::select(offers, &request.selection)?;
    let offer = offers
        .iter()
        .find(|offer| {
            offer.node == selected.placement.node
                && offer.generation == selected.placement.generation
        })
        .ok_or("the selected execution-node generation is no longer offered")?;
    let backend = offer
        .backends
        .iter()
        .find(|backend| {
            backend.get("id").and_then(Value::as_str) == Some(selected.placement.runtime.as_str())
        })
        .ok_or("the selected runtime is no longer offered on its node")?;
    let workspace = workspace::resolve(
        offer,
        &selected.placement,
        request.declared_workspace.as_deref(),
        request.local_workspace.as_deref(),
    )?;
    let mode = mode::resolve(
        &selected.placement.runtime,
        backend.get("contract"),
        request.execution_mode.as_ref(),
        request.request_by_owner,
    )?;

    if !request.identity.runtime.is_empty()
        && request.identity.runtime != selected.placement.runtime
    {
        return Err("the authored start runtime contradicts native selection".into());
    }
    request.identity.runtime = selected.placement.runtime.clone();
    if request.decision.requested_runtime != request.selection.runtime {
        return Err("the start and selection disagree about the requested runtime".into());
    }
    if request.decision.requested_model != request.selection.model
        || request.decision.requested_effort != request.selection.effort
    {
        return Err("the start and selection disagree about the requested model or effort".into());
    }
    request.decision.selected_model = selected
        .model
        .as_ref()
        .and_then(|model| model.model.clone());
    request.decision.selected_effort = selected
        .model
        .as_ref()
        .and_then(|model| model.selected_effort.clone());
    request.decision.effective_model = selected
        .model
        .as_ref()
        .and_then(|model| model.effective_model.clone());
    request.decision.provider = backend
        .get("provider")
        .and_then(Value::as_str)
        .map(str::to_owned);
    request.decision.runtime_chosen_by_caller = request.selection.runtime.is_some();
    request.decision.model_chosen_by_caller = request.selection.model.is_some();
    request.decision.selection_inputs = to_py(&selected)?;
    request.decision.selection_because = selected.because.join("; ");
    request.context.workspace = Some(workspace.clone());
    request.context.node = Some(selected.placement.node.clone());
    request.context.selection = Some(to_py(&selected)?);
    request.context.execution_mode = Some(to_py(&mode.record)?);
    let start = start::record(request.identity, request.decision, request.context)?;

    let grant = match &request.grant {
        GrantContext::Ordinary => native_grants::from_start(
            &request.corpus,
            &start,
            native_grants::Scope::Recorded,
            request.delivered,
        )?,
        GrantContext::Managed(frozen) => {
            native_grants::managed_from_start(&request.corpus, &start, frozen, request.delivered)?
        }
    };
    let grant = grants.prepare(grant)?;
    let mcp = grant.mcp(
        &request.bridge,
        &request.record,
        &request.via,
        request.project.as_deref(),
    )?;
    let mut options = mode.options.as_object().cloned().unwrap_or_default();
    if let Some(model) = selected
        .model
        .as_ref()
        .and_then(|model| model.model.as_ref())
    {
        options.insert("model".into(), Value::String(model.clone()));
    }
    if let Some(effort) = selected
        .model
        .as_ref()
        .and_then(|model| model.effort.as_ref())
    {
        options.insert("effort".into(), Value::String(effort.clone()));
    }
    request
        .meta
        .insert("mars/options".into(), Value::Object(options));
    request.meta.insert("mars/mcp".into(), mcp.statement);
    let run = RunSpec {
        instance: start
            .execution
            .clone()
            .expect("the complete start has an execution"),
        placement: selected.placement.clone(),
        cwd: workspace.clone(),
        mcp_servers: mcp.servers,
        meta: request.meta,
        open_timeout: request.open_timeout,
        cleanup_timeout: request.cleanup_timeout,
    };
    Ok(PreparedDispatch {
        start,
        placement: selected.placement.clone(),
        workspace,
        selected,
        mode,
        grant,
        run,
    })
}

fn to_py(value: &impl serde::Serialize) -> Result<Py, String> {
    let text = serde_json::to_string(value)
        .map_err(|error| format!("native production evidence is not JSON: {error}"))?;
    pyjson::loads(&text).ok_or_else(|| "native production evidence is not Python JSON".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mars::{LOCAL, NodeOffer};
    use serde_json::json;

    fn request(workspace: PathBuf) -> Request {
        Request {
            identity: StartIdentity {
                id: "opr-native-production".into(),
                at: 1_796_300_000.0,
                participant: "ent-agent".into(),
                conversation: "ent-conversation".into(),
                turn: "ent-turn".into(),
                request: "opr-request".into(),
                execution: "exe-native-production".into(),
                runtime: String::new(),
                because: "native production selection".into(),
            },
            decision: StartDecision {
                authority: pyjson::dict([
                    ("scope", Py::str("work")),
                    ("organising", Py::List(Vec::new())),
                ]),
                reused: false,
                continuity: Vec::new(),
                requested_runtime: Some("claude".into()),
                requested_model: None,
                selected_model: None,
                requested_effort: None,
                selected_effort: None,
                effective_model: None,
                provider: None,
                runtime_chosen_by_caller: true,
                runtime_source: Some("request".into()),
                runtime_binding: Some("opr-request".into()),
                model_chosen_by_caller: false,
                selection_inputs: pyjson::dict([]),
                selection_because: "pending native selection".into(),
            },
            context: StartContext::default(),
            selection: selection::Request {
                runtime: Some("claude".into()),
                ..selection::Request::default()
            },
            declared_workspace: None,
            local_workspace: Some(workspace),
            execution_mode: None,
            request_by_owner: true,
            grant: GrantContext::Ordinary,
            delivered: vec!["ent-governance".into()],
            bridge: "mentis-mcp".into(),
            corpus: "corpus-native".into(),
            record: "brain".into(),
            via: "http://127.0.0.1:8760".into(),
            project: None,
            meta: Map::new(),
            open_timeout: Duration::from_secs(20),
            cleanup_timeout: Duration::from_secs(2),
        }
    }

    fn offer() -> NodeOffer {
        NodeOffer {
            node: LOCAL.into(),
            generation: 7,
            facts: None,
            backends: vec![json!({
                "id": "claude",
                "available": true,
                "capabilities": ["call_mentis_tools"],
                "contract": {"execution_modes": {
                    "default": "sandboxed",
                    "modes": {"sandboxed": {"state": "supported", "mechanism": "workspace-write"}}
                }}
            })],
            capacity: json!({"claude": {"state": "available"}}),
            backends_error: None,
            capacity_error: None,
        }
    }

    #[test]
    fn one_owner_selects_and_builds_the_start_grant_mcp_and_open_spec() {
        let workspace =
            std::env::temp_dir().join(format!("mentis-native-production-{}", std::process::id()));
        std::fs::create_dir_all(&workspace).unwrap();
        let grants = NativeGrants::default();
        let prepared = compose(&[offer()], &grants, request(workspace.clone())).unwrap();
        assert_eq!(prepared.placement.node, LOCAL);
        assert_eq!(prepared.placement.runtime, "claude");
        assert_eq!(prepared.start.runtime.as_deref(), Some("claude"));
        assert_eq!(prepared.run.placement, prepared.placement);
        assert_eq!(prepared.run.cwd, prepared.workspace);
        assert_eq!(prepared.run.mcp_servers.len(), 1);
        assert_eq!(prepared.run.meta["mars/options"], json!({}));
        assert!(prepared.run.meta["mars/mcp"].is_object());
        let detail = prepared.start.detail.as_ref().unwrap();
        assert_eq!(
            detail.get("workspace").and_then(Py::as_str),
            Some(prepared.workspace.as_str())
        );
        assert_eq!(
            detail.get("selected_runtime").and_then(Py::as_str),
            Some("claude")
        );
        drop(prepared);
        std::fs::remove_dir_all(workspace).unwrap();
    }
}
