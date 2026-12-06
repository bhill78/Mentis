//! Native execution-mode validation and composition.
//!
//! Permission mode and execution mode are independent. This module consumes only the authored
//! request selection and the selected runtime's MARS contract; it never branches on runtime name.

use serde_json::{Value, json};

pub const SANDBOXED: &str = "sandboxed";
pub const UNRESTRICTED_HOST: &str = "unrestricted-host";
pub const CONTAINER: &str = "container";
pub const NOTICE_ID: &str = "unrestricted-host/v1";
/// `execution.mode.NOTICE["text"]`: what the owner acknowledges (`NOTICE_ID`) before choosing
/// unrestricted host execution.
pub const NOTICE_TEXT: &str = "Unrestricted host execution runs the agent directly on this computer as your user, without its runtime's sandbox and not in a container. The agent may technically access files outside its workspace, local credentials, network services and local processes. Mentis still checks every Mentis operation against the run's grant, and your Permission Mode is recorded, but a runtime that does not ask in this mode does not enforce it.";
const MODES: [&str; 3] = [SANDBOXED, UNRESTRICTED_HOST, CONTAINER];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub mode: String,
    pub ack: Option<String>,
    pub selected_by: Option<String>,
    pub request: String,
    pub by_owner: bool,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Decision {
    /// The `execution-started.detail.execution_mode` object.
    pub record: Value,
    /// The fields added to `_meta["mars/options"]`; empty means the runtime default.
    pub options: Value,
}

/// Validate the selection at the authored-request boundary. An agent may ask only for sandboxed
/// execution; unrestricted host requires the owner's current acknowledgement; container is not a
/// product capability yet.
pub fn requested(selection: Selection) -> Result<Selection, String> {
    if selection.request.is_empty() {
        return Err("an execution-mode selection needs its request".into());
    }
    if !MODES.contains(&selection.mode.as_str()) {
        return Err(format!(
            "execution_mode is one of {}, not {:?}",
            MODES.join(", "),
            selection.mode
        ));
    }
    if !selection.by_owner && selection.mode != SANDBOXED {
        return Err(format!(
            "only the owner may choose execution mode {}; a request an agent records may state only sandboxed",
            selection.mode
        ));
    }
    if selection.mode == UNRESTRICTED_HOST && selection.ack.as_deref() != Some(NOTICE_ID) {
        return Err(format!(
            "unrestricted host execution needs the owner's acknowledgement of the current notice ({NOTICE_ID})"
        ));
    }
    if selection.mode == CONTAINER {
        return Err("execution mode container is not available".into());
    }
    Ok(selection)
}

/// Resolve a validated authored selection, or the runtime default when there is none.
///
/// `contract` is the selected backend's `contract` object. A selected mode must be explicitly
/// supported (temporarily unavailable remains the runtime's availability decision). A default is
/// reported as MARS stated it, preserving the pre-selection behavior for older contracts.
pub fn resolve(
    runtime: &str,
    contract: Option<&Value>,
    selection: Option<&Selection>,
    request_by_owner: bool,
) -> Result<Decision, String> {
    if runtime.is_empty() {
        return Err("execution-mode resolution needs its runtime".into());
    }
    let execution_modes = contract
        .and_then(|value| value.get("execution_modes"))
        .filter(|value| value.get("modes").is_some_and(Value::is_object));
    let (mode, source) = if let Some(selection) = selection {
        let fact = fact(execution_modes, &selection.mode);
        let state = fact
            .and_then(|value| value.get("state"))
            .and_then(Value::as_str);
        if !matches!(state, Some("supported" | "temporarily-unavailable")) {
            let why = fact
                .and_then(|value| value.get("why"))
                .and_then(Value::as_str)
                .or(state)
                .unwrap_or_else(|| {
                    if contract.is_some() {
                        "MARS did not report this runtime's execution modes"
                    } else {
                        "the runtime's capability contract could not be read"
                    }
                });
            return Err(format!(
                "runtime {runtime} does not support execution mode {}{}: {why}",
                selection.mode,
                if state == Some("unverified") {
                    " (not verified)"
                } else {
                    ""
                }
            ));
        }
        (Some(selection.mode.as_str()), "selected")
    } else {
        (
            execution_modes
                .and_then(|value| value.get("default"))
                .and_then(Value::as_str),
            "runtime-default",
        )
    };
    let fact = mode.and_then(|mode| fact(execution_modes, mode));
    let requested = selection.map(|selection| selection.mode.as_str());
    let mut record = serde_json::Map::from_iter([
        (
            "requested".into(),
            requested.map_or(Value::Null, |v| json!(v)),
        ),
        ("effective".into(), mode.map_or(Value::Null, |v| json!(v))),
        ("source".into(), json!(source)),
        ("mechanism".into(), field(fact, "mechanism")),
        (
            "isolation".into(),
            json!(match mode {
                Some(SANDBOXED) => "sandbox",
                Some(UNRESTRICTED_HOST) => "host",
                _ => "none-reported",
            }),
        ),
        (
            "permission_enforcement".into(),
            field(fact, "permission_enforcement"),
        ),
        (
            "ack_act".into(),
            selection
                .filter(|selection| selection.ack.is_some())
                .map_or(Value::Null, |selection| json!(selection.request)),
        ),
        (
            "selected_by".into(),
            selection
                .and_then(|selection| selection.selected_by.as_deref())
                .map_or(Value::Null, |value| json!(value)),
        ),
    ]);
    if selection.is_none() && mode == Some(UNRESTRICTED_HOST) && !request_by_owner {
        record.insert(
            "host_by_runtime_default".into(),
            json!("recorded by an agent, not selected by the owner: this runtime's default is host execution"),
        );
    }
    Ok(Decision {
        record: Value::Object(record),
        options: requested.map_or_else(|| json!({}), |mode| json!({"execution_mode": mode})),
    })
}

/// Whether a composition refusal belongs to execution-mode resolution rather than selection.
pub fn is_resolution_refusal(error: &str) -> bool {
    error == "execution-mode resolution needs its runtime"
        || (error.starts_with("runtime ") && error.contains(" does not support execution mode "))
}

fn fact<'a>(execution_modes: Option<&'a Value>, mode: &str) -> Option<&'a Value> {
    execution_modes
        .and_then(|value| value.get("modes"))
        .and_then(|value| value.get(mode))
}

fn field(fact: Option<&Value>, name: &str) -> Value {
    fact.and_then(|value| value.get(name))
        .cloned()
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_refusals_are_recognised_for_failure_accounting() {
        assert!(is_resolution_refusal(
            "runtime claude does not support execution mode sandboxed: unsupported"
        ));
        assert!(is_resolution_refusal(
            "execution-mode resolution needs its runtime"
        ));
        assert!(!is_resolution_refusal("no runtime is available"));
    }

    fn contract() -> Value {
        json!({"execution_modes": {"default": "sandboxed", "modes": {
            "sandboxed": {"state": "supported", "mechanism": "workspace-write",
                          "permission_enforcement": "runtime-reviewer"},
            "unrestricted-host": {"state": "temporarily-unavailable", "mechanism": "full-access",
                                  "permission_enforcement": "none", "why": "signed out"},
            "container": {"state": "unsupported", "why": "not implemented"}
        }}})
    }

    #[test]
    fn absent_selection_uses_the_runtime_default_and_sends_no_option() {
        let got = resolve("codex", Some(&contract()), None, true).unwrap();
        assert_eq!(got.record["requested"], Value::Null);
        assert_eq!(got.record["effective"], "sandboxed");
        assert_eq!(got.record["source"], "runtime-default");
        assert_eq!(got.record["isolation"], "sandbox");
        assert_eq!(got.options, json!({}));
    }

    #[test]
    fn unrestricted_host_needs_the_owner_and_current_notice() {
        let make = |owner, ack: Option<&str>| Selection {
            mode: UNRESTRICTED_HOST.into(),
            ack: ack.map(str::to_owned),
            selected_by: Some("ent-owner".into()),
            request: "opr-request".into(),
            by_owner: owner,
        };
        assert!(
            requested(make(false, Some(NOTICE_ID)))
                .unwrap_err()
                .contains("only the owner")
        );
        assert!(
            requested(make(true, None))
                .unwrap_err()
                .contains("acknowledgement")
        );
        let selection = requested(make(true, Some(NOTICE_ID))).unwrap();
        let got = resolve("codex", Some(&contract()), Some(&selection), true).unwrap();
        assert_eq!(got.record["effective"], UNRESTRICTED_HOST);
        assert_eq!(got.record["ack_act"], "opr-request");
        assert_eq!(got.options, json!({"execution_mode": UNRESTRICTED_HOST}));
    }

    #[test]
    fn unsupported_or_unverified_selected_modes_are_never_substituted() {
        let selection = Selection {
            mode: SANDBOXED.into(),
            ack: None,
            selected_by: None,
            request: "opr-request".into(),
            by_owner: false,
        };
        let absent = json!({"execution_modes": {"default": "unrestricted-host", "modes": {}}});
        let error = resolve("claude", Some(&absent), Some(&selection), false).unwrap_err();
        assert!(error.contains("does not support execution mode sandboxed"));
        assert!(!error.contains("unrestricted-host"));
    }

    #[test]
    fn an_agent_authored_request_discloses_a_host_runtime_default() {
        let host = json!({"execution_modes": {"default": "unrestricted-host", "modes": {
            "unrestricted-host": {"state": "supported", "mechanism": "host",
                                  "permission_enforcement": "client"}
        }}});
        let got = resolve("claude", Some(&host), None, false).unwrap();
        assert!(
            got.record["host_by_runtime_default"]
                .as_str()
                .unwrap()
                .contains("agent")
        );
        assert_eq!(got.record["isolation"], "host");
    }
}
