//! What a native run's runtime is told when its session opens, and the answer to a runtime's own
//! permission request (docs/execution.md).
//!
//! Mentis does not interpret or approve a runtime's individual operations (execution
//! simplification, 2026-12-10). What stays here is necessary compatibility:
//!
//! - [`mars_session_config`]: the session configuration MARS is sent under its `mars/consent`
//!   member (a MARS protocol name): mode `task`, which is the only mode in which MARS applies rules,
//!   no additional workspaces, and for Claude the one fixed rule set ([`claude_rules`]: its native
//!   tools and Mentis's tools allowed, the hard secret files refused to its file tools);
//! - [`runtime_answer`]: the neutral answer to a runtime's own ACP permission request, chosen from
//!   the options the runtime offered;
//! - [`retire_unconsumable`]: closes permission questions earlier releases left open.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Appended, WriteError, Writer};
use mentis_record::Flow;
use serde_json::{Value, json};

use super::PermissionDecision;

/// The mode MARS is told: the one in which it applies the session's rules (MARS
/// `consent::effective_rules`). A wire value of the MARS protocol, not a Mentis permission mode.
const MARS_RULES_MODE: &str = "task";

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

pub(super) const HARD_SECRET_GLOBS: [&str; 22] = [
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

/// At server start, close permission questions whose asking callback died with the previous
/// process. The read of "still open" and every lapse append share one writer transaction, so an
/// owner answer that committed first stands and an answer cannot land between the check and lapse.
pub fn retire_unconsumable(writer: &Writer, at: f64) -> Result<Vec<Appended>, String> {
    if !at.is_finite() {
        return Err("permission recovery needs a finite clock".into());
    }
    writer
        .run(move |tx| {
            let mut open = Vec::new();
            tx.query(
                "WITH RECURSIVE permission_questions(expectation, conversation, turn, execution, form, run) AS ( \
                     SELECT e.id, e.conversation, e.turn, f.execution, f.id, json_extract(f.detail, '$.run') \
                     FROM operational f JOIN operational e ON e.caused_by = f.caused_by \
                     WHERE f.act = 'decision-form' AND json_extract(f.detail, '$.permission') = 1 \
                       AND e.act = 'expectation-recorded' AND json_extract(e.detail, '$.form') = f.id \
                   ), descendants(root, id) AS ( \
                     SELECT expectation, expectation FROM permission_questions \
                     UNION ALL \
                     SELECT d.root, o.id FROM descendants d JOIN operational o ON o.caused_by = d.id \
                   ) \
                   SELECT q.expectation, q.conversation, q.turn, q.execution, q.form, q.run \
                   FROM permission_questions q \
                   WHERE NOT EXISTS ( \
                     SELECT 1 FROM descendants d JOIN operational o ON o.id = d.id \
                     WHERE d.root = q.expectation AND d.id <> q.expectation \
                       AND o.act IN ('expectation-met', 'decision-answered') \
                   ) ORDER BY (SELECT seq FROM operational WHERE id = q.expectation)",
                &[],
                &mut |row| {
                    let expectation = row.value(0)?.text().map(str::to_owned);
                    let conversation = row.value(1)?.text().map(str::to_owned);
                    let turn = row.value(2)?.text().map(str::to_owned);
                    let execution = row.value(3)?.text().map(str::to_owned);
                    let form = row.value(4)?.text().map(str::to_owned);
                    let run = row.value(5)?.text().map(str::to_owned);
                    if let (Some(expectation), Some(form)) = (expectation, form) {
                        open.push((
                            expectation,
                            conversation,
                            turn,
                            execution,
                            form,
                            run,
                        ));
                    }
                    Ok(Flow::Continue)
                },
            )?;
            let mut retired = Vec::with_capacity(open.len());
            for (expectation, conversation, turn, execution, form, run) in open {
                let id = permission_id()?;
                retired.push(tx.append_act(&ActRecord {
                    id,
                    at,
                    actor: "mentis".into(),
                    act: "expectation-met".into(),
                    conversation,
                    turn,
                    execution,
                    because: Some(
                        "no longer asked: the server whose run asked it stopped, and no run waits \
                         for it any more; nothing was allowed by this question"
                            .into(),
                    ),
                    caused_by: Some(expectation),
                    detail: Some(pyjson::dict([(
                        "lapsed",
                        pyjson::dict([
                            ("reason", Py::str("server-restarted")),
                            ("run", run.as_deref().map_or(Py::None, Py::str)),
                            ("form", Py::str(form)),
                        ]),
                    )])),
                    ..ActRecord::default()
                })?);
            }
            Ok(retired)
        })
        .map_err(|error| format!("abandoned permission questions were not retired: {error}"))
}

fn permission_id() -> Result<String, WriteError> {
    let uuid = crate::session_grant::uuid4().map_err(|error| WriteError::Refused {
        detail: format!("no randomness for a permission act id: {error}"),
    })?;
    Ok(format!(
        "opr-{}",
        uuid.bytes()
            .filter(|byte| *byte != b'-')
            .take(12)
            .map(char::from)
            .collect::<String>()
    ))
}

/// The session configuration MARS is sent for a native run, under its `mars/consent` member.
/// Rules are compiled for Claude only, the runtime MARS applies them to.
pub fn mars_session_config(runtime: &str) -> Value {
    let mut value = json!({
        // Always `task`: MARS applies the allow rules only in `task`, and a runtime that asks is
        // answered by [`runtime_answer`], never by the owner.
        "mode": MARS_RULES_MODE,
        // A run's reach is its working directory and its Execution Mode: Mentis names no
        // additional workspaces.
        "workspaces": [],
    });
    if runtime == "claude" {
        value
            .as_object_mut()
            .expect("built as an object")
            .insert("runtime_rules".into(), claude_rules().as_json());
    }
    value
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeRules {
    pub allow: Vec<String>,
    /// MARS's ask rules: always empty (nothing is sent to be asked), kept because the MARS
    /// protocol carries the member.
    pub deny: Vec<String>,
    /// Claude's own hard refusal list: its Read/Grep/Glob tools refuse these secret files natively.
    pub refuse: Vec<String>,
}

impl RuntimeRules {
    pub fn as_json(&self) -> Value {
        json!({"allow": self.allow, "deny": self.deny, "refuse": self.refuse})
    }
}

/// The rules a Claude session is opened with: Claude's native tools and Mentis's own tools run
/// without a per-call question; its Read/Grep/Glob tools keep refusing the hard secret files
/// natively. Commands are not interpreted or approved per call. Mentis operations stay governed by
/// the run's grant, on the server.
pub fn claude_rules() -> RuntimeRules {
    RuntimeRules {
        allow: ALL_TOOLS.iter().map(|tool| (*tool).into()).collect(),
        deny: Vec::new(),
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

/// The id of the first option of `kind` the runtime offered. The callback is handed the runtime's
/// whole `session/request_permission` message (`params.options`); a bare request (`options`) is
/// read too. Either spelling of the id (`optionId`, `option_id`) is accepted.
fn option(request: &Value, kind: &str) -> Option<String> {
    let options = request
        .pointer("/params/options")
        .or_else(|| request.get("options"))
        .and_then(Value::as_array)?;
    let chosen = options
        .iter()
        .find(|option| option.get("kind").and_then(Value::as_str) == Some(kind))?;
    chosen
        .get("optionId")
        .or_else(|| chosen.get("option_id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// THE PRODUCTION ANSWER to a runtime's own permission request. Mentis organises the Work; it
/// does not read, classify or approve the runtime's
/// individual commands. A request that still reaches Mentis (a tool outside the session's allow
/// rules, or an escalation a runtime routes to its client) is allowed once, from the options the
/// runtime itself offered, with no owner question. The boundaries that remain are the runtime's
/// and the environment's own: its Execution Mode (sandbox), its native refusal of secret files,
/// and the run's grant for Mentis operations, which the server checks per call. A starting
/// directory is context, not a limit (docs/execution.md).
pub fn runtime_answer(request: &Value) -> PermissionDecision {
    match option(request, "allow_once").or_else(|| option(request, "allow_always")) {
        Some(id) => PermissionDecision {
            result: json!({"outcome": {"outcome": "selected", "optionId": id}}),
            reason: "allowed: Mentis does not approve runtime operations per call".into(),
        },
        None => refused("the runtime offered no allow answer"),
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

    #[test]
    fn claude_is_given_unattended_rules_with_the_secret_refusals() {
        let rules = claude_rules();
        assert!(rules.allow.contains(&"Bash".into()));
        assert!(rules.allow.contains(&"mcp__mentis__*".into()));
        assert!(rules.deny.is_empty(), "nothing is sent as an ask rule");
        assert!(
            rules.refuse.iter().any(|rule| rule.contains("[eE][nN][vV]")),
            "secret files stay refused natively"
        );
    }

    #[test]
    fn a_runtime_request_is_allowed_from_its_own_options_without_reading_the_command() {
        let offered = json!({
            "toolCall": {"title": "Remove-Item -Recurse C:/anything", "kind": "execute",
                         "rawInput": {"command": "Remove-Item -Recurse C:/anything"}},
            "options": [
                {"optionId": "no", "name": "Reject", "kind": "reject_once"},
                {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
            ],
        });
        let answered = runtime_answer(&offered);
        assert_eq!(
            answered.result,
            json!({"outcome": {"outcome": "selected", "optionId": "yes"}})
        );
        let always = json!({"options": [{"optionId": "a", "kind": "allow_always"}]});
        assert_eq!(runtime_answer(&always).result["outcome"]["optionId"], "a");
        let none = json!({"options": [{"optionId": "r", "kind": "reject_once"}]});
        assert_eq!(runtime_answer(&none).result["outcome"]["outcome"], "cancelled");
    }

    #[test]
    fn the_runtime_s_whole_permission_message_is_answered_from_its_params() {
        // What `mars/mod.rs` hands the callback: the JSON-RPC message itself.
        let message = json!({
            "jsonrpc": "2.0", "id": 7, "method": "session/request_permission",
            "params": {
                "sessionId": "s",
                "toolCall": {"toolCallId": "c", "title": "git push --force", "kind": "execute"},
                "options": [
                    {"optionId": "reject", "name": "Reject", "kind": "reject_once"},
                    {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                ],
            },
        });
        assert_eq!(
            runtime_answer(&message).result,
            json!({"outcome": {"outcome": "selected", "optionId": "allow"}})
        );
        let snake = json!({"params": {"options": [{"option_id": "y", "kind": "allow_always"}]}});
        assert_eq!(runtime_answer(&snake).result["outcome"]["optionId"], "y");
    }

    #[test]
    fn mars_is_told_task_no_workspaces_and_rules_only_for_claude() {
        let claude = mars_session_config("claude");
        assert_eq!(claude["mode"], "task");
        assert_eq!(claude["workspaces"], json!([]));
        assert_eq!(claude["runtime_rules"]["deny"], json!([]));
        assert!(
            claude["runtime_rules"]["allow"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool == "Bash")
        );
        assert!(
            claude["runtime_rules"]["refuse"]
                .as_array()
                .is_some_and(|refuse| !refuse.is_empty())
        );
        let codex = mars_session_config("codex");
        assert_eq!(codex, json!({"mode": "task", "workspaces": []}));
    }
}
