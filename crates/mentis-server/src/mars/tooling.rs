//! What one run can actually do, said once, and the consent facts MARS is given for it.
//!
//! The native reading of `mentis/execution/tooling.py` (`effective`, `render`) and of the
//! consent options `mentis/web/permissions.py` `runtime_options` sends: the same record, the
//! same words and the same options, decided by the runtime's capability contract and never by
//! its name. Nothing here permits anything.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

/// Asked of an execution node on `session/new` (the files the run's secret-file read deny must
/// name are the node's own), and answered by it on the same request's result.
pub const NODE_DENY_META: &str = "mentis/secret_deny";
/// The member of a node's hello that says it computes and applies that deny.
pub const NODE_DENY_FACT: &str = "secret_deny";

const DECLARED: &str = "declared";
const NOT_REPORTED: &str = "not-reported";
const UNRESTRICTED_HOST: &str = "unrestricted-host";
const PRE_TURN: &str = "pre-turn";
const SANDBOX_REVIEWER: &str = "sandbox+runtime-reviewer";
const SANDBOX_CLIENT: &str = "sandbox+client";

/// What every run is told about stopping processes.
const PROCESS_OWNERSHIP: &str = "- Processes: other agents run on this machine as the same user. Stop only the processes you started, by their pid (record a dev server's pid when you start it, then `taskkill /PID <pid> /T /F` or `kill <pid>`). Never stop processes by name (`taskkill /IM`, `Stop-Process -Name`, `Get-Process <name> | Stop-Process`, `pkill`, `killall`): that stops other agents' work too.";

/// What every run on Windows is told about windows on the owner's desktop.
const NO_DESKTOP_WINDOWS: &str = "- Windows on the desktop: the owner is working on this desktop while you run. Open no window on it and take no focus. A command in your shell tool already runs without a window. A process you start so that it outlives the run (a preview or dev server, a launcher) gets a new, visible terminal window unless you say otherwise, so start it hidden: `Start-Process -WindowStyle Hidden ...`; through `Win32_Process.Create`, pass `ProcessStartupInformation = (New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{ ShowWindow = [uint16]0 })`; from Python, `creationflags=subprocess.CREATE_NO_WINDOW`. Never `start`, `cmd /c start`, or a bare `Start-Process` for these. Send its output to a log file. Run browser automation headless unless the owner asked to watch it.";

const BOUNDARY: &str = "Your execution is unrestricted on the host (Execution Mode unrestricted-host, chosen by the owner for this request): your runtime runs as the owner's user on this machine, not in a sandbox or a container, so you can run shell commands, read and write source files, install dependencies, build, test and use Git. It does not extend your Mentis authority: your Mentis operations are still checked against your grant; do not delegate unrelated work, change governance or adopt records beyond what it allows. Deployments, a live Brain and production systems need the owner's approval through Mentis. What completes your task is its objective and Workflow: a commit does not imply a push, merge or deployment unless they ask for it. Reach Mentis only through your Mentis tools: never call its HTTP routes directly or edit Brain, Mentis or MARS data files.";

pub(crate) const SECRET_READ_PATH: &str = "Secret files by name (.env, .env.<env>, id_rsa and other SSH private keys, credentials, credentials.json, auth.json) are refused by your own Read, Grep and Glob tools and kept out of their results. If the work truly needs one, read it with a shell command (for example `cat .env`): that reaches Mentis, which asks the owner, and runs only if they approve (under never-wait consent it is refused instead).";

/// The dependency trees a secret walk never enters, and how many entries it looks at.
const SKIP_DIRS: [&str; 8] = [
    "node_modules",
    ".venv",
    "venv",
    "site-packages",
    ".git",
    "__pycache__",
    ".tox",
    ".mypy_cache",
];
const MAX_ENTRIES: usize = 20_000;

/// A Discipline this run was delivered, as the tooling block places its tools.
#[derive(Clone, Debug, Default)]
pub struct Discipline {
    pub id: String,
    pub name: Value,
    pub tools: Vec<Value>,
}

/// The facts of one run that its tooling block and consent options are read from.
#[derive(Clone, Debug)]
pub struct Facts {
    /// The runtime as MARS names it.
    pub backend: String,
    pub workspace: String,
    pub mcp_servers: Vec<Value>,
    pub requested_model: Option<String>,
    /// `operational.consent.of_run`'s answer for the run, as JSON.
    pub consent: Value,
    /// The backend's raw contract, as MARS declared it.
    pub contract: Option<Value>,
    /// The start's recorded execution mode.
    pub execution_mode: Value,
    pub disciplines: Vec<Discipline>,
    /// Whether the run is on this server's own node: only then can this server read its files.
    pub local: bool,
    /// Whether the node the run is on is Windows.
    pub windows: bool,
}

/// What MARS is told for the run's consent, and what the tooling block says of it.
#[derive(Clone, Debug, Default)]
pub struct ConsentOptions {
    /// Members added to `mars/options`.
    pub options: Map<String, Value>,
    /// For a run on another node that needs the secret-file read deny: what the node is asked
    /// (`NODE_DENY_META`).
    pub node_deny: Option<Value>,
    escalations_to_client: bool,
    secrets_refused: usize,
    secrets_refused_all: bool,
}

fn permission_enforcement(contract: Option<&Value>) -> Option<&Map<String, Value>> {
    let held = contract?
        .get("capabilities")?
        .get("permission_enforcement")?
        .as_object()?;
    // A capability in no state Mentis knows is read as not established (`of_backend`).
    matches!(
        held.get("state").and_then(Value::as_str),
        Some("supported" | "unsupported" | "temporarily-unavailable" | "not-yet-verified")
    )
    .then_some(held)
}

fn enforcement_kind(contract: Option<&Value>) -> Option<&str> {
    permission_enforcement(contract)?.get("kind")?.as_str()
}

fn client_review(contract: Option<&Value>) -> Option<&Map<String, Value>> {
    permission_enforcement(contract)?
        .get("client_review")?
        .get("options")?
        .as_object()
        .filter(|options| !options.is_empty())
}

fn secret_deny_key(contract: Option<&Value>) -> Option<&str> {
    permission_enforcement(contract)?
        .get("secret_read_deny")?
        .get("option")?
        .as_str()
        .filter(|key| !key.is_empty())
}

impl Facts {
    /// Unrestricted host execution on a runtime that does not forward its requests there
    /// (`mode.asks`): nothing is asked while the run works.
    pub fn unasked(&self) -> bool {
        text(&self.execution_mode, "effective") == UNRESTRICTED_HOST
            && !enforcement_kind(self.contract.as_ref())
                .is_some_and(|kind| kind.starts_with("forwarded"))
    }
}

/// Why this run must not start (R1.1): its consent (`consent_mode`) asks or refuses, the owner
/// did not choose unrestricted host execution, and its runtime's contract reports tools of its
/// own that run with no permission request. Selection already keeps such work off such a
/// runtime (`handoff::enforced_requires`); this is the same rule where the run is bound.
pub fn unenforced(facts: &Facts, consent_mode: &str) -> Option<String> {
    if consent_mode == super::permissions::ALL || host_requested(facts) {
        return None;
    }
    let backend = json!({"contract": facts.contract.clone()});
    let tools = super::chooser::unasked_tools(&backend)?;
    Some(format!(
        "{} cannot enforce this work's consent ({consent_mode}): MARS reports it runs {} without \
         a permission request",
        facts.backend,
        tools.join(", ")
    ))
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn strings(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn consent_given(consent: &Value) -> bool {
    consent.is_object() && text(consent, "source") != "none"
}

fn pre_turn_shell(consent: &Value) -> bool {
    match text(consent, "mode") {
        "all" => true,
        "task" => strings(consent, "categories")
            .iter()
            .any(|category| matches!(category.as_str(), "test" | "build" | "run")),
        _ => false,
    }
}

/// The owner selected unrestricted host execution for this run.
fn host_requested(facts: &Facts) -> bool {
    text(&facts.execution_mode, "requested") == UNRESTRICTED_HOST
}

/// `permissions.runtime_options` without the execution mode, which the start already sends,
/// together with what `tooling.for_run` reads beside it.
pub fn consent_options(facts: &Facts) -> ConsentOptions {
    let mut out = ConsentOptions {
        secrets_refused_all: true,
        ..ConsentOptions::default()
    };
    if host_requested(facts) {
        return out;
    }
    let contract = facts.contract.as_ref();
    let review = client_review(contract);
    let deny_key = secret_deny_key(contract);
    let pre_turn = enforcement_kind(contract) == Some(PRE_TURN);
    if !(pre_turn || review.is_some() || deny_key.is_some()) {
        return out;
    }
    let consent = &facts.consent;
    let mode = text(consent, "mode");
    if let Some(key) = deny_key
        && mode != "all"
    {
        if facts.local {
            let mut roots = vec![facts.workspace.clone()];
            roots.extend(strings(consent, "workspaces"));
            let (paths, complete) = exact_secret_deny(&roots, MAX_ENTRIES);
            out.secrets_refused = paths.len();
            out.secrets_refused_all = complete;
            if !paths.is_empty() {
                out.options.insert(key.to_owned(), json!(paths));
            }
        } else {
            // THE NODE'S OWN FILES: it walks them and adds the deny to the options it hands
            // its MARS, before the session opens. Until it says so nothing is claimed refused.
            let mut roots = vec![facts.workspace.clone()];
            roots.extend(strings(consent, "workspaces"));
            out.node_deny = Some(json!({"option": key, "roots": roots}));
            out.secrets_refused_all = false;
        }
    }
    if !consent_given(consent) {
        return out;
    }
    if let Some(review) = review
        && matches!(mode, "task" | "deny" | "all")
    {
        out.escalations_to_client = true;
        out.options.extend(review.clone());
    }
    if !pre_turn {
        return out;
    }
    if mode == "all" {
        out.options.insert("allow".into(), json!(["command(*)"]));
        out.options.insert("allow_given_mcp".into(), json!(true));
    } else if pre_turn_shell(consent) {
        out.options.insert("allow".into(), json!(["command(*)"]));
    }
    out
}

impl ConsentOptions {
    /// What the node reports it applied (`NODE_DENY_META` on the opened session). A node that was
    /// asked and says nothing has not applied it: the run must not be sent its prompt.
    pub fn applied_on_node(&mut self, report: Option<&Value>) -> Result<(), String> {
        let Some(asked) = self.node_deny.as_ref() else {
            return Ok(());
        };
        let applied = report.and_then(|report| {
            (report.get("option") == asked.get("option")).then_some(())?;
            Some((
                report.get("refused")?.as_u64()?,
                report.get("complete")?.as_bool()?,
            ))
        });
        let Some((refused, complete)) = applied else {
            return Err(
                "the execution node did not say it applied the secret-file read deny this run needs; nothing was sent to it"
                    .into(),
            );
        };
        self.secrets_refused = refused as usize;
        self.secrets_refused_all = complete;
        Ok(())
    }
}

/// Why this run may not start on its node: it needs the secret-file read deny and the node does
/// not say it can apply it. A run on another node never has weaker protection than a local one.
pub fn node_cannot_deny(facts: &Facts, consent: &Value, node_denies: bool) -> Option<String> {
    let mut facts = facts.clone();
    facts.consent = consent.clone();
    (!facts.local && !node_denies && consent_options(&facts).node_deny.is_some()).then(|| {
        format!(
            "runtime {} is refused secret files by exact path on this server, and the chosen execution node cannot compute that deny for its own workspace (its Mentis build predates it); the run was not started without the protection",
            facts.backend
        )
    })
}

fn not_reported(why: &str) -> Value {
    json!({"how": NOT_REPORTED, "why": why})
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}

fn member<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

fn list_of<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn mcp_reason(reason: &Value) -> Value {
    let said = match reason.as_str() {
        Some("other-brain") => Some("another Mentis Brain"),
        Some("mentis-outside-execution") => Some("this Mentis without your run's grant"),
        Some("mentis-unverified") => Some("a Mentis surface whose Brain is not stated"),
        Some("owner-denied") => Some("denied by the owner's MCP policy"),
        Some("owner-not-allowed") => Some("not allowed by the owner's MCP policy"),
        _ => None,
    };
    match said {
        Some(said) => json!(said),
        None if truthy(reason) => reason.clone(),
        None => json!("excluded"),
    }
}

fn sorted_names<'a>(items: impl Iterator<Item = &'a Value>) -> Vec<String> {
    let mut names: Vec<String> = items
        .filter_map(|item| item.get("name").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// `tooling.effective`: MARS's report for the session joined with what Mentis declares for the
/// run. `meta` is `_meta["mars/tooling"]` with `mars/mcp` laid over it, as the dispatcher does.
pub fn effective(meta: Option<&Value>, facts: &Facts, options: &ConsentOptions) -> Value {
    let empty = json!({});
    let m = meta.filter(|value| value.is_object()).unwrap_or(&empty);
    let reported = truthy(m);
    let why = if reported {
        "MARS did not report it"
    } else {
        "this MARS does not report its tooling"
    };
    let why_of = |value: &Value| -> String {
        match value.as_str().filter(|text| !text.is_empty()) {
            Some(text) => text.to_owned(),
            None => why.to_owned(),
        }
    };
    let declared_shell = member(m, "shell");
    let shell = if declared_shell.is_object()
        && text(declared_shell, "how") == DECLARED
        && truthy(member(declared_shell, "name"))
    {
        declared_shell.clone()
    } else {
        json!({
            "name": null,
            "how": NOT_REPORTED,
            "per_call": truthy(member(declared_shell, "per_call")),
            "why": why_of(member(declared_shell, "why")),
        })
    };
    let tools = match member(m, "tools") {
        Value::Array(items) if text(m, "tools_how") == DECLARED => json!({
            "how": DECLARED,
            "list": items
                .iter()
                .filter(|tool| tool.is_object())
                .map(|tool| json!({"name": member(tool, "name"), "kind": member(tool, "kind")}))
                .collect::<Vec<_>>(),
        }),
        _ => not_reported(&why_of(member(m, "tools_why_not"))),
    };
    let edit = member(m, "native_edit");
    let native_edit =
        if edit.is_object() && text(edit, "how") == DECLARED && !member(edit, "value").is_null() {
            edit.clone()
        } else {
            not_reported(&why_of(member(edit, "why")))
        };
    let model = member(m, "model");
    let model = if model.is_object() && truthy(member(model, "id")) {
        model.clone()
    } else if let Some(requested) = facts.requested_model.as_deref().filter(|v| !v.is_empty()) {
        json!({"id": requested, "how": DECLARED, "by": "mentis"})
    } else {
        not_reported(why)
    };
    let mcp = member(m, "mcp");
    let given = mcp.is_object() && member(mcp, "given").is_array();
    let mcp_servers = if given {
        sorted_names(list_of(mcp, "given"))
    } else {
        sorted_names(facts.mcp_servers.iter())
            .into_iter()
            .filter(|name| !name.is_empty())
            .collect()
    };
    let mut not_given = Vec::new();
    if mcp.is_object() {
        for excluded in list_of(mcp, "excluded") {
            if excluded.is_object()
                && truthy(member(excluded, "name"))
                && !truthy(member(excluded, "replaced_by_client"))
            {
                not_given.push(json!({
                    "name": member(excluded, "name"),
                    "why": mcp_reason(member(excluded, "reason")),
                }));
            }
        }
        for unavailable in list_of(mcp, "unavailable") {
            if unavailable.is_object() && truthy(member(unavailable, "why")) {
                not_given.push(json!({
                    "name": member(unavailable, "name"),
                    "why": member(unavailable, "why"),
                }));
            }
        }
    }
    let notes: Vec<Value> = list_of(mcp, "given")
        .filter(|server| server.is_object() && member(server, "note").is_string())
        .map(|server| json!({"name": member(server, "name"), "note": member(server, "note")}))
        .collect();
    let command_cwd = match text(m, "command_cwd") {
        "per-call" => "per-call",
        "session" => "session",
        _ => NOT_REPORTED,
    };
    let strings_of = |key: &str| -> Vec<Value> {
        list_of(m, key)
            .filter(|item| item.is_string())
            .cloned()
            .collect()
    };
    let consent = if consent_given(&facts.consent) {
        json!({
            "mode": member(&facts.consent, "mode"),
            "label": member(&facts.consent, "label"),
            "workspaces": member(&facts.consent, "workspaces"),
            "categories": member(&facts.consent, "categories"),
        })
    } else {
        json!({"mode": "ask"})
    };
    let mode = &facts.execution_mode;
    let execution_mode = if truthy(mode) {
        let applied = member(m, "sandbox").is_object()
            && member(member(member(m, "sandbox"), "execution_mode"), "name")
                == member(mode, "effective");
        json!({
            "name": member(mode, "effective"),
            "requested": member(mode, "requested"),
            "source": member(mode, "source"),
            "isolation": member(mode, "isolation"),
            "container": false,
            "applied": applied,
        })
    } else {
        Value::Null
    };
    let mut disciplines: Vec<&str> = facts.disciplines.iter().map(|d| d.id.as_str()).collect();
    disciplines.sort_unstable();
    json!({
        "backend": facts.backend,
        "version": member(m, "version"),
        "model": model,
        "shell": shell,
        "tools": tools,
        "native_edit": native_edit,
        "command_cwd": command_cwd,
        "cwd": {"path": facts.workspace, "how": DECLARED},
        "additional_directories": strings_of("additional_directories"),
        "mcp_servers": mcp_servers,
        "mcp_not_given": not_given,
        "mcp_notes": notes,
        "sandbox": if member(m, "sandbox").is_object() {
            member(m, "sandbox").clone()
        } else {
            not_reported(why)
        },
        "limitations": strings_of("limitations"),
        "consent": consent,
        "reported_by_mars": reported,
        "permission_enforcement": enforcement_kind(facts.contract.as_ref()),
        "escalations_to": options.escalations_to_client.then_some("client"),
        "secrets_refused": options.secrets_refused,
        "execution_mode": execution_mode,
        "secrets_refused_all": options.secrets_refused_all,
        "disciplines": disciplines,
    })
}

/// A value as Python's f-string writes it.
fn said(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn shell_word(name: &str) -> &str {
    match name {
        "powershell" => "PowerShell",
        "bash" => "Bash",
        "cmd" => "cmd",
        other => other,
    }
}

/// The shells to write commands for: the declared one, else both.
fn shells(eff: &Value) -> Vec<&'static str> {
    match text(member(eff, "shell"), "name") {
        "powershell" => vec!["powershell"],
        "bash" => vec!["bash"],
        _ => vec!["powershell", "bash"],
    }
}

fn msys(path: &str) -> String {
    let path = path.replace('\\', "/");
    let mut chars = path.chars();
    match (chars.next(), chars.next()) {
        (Some(drive), Some(':')) => {
            format!("/{}{}", drive.to_lowercase(), &path[drive.len_utf8() + 1..])
        }
        _ => path,
    }
}

fn run_in(directory: &str, shell: &str, command: &str) -> String {
    if shell == "powershell" {
        format!("Set-Location '{directory}'; {command}")
    } else {
        format!("cd '{}' && {command}", msys(directory))
    }
}

/// `os.path.join` of a directory and one name, on the node the run is on.
fn join(directory: &str, name: &str, windows: bool) -> String {
    let separator = if windows { '\\' } else { '/' };
    let ends = directory.ends_with('/')
        || (windows && (directory.ends_with('\\') || directory.ends_with(':')));
    if directory.is_empty() || ends {
        format!("{directory}{name}")
    } else {
        format!("{directory}{separator}{name}")
    }
}

fn has_shell_tool(eff: &Value) -> Option<bool> {
    let tools = member(eff, "tools");
    (text(tools, "how") == DECLARED)
        .then(|| list_of(tools, "list").any(|tool| text(tool, "kind") == "execute"))
}

fn tool_line(word: &str, eff: &Value, workspace: &str, facts: &Facts) -> String {
    let lower = word.to_lowercase();
    if lower.contains("bridge") || lower.starts_with("mentis") {
        let attached = list_of(eff, "mcp_servers").any(|name| name.as_str() == Some("mentis"));
        return if attached {
            format!(
                "- {word}: attached to this run as the `mentis` MCP server; every call is checked against your grant"
            )
        } else {
            format!("- {word}: not attached to this run")
        };
    }
    if has_shell_tool(eff) == Some(false) {
        return format!("- {word}: not available in this run (none of your tools runs commands)");
    }
    let shells = shells(eff);
    let file = |path: &str| facts.local && Path::new(path).is_file();
    let forms: Vec<(&str, String)> = if lower.contains("pytest") {
        let mut venv = workspace.to_owned();
        for part in [".venv", "Scripts", "python.exe"] {
            venv = join(&venv, part, facts.windows);
        }
        shells
            .iter()
            .map(|shell| {
                let python = if !file(&venv) {
                    "python".to_owned()
                } else if *shell == "powershell" {
                    format!("& '{venv}'")
                } else {
                    format!("'{}'", msys(&venv))
                };
                (
                    *shell,
                    run_in(
                        workspace,
                        shell,
                        &format!("{python} -m pytest -q <test files>"),
                    ),
                )
            })
            .collect()
    } else if lower.contains("npm") {
        let web = join(
            &join(workspace, "apps", facts.windows),
            "fluid-web",
            facts.windows,
        );
        let package = [workspace.to_owned(), web]
            .into_iter()
            .find(|directory| file(&join(directory, "package.json", facts.windows)));
        let Some(package) = package else {
            return format!(
                "- {word}: no package.json in your working directory or apps/fluid-web"
            );
        };
        shells
            .iter()
            .map(|shell| (*shell, run_in(&package, shell, "npm test")))
            .collect()
    } else if lower == "git" || lower.starts_with("git ") {
        shells
            .iter()
            .map(|shell| (*shell, run_in(workspace, shell, "git status")))
            .collect()
    } else {
        return format!(
            "- {word}: named by the Discipline; whether it is reachable here is not reported"
        );
    };
    let many = forms.len() > 1;
    let said = forms
        .iter()
        .map(|(shell, form)| {
            if many {
                format!("`{form}` ({})", shell_word(shell))
            } else {
                format!("`{form}`")
            }
        })
        .collect::<Vec<_>>()
        .join("; ");
    format!("- {word}: {said}")
}

fn names(value: &Value, key: &str) -> Vec<String> {
    list_of(value, key).map(said).collect()
}

/// `tooling.render`: the run's tooling in a few lines, then each Discipline's tools placed in
/// this run.
pub fn render(eff: &Value, facts: &Facts) -> String {
    let shell = member(eff, "shell");
    let model = member(eff, "model");
    let mut lines = vec![
        "Your tooling for this run, as MARS and Mentis report it. It permits nothing: what you may do is your grant and the run consent; a tool named here or in a Discipline is not permission.".to_owned(),
    ];
    let version = member(eff, "version");
    lines.push(format!(
        "- Runtime: {}{}{}",
        said(member(eff, "backend")),
        if truthy(version) {
            format!(" {}", said(version))
        } else {
            String::new()
        },
        if truthy(member(model, "id")) {
            format!("; model {}", said(member(model, "id")))
        } else {
            "; model not reported".into()
        }
    ));
    if truthy(member(shell, "name")) {
        let name = said(member(shell, "name"));
        lines.push(format!(
            "- Shell: {} (declared). Write commands in its syntax.",
            shell_word(&name)
        ));
    } else if truthy(member(shell, "per_call")) {
        lines.push("- Shell: not reported before you run a command. Your runtime chooses PowerShell or Bash itself; use the syntax of the shell tool you actually call.".into());
    } else {
        lines.push("- Shell: not reported.".into());
    }
    let workspace = member(member(eff, "cwd"), "path");
    let extra = names(eff, "additional_directories");
    lines.push(format!(
        "- Working directory: {}{}",
        said(workspace),
        if extra.is_empty() {
            String::new()
        } else {
            format!("; also reachable: {}", extra.join(", "))
        }
    ));
    let command_cwd = text(eff, "command_cwd");
    let may_run = has_shell_tool(eff) != Some(false);
    if command_cwd == "session" && may_run {
        lines.push("- Where a command runs: every shell command starts in the working directory above (declared); a `cd` does not carry over to the next command.".into());
    } else if command_cwd != "per-call" && may_run {
        let forms = shells(eff)
            .iter()
            .map(|shell| {
                format!(
                    "{} `{}`",
                    shell_word(shell),
                    run_in("C:\\dir", shell, "...")
                )
            })
            .collect::<Vec<_>>()
            .join(" or ");
        lines.push(format!(
            "- Where a command runs: your shell's current directory is not reported after a command. A command that runs a program or uses relative paths is read as routine only when it starts by setting an absolute directory: {forms}; otherwise it is asked (or refused, under never-wait consent)."
        ));
    }
    let tools = member(eff, "tools");
    if text(tools, "how") == DECLARED {
        lines.push(format!(
            "- Your tools: {}",
            list_of(tools, "list")
                .map(|tool| format!(
                    "{} ({})",
                    said(member(tool, "name")),
                    said(member(tool, "kind"))
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    } else {
        lines.push("- Your tools: not reported (your runtime does not list them).".into());
    }
    let edit = member(eff, "native_edit");
    if text(edit, "how") == DECLARED {
        let how = if truthy(member(edit, "value")) {
            "your own edit tool."
        } else if may_run {
            "no edit tool; files change only through your commands."
        } else {
            "none: you cannot change files."
        };
        lines.push(format!("- File editing: {how}"));
    }
    let servers = names(eff, "mcp_servers");
    if !servers.is_empty() {
        lines.push(format!("- MCP servers: {}", servers.join(", ")));
    }
    for note in list_of(eff, "mcp_notes") {
        lines.push(format!(
            "- MCP server {}: {}",
            said(member(note, "name")),
            said(member(note, "note"))
        ));
    }
    for gone in list_of(eff, "mcp_not_given") {
        let name = member(gone, "name");
        lines.push(format!(
            "- MCP server not available here: {} ({})",
            if truthy(name) {
                said(name)
            } else {
                "some".into()
            },
            said(member(gone, "why"))
        ));
    }
    let sandbox = member(eff, "sandbox");
    let mode = member(eff, "execution_mode");
    let unrestricted = text(mode, "name") == UNRESTRICTED_HOST;
    // `host` only when MARS reported applying it.
    let host = unrestricted && truthy(member(mode, "applied"));
    if unrestricted {
        lines.push(if host {
            format!("- Execution: {BOUNDARY}")
        } else {
            "- Execution: unrestricted host execution was selected for this run but MARS did not report applying it; your runtime's own sandbox and permissions may still apply.".into()
        });
    } else if let Some(members) = sandbox.as_object()
        && !members.is_empty()
        && text(sandbox, "how") != NOT_REPORTED
    {
        let mut held: Vec<(&String, &Value)> = members
            .iter()
            .filter(|(_, value)| value.is_string() || value.is_boolean())
            .collect();
        held.sort_by(|left, right| left.0.cmp(right.0));
        if !held.is_empty() {
            lines.push(format!(
                "- Sandbox: {}",
                held.iter()
                    .map(|(key, value)| format!("{key} {}", said(value)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    lines.push(PROCESS_OWNERSHIP.into());
    if facts.windows {
        lines.push(NO_DESKTOP_WINDOWS.into());
    }
    let consent = member(eff, "consent");
    let consent_mode = text(consent, "mode");
    if text(eff, "backend") == "claude" && consent_mode != "all" {
        lines.push(format!("- Secret files: {SECRET_READ_PATH}"));
    }
    let enforcement = text(eff, "permission_enforcement");
    if enforcement == PRE_TURN && !host {
        if pre_turn_shell(consent) {
            lines.push("- Shell commands: allowed in this run by the owner's consent, decided before you started (your runtime cannot ask mid-run).".into());
        } else {
            lines.push("- Shell commands: NOT permitted in this run. The owner's consent does not include test, build or run, and your runtime cannot ask for permission mid-run: a shell command you attempt is refused, and the refusal comes back to you as a failed tool call. Carry on with your own file read and list tools and the Mentis tools, and say plainly in your outcome what you could not do.".into());
        }
    }
    let refused = member(eff, "secrets_refused");
    if truthy(refused) {
        let partial = if truthy(member(eff, "secrets_refused_all")) {
            ""
        } else {
            "Not every such file could be listed, and a file created later is not among them: "
        };
        lines.push(format!(
            "- Secret files: {} file(s) in your workspaces named as secrets (.env, .env.<env>, SSH private keys, credentials, credentials.json, auth.json), found when this run started, are refused to your file tools and to commands in your sandbox by their exact path, by the owner's consent; the refusal comes back to you as a failed tool call. {partial}Do not read files named as secrets in any other way.",
            said(refused)
        ));
    }
    let kind = if enforcement == SANDBOX_REVIEWER && text(eff, "escalations_to") == "client" {
        SANDBOX_CLIENT
    } else {
        enforcement
    };
    if (kind == SANDBOX_REVIEWER || kind == SANDBOX_CLIENT)
        && matches!(consent_mode, "task" | "deny")
        && !host
    {
        let categories = strings(consent, "categories");
        let missing: Vec<&str> = mentis_ops::consent::DEFAULT_CATEGORIES
            .iter()
            .copied()
            .filter(|category| !categories.iter().any(|held| held == category))
            .collect();
        let includes = if categories.is_empty() {
            "nothing".to_owned()
        } else {
            categories.join(", ")
        };
        let without = if missing.is_empty() {
            String::new()
        } else {
            format!(
                "; it does NOT include {}: do not do those, and report them as not permitted by the owner's consent",
                missing.join(", ")
            )
        };
        let route = if kind == SANDBOX_REVIEWER {
            ". Approval to leave the sandbox is decided by your runtime's own reviewer, not by the owner: ask for it only for operations the consent includes."
        } else {
            ". When your sandbox blocks an operation the consent includes (for example a commit: your sandbox keeps the Git directory read-only), request to run it outside the sandbox with your runtime's own escalated-permissions request (no Mentis tool is needed); that request is asked of Mentis, which decides it by the owner's consent: allowed at once when the consent includes it, otherwise refused or asked of the owner."
        };
        lines.push(format!(
            "- Consent is yours to keep: your runtime runs commands inside its sandbox without asking Mentis, so nothing stops an operation the owner's consent leaves out. It includes {includes}{without}{route}"
        ));
    }
    for limitation in list_of(eff, "limitations") {
        lines.push(format!("- Limitation: {}", said(limitation)));
    }
    let directory = if truthy(workspace) {
        said(workspace)
    } else {
        ".".into()
    };
    let mut disciplines: Vec<&Discipline> = facts.disciplines.iter().collect();
    disciplines.sort_by(|left, right| left.id.cmp(&right.id));
    for discipline in disciplines {
        let named: Vec<&str> = discipline.tools.iter().filter_map(Value::as_str).collect();
        if named.is_empty() {
            continue;
        }
        lines.push(format!(
            "How the Discipline \"{}\" applies here (its tools, as this run can reach them):",
            said(&discipline.name)
        ));
        lines.extend(
            named
                .iter()
                .map(|tool| tool_line(tool, eff, &directory, facts)),
        );
    }
    lines.join("\n")
}

/// What MARS said the session can reach: `mars/tooling` with `mars/mcp` laid over it.
pub fn reported(meta: Option<&Value>) -> Option<Value> {
    let meta = meta?;
    let tooling = meta.get("mars/tooling").filter(|value| value.is_object());
    match meta.get("mars/mcp").filter(|value| value.is_object()) {
        Some(mcp) => {
            let mut held = tooling
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            held.insert("mcp".into(), mcp.clone());
            Some(Value::Object(held))
        }
        None => tooling.cloned(),
    }
}

/// `mars.with_tooling`: the prompt with the run's tooling context before the closing
/// "# Before you return" block when it has one, so that block stays the last thing read.
pub fn with_tooling(prompt: &str, told: &str) -> String {
    match prompt.rfind("\n# Before you return") {
        Some(at) => format!("{}{told}\n\n---\n\n{}", &prompt[..=at], &prompt[at + 1..]),
        None => format!("{prompt}\n\n---\n{told}"),
    }
}

/// [`with_tooling`], with the prompt's spans following the insertion (`tooling`, and the split
/// that sets it off). The text is exactly `with_tooling`'s.
pub fn with_tooling_traced(
    prompt: &str,
    told: &str,
    manifest: Option<&mut super::manifest::Manifest>,
) -> String {
    let out = with_tooling(prompt, told);
    if let Some(manifest) = manifest {
        match prompt.rfind("\n# Before you return") {
            Some(at) => manifest.inserted(
                &out,
                at + 1,
                &[("tooling", told.len()), ("split", "\n\n---\n\n".len())],
            ),
            None => manifest.inserted(
                &out,
                prompt.len(),
                &[("split", "\n\n---\n".len()), ("tooling", told.len())],
            ),
        }
    }
    out
}

fn hard_secret(name: &str) -> bool {
    let name = name.to_lowercase();
    super::permissions::HARD_SECRET_GLOBS.iter().any(|pattern| {
        let pattern = pattern.to_lowercase();
        match pattern.split_once('*') {
            Some((head, tail)) => {
                name.len() >= head.len() + tail.len()
                    && name.starts_with(head)
                    && name.ends_with(tail)
            }
            None => name == pattern,
        }
    })
}

/// What a node does with `NODE_DENY_META` of a `session/new`: the exact secret paths under the
/// roots that are its own directories, added to `mars/options`, and the report it answers with.
pub fn apply_node_deny(meta: &mut Map<String, Value>) -> Option<Value> {
    let asked = meta.remove(NODE_DENY_META)?;
    let option = asked
        .get("option")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())?
        .to_owned();
    let (paths, complete) = exact_secret_deny(&strings(&asked, "roots"), MAX_ENTRIES);
    let refused = paths.len();
    if refused > 0 {
        let options = meta
            .entry("mars/options")
            .or_insert_with(|| Value::Object(Map::new()));
        // Options that are not an object cannot take the deny: it is not reported applied.
        options
            .as_object_mut()?
            .insert(option.clone(), json!(paths));
    }
    Some(json!({"option": option, "refused": refused, "complete": complete}))
}

/// `exact_secret_deny`: the hard secrets by name under these directories that a runtime can be
/// told to refuse by exact path, and whether that covers every one a complete walk found.
fn exact_secret_deny(roots: &[String], limit: usize) -> (Vec<String>, bool) {
    let mut found: Vec<String> = Vec::new();
    let mut seen = 0usize;
    let mut complete = true;
    let mut walked: Vec<PathBuf> = Vec::new();
    for root in roots.iter().filter(|root| !root.is_empty()) {
        // `os.path.normpath`: redundant separators and `.` removed, this platform's slashes.
        let root: PathBuf = Path::new(root).components().collect();
        if walked.contains(&root) || !root.is_dir() {
            continue;
        }
        walked.push(root.clone());
        // `os.walk`: this directory first, then each of its directories in turn.
        let mut pending = vec![root];
        while let Some(here) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&here) else {
                continue;
            };
            let mut directories = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = entry.path();
                if path.is_dir() {
                    if SKIP_DIRS.contains(&name.to_lowercase().as_str()) {
                        continue;
                    }
                    seen += 1;
                    // A symbolic link to a directory is counted and not walked (a Windows
                    // directory link is walked: more is refused, never less).
                    if cfg!(windows) || !entry.file_type().is_ok_and(|kind| kind.is_symlink()) {
                        directories.push(path);
                    }
                } else {
                    seen += 1;
                    if hard_secret(&name) {
                        found.push(path.to_string_lossy().into_owned());
                    }
                }
            }
            if seen >= limit {
                complete = false;
                break;
            }
            pending.extend(directories.into_iter().rev());
        }
        if !complete {
            break;
        }
    }
    found.sort();
    found.dedup();
    let all = found.len();
    // A glob or group character anywhere would refuse the whole list in MARS.
    found.retain(|path| !path.contains(['*', '?', '[', ']', '{', '}', '(', ')']));
    let complete = complete && found.len() == all;
    (found, complete)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(contract: Value, consent: Value) -> Facts {
        Facts {
            backend: "agy".into(),
            workspace: "/nowhere".into(),
            mcp_servers: vec![json!({"name": "mentis"})],
            requested_model: None,
            consent,
            contract: Some(contract),
            execution_mode: Value::Null,
            disciplines: Vec::new(),
            local: true,
            windows: false,
        }
    }

    fn enforcement(kind: &str, extra: Value) -> Value {
        let mut held = json!({"state": "supported", "kind": kind});
        held.as_object_mut()
            .unwrap()
            .extend(extra.as_object().cloned().unwrap_or_default());
        json!({"capabilities": {"permission_enforcement": held}})
    }

    fn consent(mode: &str, categories: &[&str]) -> Value {
        json!({"mode": mode, "categories": categories, "workspaces": [], "source": "request",
               "label": mode})
    }

    /// R1.1: the bound run is refused, with the reason, where its consent asks or refuses and
    /// its runtime's contract reports tools it runs unasked; Approve All and the owner's own
    /// host execution ask nothing.
    #[test]
    fn a_run_whose_consent_asks_is_refused_on_a_runtime_that_runs_tools_unasked() {
        let unasked = enforcement(
            "pre-turn",
            json!({"unasked": [{"tool": "search_web", "does": "searches the web"}]}),
        );
        for mode in ["ask", "task", "deny"] {
            let why = unenforced(&facts(unasked.clone(), consent(mode, &[])), mode)
                .expect("refused");
            assert!(why.contains("search_web (searches the web)") && why.contains(mode), "{why}");
        }
        assert!(unenforced(&facts(unasked.clone(), consent("all", &[])), "all").is_none());
        let mut host = facts(unasked.clone(), consent("task", &[]));
        host.execution_mode = json!({"requested": "unrestricted-host", "effective": "unrestricted-host"});
        assert!(unenforced(&host, "task").is_none());
        // a runtime default of host, not the owner's choice, still asks
        let mut default_host = facts(unasked, consent("task", &[]));
        default_host.execution_mode = json!({"requested": null, "effective": "unrestricted-host"});
        assert!(unenforced(&default_host, "task").is_some());
        let enforced = enforcement("forwarded", json!({}));
        assert!(unenforced(&facts(enforced, consent("ask", &[])), "ask").is_none());
    }

    #[test]
    fn a_pre_turn_runtime_is_given_the_shell_rule_only_where_consent_has_it() {
        let contract = enforcement("pre-turn", json!({}));
        let task = consent_options(&facts(contract.clone(), consent("task", &["read", "test"])));
        assert_eq!(task.options["allow"], json!(["command(*)"]));
        let narrow = consent_options(&facts(contract.clone(), consent("task", &["read"])));
        assert!(narrow.options.is_empty());
        let deny = consent_options(&facts(contract.clone(), consent("deny", &["test"])));
        assert!(deny.options.is_empty());
        let all = consent_options(&facts(contract.clone(), consent("all", &[])));
        assert_eq!(all.options["allow_given_mcp"], json!(true));
        let none = consent_options(&facts(
            contract,
            json!({"mode": "task", "categories": ["test"], "source": "none"}),
        ));
        assert!(none.options.is_empty());
    }

    #[test]
    fn host_execution_sends_no_consent_option_and_a_review_route_needs_consent() {
        let contract = enforcement(
            "sandbox+runtime-reviewer",
            json!({"client_review": {"options": {"escalations": "client"}}}),
        );
        let given = facts(contract.clone(), consent("task", &["read"]));
        let options = consent_options(&given);
        assert_eq!(options.options["escalations"], json!("client"));
        let told = render(&effective(None, &given, &options), &given);
        assert!(told.contains("it does NOT include edit, test, build, run, git"));
        assert!(told.contains("that request is asked of Mentis"));
        assert!(told.contains("Never stop processes by name"));
        let asked = consent_options(&facts(contract.clone(), consent("ask", &[])));
        assert!(asked.options.is_empty());
        let mut host = facts(contract, consent("task", &["read"]));
        host.execution_mode = json!({"requested": "unrestricted-host"});
        assert!(consent_options(&host).options.is_empty());
    }

    #[test]
    fn secrets_are_refused_by_exact_path_on_this_node_only() {
        let root = std::env::temp_dir().join(format!("mentis-tooling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for file in [
            ".env",
            "a/.ENV.production",
            "a/.env.dev.local",
            "a/notes.txt",
            "node_modules/.env",
            "b(1)/auth.json",
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        let contract = enforcement(
            "pre-turn",
            json!({"secret_read_deny": {"option": "deny_read"}}),
        );
        let mut here = facts(contract.clone(), consent("ask", &[]));
        here.workspace = root.to_string_lossy().into_owned();
        let options = consent_options(&here);
        let denied: Vec<String> = options.options["deny_read"]
            .as_array()
            .unwrap()
            .iter()
            .map(|path| path.as_str().unwrap().replace('\\', "/"))
            .collect();
        assert_eq!(denied.len(), 3, "{denied:?}");
        assert!(denied.iter().all(|path| !path.contains("node_modules")));
        // The folder with a group character is left out, and the run is told the cover is partial.
        assert!(!options.secrets_refused_all);
        let told = render(&effective(None, &here, &options), &here);
        assert!(told.contains("3 file(s) in your workspaces named as secrets"));
        assert!(told.contains("Not every such file could be listed"));
        let all = facts(contract.clone(), consent("all", &[]));
        assert!(!consent_options(&all).options.contains_key("deny_read"));
        // On another node nothing is walked here: the node is asked, over the same roots.
        let mut elsewhere = here.clone();
        elsewhere.local = false;
        let mut options = consent_options(&elsewhere);
        assert!(!options.options.contains_key("deny_read"));
        assert_eq!(options.secrets_refused, 0);
        let asked = options.node_deny.clone().unwrap();
        assert_eq!(asked["option"], "deny_read");
        assert_eq!(asked["roots"], json!([here.workspace]));
        // The node computes the same deny a local run gets, and the run is told what it applied.
        let mut meta = json!({"mars/options": {"model": "m"}, "mentis/secret_deny": asked})
            .as_object()
            .unwrap()
            .clone();
        let report = apply_node_deny(&mut meta).unwrap();
        assert!(!meta.contains_key(NODE_DENY_META));
        assert_eq!(meta["mars/options"]["model"], "m");
        assert_eq!(
            meta["mars/options"]["deny_read"],
            consent_options(&here).options["deny_read"]
        );
        assert_eq!(
            report,
            json!({"option": "deny_read", "refused": 3, "complete": false})
        );
        assert!(options.applied_on_node(None).is_err());
        assert!(
            options
                .applied_on_node(Some(
                    &json!({"option": "other", "refused": 0, "complete": true})
                ))
                .is_err()
        );
        options.applied_on_node(Some(&report)).unwrap();
        let told = render(&effective(None, &elsewhere, &options), &elsewhere);
        assert!(told.contains("3 file(s) in your workspaces named as secrets"));
        // A node that cannot compute it is refused; Approve All carries no deny anywhere.
        let ask = json!({"mode": "ask", "source": "none", "workspaces": []});
        assert!(
            node_cannot_deny(&elsewhere, &ask, false)
                .unwrap()
                .contains("was not started without the protection")
        );
        assert!(node_cannot_deny(&elsewhere, &ask, true).is_none());
        assert!(node_cannot_deny(&here, &ask, false).is_none());
        assert!(node_cannot_deny(&elsewhere, &consent("all", &[]), false).is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_closing_block_stays_last() {
        let prompt = "# Your task\n\nDo it.\n\n---\n\n# Before you return\n\nCheck.";
        assert_eq!(
            with_tooling(prompt, "TOLD"),
            "# Your task\n\nDo it.\n\n---\n\nTOLD\n\n---\n\n# Before you return\n\nCheck."
        );
        assert_eq!(with_tooling("bare", "TOLD"), "bare\n\n---\nTOLD");
    }
}
