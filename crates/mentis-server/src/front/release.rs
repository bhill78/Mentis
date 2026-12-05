//! A governed run may initiate the existing mechanical TEST deployment tool.
//!
//! This module contains no deployment logic. It validates the bounded operation shape and starts
//! `tools/env/mentis_env.py deploy test`; that tool remains the sole owner of preflight, drain,
//! switch, verification and recovery. Authority is checked by the worker door before this module
//! is called. Production is deliberately unreachable from a run.
//!
//! WHICH TOOL. The release tool, its Python, its environments file and the folder its output is
//! kept in are the ones the release tool itself wrote into TEST's launcher when it started TEST
//! (`MENTIS_RELEASE_PYTHON`, `MENTIS_RELEASE_TOOL`, `MENTIS_RELEASE_CONFIG`, `MENTIS_RELEASE_LOGS`,
//! `mentis_env.py::_release_tooling`): the same ones every other deploy of TEST uses. When any is
//! missing the operation refuses in words. Nothing is looked up on PATH or relative to the
//! serving release's folder.
//!
//! OUTLIVING THIS FRONT. The deploy stops this very front while it switches TEST, and the release
//! tool's stop may end in `taskkill /T` (or a process-group kill elsewhere) of the front's tree.
//! So the deploy must not be in that tree: it is started by a short-lived intermediate (the
//! release Python running `DETACH`) which starts it in its own process group / session and exits
//! at once. The deploy's parent is then gone, so no tree kill of the front reaches it, and no
//! scheduled task or other persistent object is needed. The intermediate is waited for, so it
//! never lingers (no zombie on Unix).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Map, Value, json};

pub const OP: &str = "initiate_release";
const WAIT_DEFAULT_S: u64 = 600;
const WAIT_MOST_S: u64 = 3_600;

/// What the launcher of a test environment names (mentis_env.py `RELEASE_TOOLING_VARS`).
pub const TOOLING_VARS: [&str; 4] = [
    "MENTIS_RELEASE_PYTHON",
    "MENTIS_RELEASE_TOOL",
    "MENTIS_RELEASE_CONFIG",
    "MENTIS_RELEASE_LOGS",
];

/// The intermediate: started with `<log> <cwd> <program> <args...>`, it starts the program with
/// its output appended to the log, outside its own process group / session, prints the
/// program's pid and exits. Windows: a detached process in a new process group, breaking away
/// from a job when one allows it. Elsewhere: a new session.
const DETACH: &str = r#"import os, subprocess, sys
log, cwd, argv = sys.argv[1], sys.argv[2], sys.argv[3:]
out = open(log, "ab")
kw = {"cwd": cwd, "stdin": subprocess.DEVNULL, "stdout": out, "stderr": subprocess.STDOUT, "close_fds": True}
if os.name == "nt":
    flags = 0x00000008 | 0x00000200
    try:
        p = subprocess.Popen(argv, creationflags=flags | 0x01000000, **kw)
    except OSError:
        p = subprocess.Popen(argv, creationflags=flags, **kw)
else:
    p = subprocess.Popen(argv, start_new_session=True, **kw)
print(p.pid, flush=True)
"#;

#[derive(Clone, Debug, PartialEq)]
pub struct Tooling {
    pub python: PathBuf,
    pub tool: PathBuf,
    pub config: PathBuf,
    pub logs: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
struct Invocation {
    tooling: Tooling,
    release: String,
    /// The release tool's arguments after the tool itself.
    args: Vec<String>,
}

fn refusal(status: u16, kind: &str, error: String) -> (u16, Value) {
    (
        status,
        json!({"error": error, "refusal": {"boundary": kind}}),
    )
}

/// The tooling this front's launcher named, or the refusal in words.
fn tooling() -> Result<Tooling, (u16, Value)> {
    tooling_from(|var| std::env::var_os(var))
}

fn tooling_from(get: impl Fn(&str) -> Option<OsString>) -> Result<Tooling, (u16, Value)> {
    let mut found = Vec::new();
    for var in TOOLING_VARS {
        let value = get(var)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let why = match &value {
            None => Some("is not set".to_string()),
            Some(path) if !path.is_absolute() => {
                Some(format!("is {} -- not an absolute path", path.display()))
            }
            Some(path) if var != "MENTIS_RELEASE_LOGS" && !path.is_file() => {
                Some(format!("names {}, which is not a file", path.display()))
            }
            _ => None,
        };
        if let Some(why) = why {
            return Err(refusal(
                503,
                "deployment-tool",
                format!(
                    "this server cannot start the TEST deploy: {var} {why}. The governed deploy \
                     uses the release tool, Python and environments file that started TEST, which \
                     the release tool writes into a test environment's launcher (mentis_env.py \
                     `_release_tooling`) when it starts TEST; only a test environment's server has \
                     them. Nothing was started"
                ),
            ));
        }
        found.push(value.unwrap());
    }
    let mut found = found.into_iter();
    Ok(Tooling {
        python: found.next().unwrap(),
        tool: found.next().unwrap(),
        config: found.next().unwrap(),
        logs: found.next().unwrap(),
    })
}

fn invocation(args: &Map<String, Value>) -> Result<Invocation, (u16, Value)> {
    let (release, wait) = checked(args)?;
    invocation_with(tooling()?, release, wait)
}

/// The operation's own arguments, checked before anything about the tool is read.
fn checked(args: &Map<String, Value>) -> Result<(String, u64), (u16, Value)> {
    if let Some(field) = args.keys().find(|field| {
        !matches!(
            field.as_str(),
            "release" | "environment" | "wait_for_runs_s"
        )
    }) {
        return Err(refusal(
            400,
            "arguments",
            format!("{field:?} is not an initiate_release argument"),
        ));
    }
    let environment = args
        .get("environment")
        .and_then(Value::as_str)
        .unwrap_or("");
    if environment != "test" {
        return Err(refusal(
            403,
            "owner-only",
            "only the mechanical TEST deploy may be initiated by a run; DAY-TO-DAY and production release are owner-only"
                .into(),
        ));
    }
    let release = args
        .get("release")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if release.is_empty()
        || release.len() > 200
        || !release.as_bytes()[0].is_ascii_alphanumeric()
        || !release
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(refusal(
            400,
            "arguments",
            "release is an existing release id: a letter or digit, then letters, digits, period, hyphen or underscore"
                .into(),
        ));
    }
    let wait = match args.get("wait_for_runs_s") {
        None | Some(Value::Null) => WAIT_DEFAULT_S,
        Some(value) => match value.as_u64().filter(|wait| *wait <= WAIT_MOST_S) {
            Some(wait) => wait,
            None => {
                return Err(refusal(
                    400,
                    "arguments",
                    format!("wait_for_runs_s is a whole number from 0 to {WAIT_MOST_S}"),
                ));
            }
        },
    };
    Ok((release.to_string(), wait))
}

fn invocation_with(
    tooling: Tooling,
    release: String,
    wait: u64,
) -> Result<Invocation, (u16, Value)> {
    let args = vec![
        "--config".into(),
        tooling.config.to_string_lossy().into_owned(),
        "deploy".into(),
        "test".into(),
        release.clone(),
        "--wait-for-runs".into(),
        wait.to_string(),
    ];
    Ok(Invocation {
        tooling,
        release,
        args,
    })
}

/// Where the release tool runs: the root of the checkout it belongs to (`<root>/tools/env/
/// mentis_env.py`), as every other deploy of TEST runs it; else its own folder.
fn tool_root(tool: &Path) -> PathBuf {
    let folder = tool.parent().unwrap_or(tool);
    let env = folder
        .file_name()
        .map(|name| name == "env")
        .unwrap_or(false);
    let tools = folder
        .parent()
        .and_then(Path::file_name)
        .map(|name| name == "tools")
        .unwrap_or(false);
    match folder.parent().and_then(Path::parent) {
        Some(root) if env && tools => root.to_path_buf(),
        _ => folder.to_path_buf(),
    }
}

fn tool_words(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    [stderr.trim(), stdout.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn hidden(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

fn preflight(call: &Invocation) -> Result<(), (u16, Value)> {
    let mut command = Command::new(&call.tooling.python);
    command
        .arg(&call.tooling.tool)
        .args(&call.args)
        .arg("--check-only")
        .current_dir(tool_root(&call.tooling.tool))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hidden(&mut command);
    let output = command.output().map_err(|error| {
        refusal(
            503,
            "deployment-tool",
            format!("the mechanical deployment tool could not be checked: {error}"),
        )
    })?;
    if output.status.success() {
        return Ok(());
    }
    let words = tool_words(&output);
    let refused = output.status.code() == Some(2);
    Err(refusal(
        if refused { 409 } else { 503 },
        if refused {
            "release-preflight"
        } else {
            "deployment-tool"
        },
        if words.is_empty() {
            format!(
                "the mechanical deployment preflight exited with {}",
                output.status
            )
        } else {
            words
        },
    ))
}

/// Start `program args` outside the calling process's tree (see the module comment), its output
/// appended to `log`, its working folder `cwd`. Returns the started program's pid once the
/// intermediate that started it has exited.
pub fn start_detached(
    python: &Path,
    program: &[OsString],
    cwd: &Path,
    log: &Path,
) -> Result<u32, String> {
    let mut command = Command::new(python);
    command
        .arg("-I")
        .arg("-c")
        .arg(DETACH)
        .arg(log)
        .arg(cwd)
        .args(program)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hidden(&mut command);
    let output = command
        .output()
        .map_err(|error| format!("its starter could not run: {error}"))?;
    let pid = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<u32>();
    match (output.status.success(), pid) {
        (true, Ok(pid)) => Ok(pid),
        _ => Err(format!(
            "its starter exited with {}: {}",
            output.status,
            tool_words(&output)
        )),
    }
}

fn launch(call: &Invocation) -> Result<(u32, PathBuf), String> {
    std::fs::create_dir_all(&call.tooling.logs).map_err(|error| {
        format!(
            "its log folder {} could not be made: {error}",
            call.tooling.logs.display()
        )
    })?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis())
        .unwrap_or(0);
    let log = call
        .tooling
        .logs
        .join(format!("deploy-test-{}-{stamp}.log", call.release));
    let mut program: Vec<OsString> = vec![
        call.tooling.python.clone().into(),
        call.tooling.tool.clone().into(),
    ];
    program.extend(call.args.iter().map(OsString::from));
    let pid = start_detached(
        &call.tooling.python,
        &program,
        &tool_root(&call.tooling.tool),
        &log,
    )?;
    Ok((pid, log))
}

pub async fn answer(args: &Map<String, Value>) -> (u16, String) {
    let call = match invocation(args) {
        Ok(call) => call,
        Err((status, body)) => return (status, body.to_string()),
    };
    let checked = call.clone();
    match tokio::task::spawn_blocking(move || preflight(&checked)).await {
        Ok(Ok(())) => {}
        Ok(Err((status, body))) => return (status, body.to_string()),
        Err(error) => {
            return (
                503,
                refusal(
                    503,
                    "deployment-tool",
                    format!("the mechanical deployment preflight failed: {error}"),
                )
                .1
                .to_string(),
            );
        }
    }
    let started = call.clone();
    let launched = tokio::task::spawn_blocking(move || launch(&started))
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
    match launched {
        Ok((pid, log)) => (
            202,
            json!({
                "ok": true,
                "operation": OP,
                "environment": "test",
                "release": call.release,
                "pid": pid,
                "log": log.to_string_lossy(),
                "note": "the existing mechanical deployment tool was started outside this server's process tree; it repeats every check under the environment's lock, waits for runs as the tool's rules say, and its lifecycle record is the outcome",
            })
            .to_string(),
        ),
        Err(error) => (
            503,
            refusal(
                503,
                "deployment-tool",
                format!("the mechanical deployment tool could not be started: {error}"),
            )
            .1
            .to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tooling_under_test() -> Tooling {
        Tooling {
            python: "C:/py/python.exe".into(),
            tool: "C:/live/tools/env/mentis_env.py".into(),
            config: "C:/live/tools/env/environments.json".into(),
            logs: "C:/env/test/governed-releases".into(),
        }
    }

    #[test]
    fn test_is_exactly_the_existing_mechanical_deploy_path_with_the_live_config() {
        let (release, wait) = checked(
            json!({"release": "20261204-abc", "environment": "test", "wait_for_runs_s": 45})
                .as_object()
                .unwrap(),
        )
        .unwrap();
        let call = invocation_with(tooling_under_test(), release, wait).unwrap();
        assert_eq!(
            call.args,
            [
                "--config",
                "C:/live/tools/env/environments.json",
                "deploy",
                "test",
                "20261204-abc",
                "--wait-for-runs",
                "45"
            ]
        );
        assert_eq!(
            tool_root(Path::new("C:/live/tools/env/mentis_env.py")),
            Path::new("C:/live")
        );
    }

    #[test]
    fn production_is_refused_before_any_process_can_start() {
        let (status, body) = invocation(
            json!({"release": "r1", "environment": "production"})
                .as_object()
                .unwrap(),
        )
        .unwrap_err();
        assert_eq!(status, 403);
        assert_eq!(body["refusal"]["boundary"], "owner-only");
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("only the mechanical TEST deploy")
        );
    }

    #[test]
    fn a_release_id_cannot_be_read_as_an_option() {
        for release in ["-h", "--help", ".hidden", "_x"] {
            let (status, _) = checked(
                json!({"release": release, "environment": "test"})
                    .as_object()
                    .unwrap(),
            )
            .unwrap_err();
            assert_eq!(status, 400, "{release}");
        }
    }

    #[test]
    fn unset_or_relative_tooling_refuses_in_words_and_never_defaults() {
        let (status, body) = tooling_from(|_| None).unwrap_err();
        assert_eq!(status, 503);
        let words = body["error"].as_str().unwrap();
        assert!(
            words.contains("MENTIS_RELEASE_PYTHON is not set")
                && words.contains("Nothing was started"),
            "{words}"
        );
        let (_, body) =
            tooling_from(|var| Some(OsString::from(format!("relative/{var}")))).unwrap_err();
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("not an absolute path"),
            "{body}"
        );
    }
}
