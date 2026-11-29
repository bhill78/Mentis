//! Native M4 runtime-permission enforcement.
//!
//! The runtime never receives a permissive fallback callback. This module turns the consent that
//! was read from the record into (a) the small rule set a runtime may enforce without consulting
//! Mentis and (b) a fail-closed answer for every permission request that still reaches Mentis.
//! Only the two classes proven safe by Python's replay are compiled: the run's own Mentis tools and
//! the owner's approve-all mode. File and shell rules remain server decisions because literal
//! runtime paths cannot prove the real-path/protected-path checks made by Mentis.

use serde_json::{Value, json};

use super::PermissionDecision;

pub const ASK: &str = "ask";
pub const TASK: &str = "task";
pub const DENY: &str = "deny";
pub const ALL: &str = "all";

const ALL_TOOLS: [&str; 12] = [
    "Bash",
    "PowerShell",
    "Read",
    "Grep",
    "Glob",
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
    "WebFetch",
    "WebSearch",
    "mcp__mentis__*",
];

const SELF_DECIDED: [&str; 11] = [
    "Bash",
    "PowerShell",
    "Read",
    "Grep",
    "Glob",
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
    "WebFetch",
    "WebSearch",
];

const HARD_SECRET_GLOBS: [&str; 22] = [
    ".env",
    ".env.local",
    ".env.development",
    ".env.dev",
    ".env.production",
    ".env.prod",
    ".env.staging",
    ".env.stage",
    ".env.test",
    ".env.testing",
    ".env.ci",
    ".env.qa",
    ".env.uat",
    ".env.preview",
    ".env.*.local",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    "id_dsa",
    "credentials",
    "credentials.json",
    "auth.json",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Consent {
    pub mode: String,
    pub workspaces: Vec<String>,
    pub categories: Vec<String>,
    pub tools: Vec<String>,
    pub research: bool,
}

impl Consent {
    pub fn ask() -> Self {
        Self {
            mode: ASK.into(),
            workspaces: Vec::new(),
            categories: vec![
                "read".into(),
                "edit".into(),
                "test".into(),
                "build".into(),
                "run".into(),
                "git".into(),
            ],
            tools: Vec::new(),
            research: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeRules {
    pub allow: Vec<String>,
    /// MARS applies these as runtime ask rules. They prevent a runtime's own defaults or settings
    /// from bypassing the server decision.
    pub deny: Vec<String>,
    /// Claude's own hard refusal list. Owner approval deliberately cannot expose these through its
    /// Read/Grep/Glob tools; the documented shell-read path still reaches Mentis.
    pub refuse: Vec<String>,
}

impl RuntimeRules {
    pub fn as_json(&self) -> Value {
        json!({"allow": self.allow, "deny": self.deny, "refuse": self.refuse})
    }
}

/// Python `permission_rules.compile_claude`, restricted to its production
/// `COMPILED_CLASSES = {mentis-tools, approve-all}`.
pub fn compile_runtime_rules(consent: &Consent) -> RuntimeRules {
    if consent.mode == ALL {
        return RuntimeRules {
            allow: ALL_TOOLS.iter().map(|tool| (*tool).into()).collect(),
            deny: Vec::new(),
            refuse: Vec::new(),
        };
    }
    RuntimeRules {
        allow: vec!["mcp__mentis__*".into()],
        deny: SELF_DECIDED.iter().map(|tool| (*tool).into()).collect(),
        refuse: hard_secret_rules(),
    }
}

fn hard_secret_rules() -> Vec<String> {
    let mut rules = Vec::with_capacity(HARD_SECRET_GLOBS.len() * 2);
    for prefix in ["**/", "//**/"] {
        for name in HARD_SECRET_GLOBS {
            rules.push(format!("Read({prefix}{})", case_pattern(name)));
        }
    }
    rules
}

fn case_pattern(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 4);
    for character in value.chars() {
        if character.is_ascii_alphabetic() {
            out.push('[');
            out.push(character.to_ascii_lowercase());
            out.push(character.to_ascii_uppercase());
            out.push(']');
        } else {
            out.push(character);
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny,
    Ask,
}

/// The record-independent part of Python `permissions.decide`. The complete classifier will feed
/// this exact boundary with real-path/protected-path facts; unknown or malformed calls are `Ask`
/// (or `Deny` under never-wait consent), never allowed.
pub fn decide(consent: &Consent, request: &Value) -> Verdict {
    let tool = request.get("tool_call").and_then(Value::as_object);
    let name = tool.and_then(tool_name);
    if name.is_some_and(|name| name.starts_with("mcp__mentis__")) {
        return Verdict::Allow;
    }
    if consent.mode == ALL {
        return Verdict::Allow;
    }
    if consent.mode == DENY {
        return Verdict::Deny;
    }
    Verdict::Ask
}

fn tool_name(tool: &serde_json::Map<String, Value>) -> Option<&str> {
    for meta in [tool.get("field_meta"), tool.get("_meta")] {
        if let Some(name) = meta
            .and_then(Value::as_object)
            .and_then(|meta| meta.get("mars/tool"))
            .and_then(Value::as_object)
            .and_then(|tool| tool.get("name"))
            .and_then(Value::as_str)
        {
            return Some(name);
        }
    }
    tool.get("name").and_then(Value::as_str).or_else(|| {
        tool.get("claudeCode")
            .and_then(Value::as_object)
            .and_then(|claude| claude.get("toolName"))
            .and_then(Value::as_str)
    })
}

fn option(request: &Value, kind: &str) -> Option<String> {
    request
        .get("options")
        .and_then(Value::as_array)?
        .iter()
        .find(|option| option.get("kind").and_then(Value::as_str) == Some(kind))?
        .get("optionId")
        .or_else(|| {
            request
                .get("options")
                .and_then(Value::as_array)
                .and_then(|options| {
                    options.iter().find(|candidate| {
                        candidate.get("kind").and_then(Value::as_str) == Some(kind)
                    })
                })
                .and_then(|candidate| candidate.get("option_id"))
        })
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Turn a policy verdict into the ACP answer used by native transport. `Ask` is fail-closed until
/// a durable owner-question implementation supplies an answer; production must never replace it
/// with a default runtime choice.
pub fn answer(consent: &Consent, request: &Value) -> PermissionDecision {
    match decide(consent, request) {
        Verdict::Allow => {
            match option(request, "allow_once").or_else(|| option(request, "allow_always")) {
                Some(id) => PermissionDecision {
                    result: json!({"outcome": {"outcome": "selected", "optionId": id}}),
                    reason: "allowed by native Mentis permission policy".into(),
                },
                None => refused("the runtime offered no allow answer"),
            }
        }
        Verdict::Deny => refused("refused by the owner's never-wait consent"),
        Verdict::Ask => refused("owner permission is required and no durable answer is available"),
    }
}

fn refused(reason: &str) -> PermissionDecision {
    PermissionDecision {
        result: json!({"outcome": {"outcome": "cancelled"}}),
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(name: &str) -> Value {
        json!({
            "tool_call": {"_meta": {"mars/tool": {"name": name}}},
            "options": [
                {"optionId": "yes", "kind": "allow_once"},
                {"optionId": "no", "kind": "reject_once"}
            ]
        })
    }

    #[test]
    fn compiled_rules_match_the_only_two_production_classes() {
        let ask = compile_runtime_rules(&Consent::ask());
        assert_eq!(ask.allow, ["mcp__mentis__*"]);
        assert!(ask.deny.contains(&"Bash".into()));
        assert!(ask.refuse.iter().any(|rule| rule.contains("[eE][nN][vV]")));

        let mut all = Consent::ask();
        all.mode = ALL.into();
        let all = compile_runtime_rules(&all);
        assert!(all.allow.contains(&"Bash".into()));
        assert!(all.deny.is_empty());
        assert!(all.refuse.is_empty());
    }

    #[test]
    fn native_policy_never_delegates_an_unknown_answer_to_the_runtime() {
        let ask = Consent::ask();
        assert_eq!(decide(&ask, &request("Bash")), Verdict::Ask);
        assert_eq!(
            answer(&ask, &request("Bash")).result["outcome"]["outcome"],
            "cancelled"
        );
        assert_eq!(
            answer(&ask, &request("mcp__mentis__recall")).result["outcome"]["optionId"],
            "yes"
        );
    }
}
