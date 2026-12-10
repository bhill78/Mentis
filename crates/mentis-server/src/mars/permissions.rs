//! What a native run's runtime is told about its permissions, and the answer to a runtime's own
//! permission request.
//!
//! Since execution simplification (2026-12-10) Mentis does not interpret or approve a runtime's
//! individual operations. A Claude session is opened with one fixed rule set (its native tools and
//! Mentis's tools allowed, the hard secret files refused to its file tools); a request that still
//! reaches Mentis is allowed once from the options the runtime offered ([`runtime_answer`]).
//! Permission questions earlier releases left open are closed at startup
//! ([`retire_unconsumable`]); the run's consent still supplies its additional workspaces.

use std::path::Path;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Appended, WriteError, Writer};
use mentis_record::Flow;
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Consent {
    pub mode: String,
    pub workspaces: Vec<String>,
    pub categories: Vec<String>,
    pub tools: Vec<String>,
    pub research: bool,
}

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

    pub(crate) fn from_projection(value: Option<&Py>) -> Result<Self, String> {
        let value = value.ok_or("the run has no durable consent projection")?;
        let Py::Dict(fields) = value else {
            return Err("the run's durable consent is not an object".into());
        };
        let get = |name: &str| {
            fields
                .iter()
                .find(|(held, _)| held == name)
                .map(|(_, value)| value)
        };
        let mode = get("mode")
            .and_then(Py::as_str)
            .filter(|mode| matches!(*mode, ASK | TASK | DENY | ALL))
            .ok_or("the run's durable consent has an unknown mode")?
            .to_owned();
        let strings = |name: &str| -> Result<Vec<String>, String> {
            get(name)
                .and_then(Py::as_list)
                .ok_or_else(|| format!("the run's durable consent {name} is not a list"))?
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                        .ok_or_else(|| {
                            format!("the run's durable consent {name} has a non-name value")
                        })
                })
                .collect()
        };
        Ok(Self {
            mode,
            workspaces: strings("workspaces")?,
            categories: strings("categories")?,
            tools: strings("tools")?,
            research: get("research")
                .and_then(|research| research.get("authorized"))
                .is_some_and(Py::truthy),
        })
    }
}

/// Project consent for the exact proposed start before MARS opens. The start transaction rechecks
/// the request and live callbacks project again after commit; this snapshot only compiles the
/// runtime's initial fail-closed rules and is never authority for the durable start.
pub fn initial_consent(writer: &Writer, start: &ActRecord) -> Result<(Consent, Py), String> {
    let start = mentis_ops::acts::Act::proposed(start);
    writer
        .run(move |tx| {
            let mut scope = crate::artifacts::InTxn { tx, n: 0 };
            let asked = mentis_ops::asked::asked_with(&mut scope, &start).map_err(|error| {
                WriteError::Refused {
                    detail: format!("initial consent could not be projected: {error}"),
                }
            })?;
            let projection = asked
                .get("consent")
                .cloned()
                .ok_or_else(|| WriteError::Refused {
                    detail: "the proposed run has no consent projection".into(),
                })?;
            let consent = Consent::from_projection(Some(&projection))
                .map_err(|detail| WriteError::Refused { detail })?;
            Ok((consent, projection))
        })
        .map_err(|error| format!("initial durable consent is unavailable: {error}"))
}

pub fn mars_consent(consent: &Consent, workspace: &Path, runtime: &str) -> Value {
    let here = consent_path_key(workspace);
    let workspaces = consent
        .workspaces
        .iter()
        .filter(|path| consent_path_key(Path::new(path)) != here)
        .cloned()
        .collect::<Vec<_>>();
    let mut value = json!({
        // Always `task`: MARS applies the allow rules only in `task` (`consent::effective_rules`),
        // and a runtime that asks is answered by [`runtime_answer`], never by the owner.
        "mode": TASK,
        "workspaces": workspaces,
    });
    if runtime == "claude" {
        value.as_object_mut().expect("built as an object").insert(
            "runtime_rules".into(),
            compile_runtime_rules(consent).as_json(),
        );
    }
    value
}

fn consent_path_key(path: &Path) -> String {
    let value = path.to_string_lossy().replace('\\', "/");
    let value = value.trim_end_matches('/');
    if cfg!(windows) {
        value.to_lowercase()
    } else {
        value.to_owned()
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

/// The rules a Claude session is opened with (execution simplification, 2026-12-10): Claude's
/// native tools and Mentis's own tools run without a per-call question, whatever the run's
/// Permission Mode was; its Read/Grep/Glob tools keep refusing the hard secret files natively.
/// Mentis no longer compiles a mode into ask rules: commands are not interpreted or approved per
/// call. Mentis operations stay governed by the run's grant, on the server.
pub fn compile_runtime_rules(_consent: &Consent) -> RuntimeRules {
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

/// THE PRODUCTION ANSWER to a runtime's own permission request (execution simplification,
/// 2026-12-10). Mentis organises the Work; it does not read, classify or approve the runtime's
/// individual commands. A request that still reaches Mentis (a tool outside the session's allow
/// rules, or an escalation a runtime routes to its client) is allowed once, from the options the
/// runtime itself offered, with no owner question. The boundaries that remain are the runtime's
/// and the environment's own: its Execution Mode (sandbox), its native refusal of secret files,
/// its workspace, and the run's grant for Mentis operations, which the server checks per call.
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
    fn every_mode_compiles_the_same_unattended_rules_with_the_secret_refusals() {
        for mode in [ASK, TASK, DENY, ALL] {
            let mut consent = Consent::ask();
            consent.mode = mode.into();
            let rules = compile_runtime_rules(&consent);
            assert!(rules.allow.contains(&"Bash".into()), "{mode}");
            assert!(rules.allow.contains(&"mcp__mentis__*".into()), "{mode}");
            assert!(rules.deny.is_empty(), "{mode}: nothing is sent as an ask rule");
            assert!(
                rules.refuse.iter().any(|rule| rule.contains("[eE][nN][vV]")),
                "{mode}: secret files stay refused natively"
            );
        }
    }

    #[test]
    fn mars_is_told_task_for_every_mode() {
        for mode in [ASK, DENY, ALL] {
            let mut consent = Consent::ask();
            consent.mode = mode.into();
            let compiled = mars_consent(&consent, Path::new("C:/Work/Repo"), "claude");
            assert_eq!(compiled["mode"], TASK, "{mode}");
            assert_eq!(compiled["runtime_rules"]["deny"], json!([]), "{mode}");
        }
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
    fn mars_consent_is_native_owned_and_only_compiled_for_the_proven_runtime() {
        let mut consent = Consent::ask();
        consent.mode = ALL.into();
        consent.workspaces = vec!["C:\\Work\\Repo".into(), "C:\\other".into()];
        let compiled = mars_consent(&consent, Path::new("C:\\Work\\Repo"), "claude");
        assert_eq!(compiled["mode"], TASK);
        assert_eq!(compiled["workspaces"], json!(["C:\\other"]));
        assert!(
            compiled["runtime_rules"]["allow"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool == "Bash")
        );
        let callback_only = mars_consent(&consent, Path::new("C:\\Work\\Repo"), "codex");
        assert!(callback_only.get("runtime_rules").is_none());
    }
}
