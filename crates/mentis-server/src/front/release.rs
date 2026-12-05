//! A governed run may initiate the existing mechanical TEST deployment tool.
//!
//! This module contains no deployment logic. It validates the bounded operation shape and starts
//! `tools/env/mentis_env.py deploy test`; that tool remains the sole owner of preflight, drain,
//! switch, verification and recovery. Authority is checked by the worker door before this module
//! is called. Production is deliberately unreachable from a run.

use std::process::{Command, Output, Stdio};

use serde_json::{Map, Value, json};

pub const OP: &str = "initiate_release";
const WAIT_DEFAULT_S: u64 = 600;
const WAIT_MOST_S: u64 = 3_600;

#[derive(Clone, Debug, PartialEq)]
struct Invocation {
    program: String,
    args: Vec<String>,
}

fn invocation(args: &Map<String, Value>) -> Result<Invocation, (u16, Value)> {
    let program = std::env::var("MENTIS_RELEASE_PYTHON")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "python.exe"
            } else {
                "python3"
            }
            .into()
        });
    let tool = std::env::var("MENTIS_RELEASE_TOOL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "tools/env/mentis_env.py".into());
    invocation_with(args, program, tool)
}

fn invocation_with(
    args: &Map<String, Value>,
    program: String,
    tool: String,
) -> Result<Invocation, (u16, Value)> {
    let refused = |status, kind: &str, error: String| {
        Err((
            status,
            json!({
                "error": error,
                "refusal": {"boundary": kind},
            }),
        ))
    };
    if let Some(field) = args.keys().find(|field| {
        !matches!(
            field.as_str(),
            "release" | "environment" | "wait_for_runs_s"
        )
    }) {
        return refused(
            400,
            "arguments",
            format!("{field:?} is not an initiate_release argument"),
        );
    }
    let environment = args
        .get("environment")
        .and_then(Value::as_str)
        .unwrap_or("");
    if environment != "test" {
        return refused(
            403,
            "owner-only",
            "only the mechanical TEST deploy may be initiated by a run; DAY-TO-DAY and production release are owner-only"
                .into(),
        );
    }
    let release = args
        .get("release")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if release.is_empty()
        || release.len() > 200
        || !release
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return refused(
            400,
            "arguments",
            "release is an existing release id of letters, digits, period, hyphen or underscore"
                .into(),
        );
    }
    let wait = match args.get("wait_for_runs_s") {
        None | Some(Value::Null) => WAIT_DEFAULT_S,
        Some(value) => match value.as_u64().filter(|wait| *wait <= WAIT_MOST_S) {
            Some(wait) => wait,
            None => {
                return refused(
                    400,
                    "arguments",
                    format!("wait_for_runs_s is a whole number from 0 to {WAIT_MOST_S}"),
                );
            }
        },
    };
    Ok(Invocation {
        program,
        args: vec![
            tool,
            "deploy".into(),
            "test".into(),
            release.into(),
            "--wait-for-runs".into(),
            wait.to_string(),
        ],
    })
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

fn preflight(call: &Invocation) -> Result<(), (u16, Value)> {
    let output = Command::new(&call.program)
        .args(&call.args)
        .arg("--check-only")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| {
            (
                503,
                json!({
                    "error": format!("the mechanical deployment tool could not be checked: {error}"),
                    "refusal": {"boundary": "deployment-tool"},
                }),
            )
        })?;
    if output.status.success() {
        return Ok(());
    }
    let words = tool_words(&output);
    let refused = output.status.code() == Some(2);
    Err((
        if refused { 409 } else { 503 },
        json!({
            "error": if words.is_empty() {
                format!("the mechanical deployment preflight exited with {}", output.status)
            } else {
                words
            },
            "refusal": {"boundary": if refused { "release-preflight" } else { "deployment-tool" }},
        }),
    ))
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
                json!({
                    "error": format!("the mechanical deployment preflight failed: {error}"),
                    "refusal": {"boundary": "deployment-tool"},
                })
                .to_string(),
            );
        }
    }
    let mut command = Command::new(&call.program);
    command
        .args(&call.args)
        .stdin(Stdio::null())
        // The child may outlive this front while it switches the installation. Its standard
        // handles must not keep it tied to the serving process; the lifecycle record is the
        // durable outcome after the preflight words above have been returned to the caller.
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    match command.spawn() {
        Ok(child) => (
            202,
            json!({
                "ok": true,
                "operation": OP,
                "environment": "test",
                "release": call.args[3],
                "pid": child.id(),
                "note": "the existing mechanical deployment tool was started; its lifecycle record is the outcome",
            })
            .to_string(),
        ),
        Err(error) => (
            503,
            json!({
                "error": format!("the mechanical deployment tool could not be started: {error}"),
                "refusal": {"boundary": "deployment-tool"},
            })
            .to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_exactly_the_existing_mechanical_deploy_path() {
        let call = invocation_with(
            json!({"release": "20261204-abc", "environment": "test", "wait_for_runs_s": 45})
                .as_object()
                .unwrap(),
            "python-under-test".into(),
            "tool-under-test.py".into(),
        )
        .unwrap();
        assert_eq!(call.program, "python-under-test");
        assert_eq!(
            call.args,
            [
                "tool-under-test.py",
                "deploy",
                "test",
                "20261204-abc",
                "--wait-for-runs",
                "45"
            ]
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
}
