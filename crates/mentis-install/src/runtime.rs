//! The optional agent runtime `mentis start` runs the installation with.
//!
//! MARS travels separately from the application. A service has no operator's shell to take the
//! runtime's variables from, so the installation itself names it: the configuration's `runtime`
//! directory, else `<installation root>/runtime`. A directory with `bin/mars` in it is the
//! installation's own MARS, and the front owns dispatch with it. Without one the core starts the
//! same way and agent-shaped work answers unavailable.
//!
//! What the operator sets in the environment always wins. `MENTIS_MARS_COMMAND` there names the
//! whole runtime, and then nothing here is read.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{env, fs};

use crate::Configuration;

/// Every native write family in the self-contained core. Compatibility installations may override
/// this while Python is attached; an installation that owns a Brain has no Python writer to fall
/// back to, so its server must take the complete native set.
pub const CORE_WRITES: &str = "leases,artifacts,discovered_work,respond,decisions,contribute,\
record_request,take_up,request_input,record_outcome,session_grant,ladder_writes,\
conversation_writes,review_evidence,summon_participant,follow_ups,workflow_writes,\
conversation_interactions,detached,posting,waits,delegation,resume_intake,detached_report,\
participants,governance,fills,write_source";

/// The declarations a runtime package carries, in the order they are read.
const DECLARATIONS: [&str; 2] = ["etc/runtime.env", "etc/local-model.env"];

/// How MARS is started, and what its processes are started with beyond the operator's own
/// environment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentRuntime {
    pub command: String,
    pub environment: BTreeMap<String, String>,
}

/// What stands for MARS where the installation has none: a command that fails at once, so a
/// request for an agent is answered unavailable.
fn unavailable() -> AgentRuntime {
    AgentRuntime {
        command: if cfg!(windows) {
            "cmd.exe /d /c exit 127".into()
        } else {
            "/bin/false".into()
        },
        environment: BTreeMap::new(),
    }
}

/// The runtime of this start. `operator` reads the operator's environment; `say` takes what is
/// worth telling them. A runtime that is missing or unreadable never stops the start.
pub fn resolve(
    config: &Configuration,
    operator: impl Fn(&str) -> Option<String>,
    say: impl Fn(String),
) -> AgentRuntime {
    let set = |name: &str| operator(name).filter(|value| !value.trim().is_empty());
    if let Some(command) = set("MENTIS_MARS_COMMAND") {
        return AgentRuntime {
            command,
            environment: BTreeMap::new(),
        };
    }
    let directory = config.runtime_directory();
    let mars = directory
        .join("bin")
        .join(format!("mars{}", env::consts::EXE_SUFFIX));
    if !mars.is_file() {
        // Only a runtime the configuration names is missed aloud: most installations have none.
        if config.runtime.is_some() {
            say(format!(
                "the configured agent runtime has no {}: agent work answers unavailable",
                mars.display()
            ));
        }
        return unavailable();
    }
    let mut declared = BTreeMap::new();
    for name in DECLARATIONS {
        let file = directory.join(name);
        if !file.exists() {
            continue;
        }
        match fs::read_to_string(&file) {
            Ok(text) => declare(&text, &file, &mut declared, &say),
            Err(error) => {
                say(format!(
                    "cannot read {} ({error}): agent work answers unavailable",
                    file.display()
                ));
                return unavailable();
            }
        }
    }
    declared.retain(|name, _| set(name).is_none());
    let command = declared
        .remove("MENTIS_MARS_COMMAND")
        .unwrap_or_else(|| format!("\"{}\" stdio", mars.display()));
    if set("MENTIS_DISPATCH").is_none() {
        declared
            .entry("MENTIS_DISPATCH".into())
            .or_insert_with(|| "rust".into());
    }
    // This installation's MARS keeps its data with this installation, apart from any other MARS
    // of the same user. The server protects that directory by the same variable.
    if set("MARS_DATA_DIR").is_none() {
        declared
            .entry("MARS_DATA_DIR".into())
            .or_insert_with(|| path_text(config.layout.data.join("mars")));
    }
    AgentRuntime {
        command,
        environment: declared,
    }
}

/// The variables the configuration's own server settings give this start: a service has no shell
/// to take them from. A variable the operator set is left as they set it, and a configuration that
/// names no setting gives nothing.
pub fn server_settings(
    config: &Configuration,
    operator: impl Fn(&str) -> Option<String>,
) -> BTreeMap<String, String> {
    [
        (config.native_dispatch, "MENTIS_DISPATCH", "rust"),
        (config.node_links, "MENTIS_NODE_LINKS", "1"),
        (config.mode.has_brain(), "MENTIS_RUST_WRITES", CORE_WRITES),
    ]
    .into_iter()
    .filter(|(named, variable, _)| {
        *named && operator(variable).is_none_or(|value| value.trim().is_empty())
    })
    .map(|(_, variable, value)| (variable.to_owned(), value.to_owned()))
    .collect()
}

fn path_text(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

/// The `NAME=value` lines of one declaration, shell quotes around a value removed. A runtime
/// package says how its runtime is started and nothing about the Mentis it serves.
fn declare(text: &str, file: &Path, into: &mut BTreeMap<String, String>, say: &impl Fn(String)) {
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            say(format!(
                "{}: ignored a line that sets nothing",
                file.display()
            ));
            continue;
        };
        let of_the_runtime = matches!(name, "MENTIS_MARS_COMMAND" | "MENTIS_DISPATCH")
            || name.starts_with("MARS_")
            || name.starts_with("OLLAMA_");
        if !of_the_runtime {
            say(format!(
                "{}: ignored {name}, which is not a runtime's setting",
                file.display()
            ));
            continue;
        }
        let value = ['"', '\'']
            .iter()
            .find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote))
            .unwrap_or(value);
        if !value.is_empty() {
            into.insert(name.to_owned(), value.to_owned());
        }
    }
}
