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
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::write::WriteError;
use serde_json::{Map, Value, json};

use super::Shared;
use super::door::DoorGrant;

pub const OP: &str = "initiate_release";
/// How long the release tool waits, by default, for every run on TEST to end -- the asking run
/// included (E-20: the run that asked is itself in flight, so the deploy cannot go on until it
/// ends). Long enough for the asking run to record what it asked and end, and for other short
/// runs to end; the tool refuses, stopping nothing, if any is still going then.
pub const WAIT_DEFAULT_S: u64 = 900;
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
secret = sys.stdin.buffer.read()
out = open(log, "ab")
kw = {"cwd": cwd, "stdin": subprocess.PIPE if secret else subprocess.DEVNULL, "stdout": out, "stderr": subprocess.STDOUT, "close_fds": True}
if os.name == "nt":
    flags = 0x00000008 | 0x00000200
    try:
        p = subprocess.Popen(argv, creationflags=flags | 0x01000000, **kw)
    except OSError:
        p = subprocess.Popen(argv, creationflags=flags, **kw)
else:
    p = subprocess.Popen(argv, start_new_session=True, **kw)
if secret:
    p.stdin.write(secret)
    p.stdin.close()
print(p.pid, flush=True)
"#;

/// Runs outside the front's process tree. The deploy's exit is the event: a switch reports to the
/// replacement front at TEST's stable address; a refusal reports to the front which stayed up.
const SUPERVISE: &str = r#"import json, subprocess, sys, urllib.request
cwd, report_url, release, log, argv = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5:]
token = sys.stdin.buffer.read().decode('utf-8')
print('starting mechanical TEST deploy:', ' '.join(argv), flush=True)
try:
    child = subprocess.Popen(argv, cwd=cwd, stdin=subprocess.DEVNULL)
    print('mechanical TEST deploy pid', child.pid, flush=True)
    code = child.wait()
    result = 'succeeded' if code == 0 else 'failed'
    disposition = 'switched' if code == 0 else ('refused' if code == 2 else 'failed')
    summary = 'TEST release %s %s (deployment tool exit %s)' % (release, disposition, code)
except BaseException as exc:
    result, summary = 'failed', 'TEST release %s could not run: %s' % (release, exc)
payload = json.dumps({'token': token, 'result': result, 'summary': summary, 'evidence': [log]}).encode('utf-8')
request = urllib.request.Request(report_url, data=payload, headers={'Content-Type': 'application/json', 'X-Mentis-Client': '1'}, method='POST')
try:
    with urllib.request.urlopen(request, timeout=60) as response:
        print('Mentis accepted deployment completion:', response.status, response.read().decode('utf-8', 'replace'), flush=True)
except BaseException as exc:
    print('Mentis could not accept deployment completion:', exc, flush=True)
"#;

#[derive(Clone, Debug, PartialEq)]
pub struct Tooling {
    pub python: PathBuf,
    pub tool: PathBuf,
    pub config: PathBuf,
    pub logs: PathBuf,
}

/// What a run asks of the release process (demonstration E, 2026-12-05). One operation, one
/// authority (the Work's `initiate_release` grant), three mechanical steps of the same TEST
/// release process, each the release tool's own command:
/// - `deploy` (the default): `deploy test <release>`, detached (it stops this very front);
///   `release` may be the commit a release was built from (`release_of`);
/// - `build`: `release-test --commit C [--qualification-job OP]...`, detached (it builds);
/// - `integrate`: `integrate-test --commit C`, waited for (bounded): a fast-forward of TEST's
///   integration branch to an accepted commit, through the installed pre-push hook.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::front) enum Action {
    Deploy { release: String, wait: u64 },
    Build { commit: String, jobs: Vec<String> },
    Integrate { commit: String },
}

impl Action {
    fn word(&self) -> &'static str {
        match self {
            Action::Deploy { .. } => "deploy",
            Action::Build { .. } => "build",
            Action::Integrate { .. } => "integrate",
        }
    }

    /// The release (deploy) or commit (build, integrate) it is about: a log's name.
    fn target(&self) -> &str {
        match self {
            Action::Deploy { release, .. } => release,
            Action::Build { commit, .. } | Action::Integrate { commit } => commit,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Invocation {
    tooling: Tooling,
    action: Action,
    /// The release tool's arguments after the tool itself.
    args: Vec<String>,
}

/// How long an `integrate` is waited for: a fetch, the gate's check and one push.
const INTEGRATE_MOST_S: u64 = 240;
const JOBS_MOST: usize = 8;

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

fn invocation(
    args: &Map<String, Value>,
    initiator: Option<&Value>,
) -> Result<(Invocation, Option<String>), (u16, Value)> {
    let (action, key) = checked(args)?;
    Ok((invocation_with(tooling()?, action, initiator)?, key))
}

/// E-22: who initiated the deploy, for its record: the calling run as the door's grant names it
/// (never anything the run sends). Provenance only: the release tool records it and it waives
/// nothing. `None` when the grant names neither the run's execution nor its participant.
pub fn initiator(identity: Option<&super::grants::Identity>) -> Option<Value> {
    let identity = identity?;
    let mut out = Map::new();
    for (field, value) in [
        ("execution", &identity.instance),
        ("participant", &identity.participant),
        ("runtime", &identity.runtime),
        ("work", &identity.expectation),
        ("conversation", &identity.conversation),
        ("run", &identity.run),
        ("persona", &identity.persona),
    ] {
        if let Some(value) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            out.insert(
                field.into(),
                Value::String(value.chars().take(200).collect()),
            );
        }
    }
    (out.contains_key("execution") || out.contains_key("participant")).then_some(Value::Object(out))
}

fn is_commit(text: &str) -> bool {
    (7..=40).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The operation's own arguments, checked before anything about the tool is read: the action,
/// the release or commit, the environment, the wait, the qualification jobs, and the `op_key`
/// every run's bridge adds to every write it sends (`mentis-mcp` `write_key`; E-19). Nothing
/// else: no words, no authority.
pub(in crate::front) fn checked(
    args: &Map<String, Value>,
) -> Result<(Action, Option<String>), (u16, Value)> {
    if args.contains_key("authorized_by") {
        // A hand-started session's note of who authorized a write it records (contribute.rs).
        // This operation records no act and its only authority is the grant the door checked:
        // nothing a run sends can stand for, or add to, that authority.
        return Err(refusal(
            400,
            "arguments",
            "\"authorized_by\" is not an initiate_release argument: a governed TEST deploy is \
             authorized only by the carried Work's initiate_release authority, which the door \
             has already checked; nothing a run sends adds to it. Nothing was started"
                .into(),
        ));
    }
    if let Some(field) = args.keys().find(|field| {
        !matches!(
            field.as_str(),
            "release"
                | "environment"
                | "wait_for_runs_s"
                | "op_key"
                | "action"
                | "commit"
                | "qualification_jobs"
        )
    }) {
        return Err(refusal(
            400,
            "arguments",
            format!("{field:?} is not an initiate_release argument"),
        ));
    }
    let key = match args.get("op_key") {
        None | Some(Value::Null) => None,
        Some(Value::String(key)) if key.trim().is_empty() => None,
        Some(Value::String(key)) if key.len() <= 200 => Some(key.clone()),
        Some(_) => {
            return Err(refusal(
                400,
                "arguments",
                "op_key is the text key of this one write (a uuid, at most 200 characters)".into(),
            ));
        }
    };
    let environment = args
        .get("environment")
        .and_then(Value::as_str)
        .unwrap_or("");
    if environment != "test" {
        // The act named in the owner-only list's own words (delivery correction A2, FU-3).
        let act = mentis_ops::rules::permitted::owner_act_refused_by("initiate_release")
            .unwrap_or_else(|| "DAY-TO-DAY and production release are owner-only".into());
        return Err(refusal(
            403,
            "owner-only",
            format!("only the mechanical TEST deploy may be initiated by a run. {act}"),
        ));
    }
    let action = match args.get("action") {
        None | Some(Value::Null) => "deploy",
        Some(Value::String(word)) if matches!(word.as_str(), "deploy" | "build" | "integrate") => {
            word.as_str()
        }
        Some(_) => {
            return Err(refusal(
                400,
                "arguments",
                "action is deploy (the default), build or integrate".into(),
            ));
        }
    };
    let only = |allowed: &[&str]| -> Result<(), (u16, Value)> {
        match args.keys().find(|field| {
            !allowed.contains(&field.as_str())
                && !matches!(field.as_str(), "environment" | "op_key" | "action")
        }) {
            Some(field) => Err(refusal(
                400,
                "arguments",
                format!("{field:?} is not an argument of initiate_release action {action}"),
            )),
            None => Ok(()),
        }
    };
    if action != "deploy" {
        only(if action == "build" {
            &["commit", "qualification_jobs"]
        } else {
            &["commit"]
        })?;
        let commit = args
            .get("commit")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !is_commit(&commit) {
            return Err(refusal(
                400,
                "arguments",
                format!("action {action} takes commit: a commit id, 7 to 40 hex digits"),
            ));
        }
        if action == "integrate" {
            return Ok((Action::Integrate { commit }, key));
        }
        let jobs = match args.get("qualification_jobs") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(jobs)) if jobs.len() <= JOBS_MOST => {
                let mut out = Vec::new();
                for job in jobs {
                    match job.as_str() {
                        Some(op)
                            if !op.is_empty()
                                && op.len() <= 200
                                && op.as_bytes()[0].is_ascii_alphanumeric()
                                && op.bytes().all(|b| {
                                    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
                                }) =>
                        {
                            out.push(op.to_string())
                        }
                        _ => {
                            return Err(refusal(
                                400,
                                "arguments",
                                "qualification_jobs are node jobs' operation ids (opr-...)".into(),
                            ));
                        }
                    }
                }
                out
            }
            Some(_) => {
                return Err(refusal(
                    400,
                    "arguments",
                    format!("qualification_jobs is a list of at most {JOBS_MOST} operation ids"),
                ));
            }
        };
        return Ok((Action::Build { commit, jobs }, key));
    }
    only(&["release", "wait_for_runs_s"])?;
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
    Ok((
        Action::Deploy {
            release: release.to_string(),
            wait,
        },
        key,
    ))
}

fn invocation_with(
    tooling: Tooling,
    action: Action,
    initiator: Option<&Value>,
) -> Result<Invocation, (u16, Value)> {
    let mut args = vec![
        "--config".into(),
        tooling.config.to_string_lossy().into_owned(),
    ];
    match &action {
        Action::Deploy { release, wait } => args.extend([
            "deploy".into(),
            "test".into(),
            release.clone(),
            "--wait-for-runs".into(),
            wait.to_string(),
        ]),
        Action::Build { commit, jobs } => {
            args.extend(["release-test".into(), "--commit".into(), commit.clone()]);
            for job in jobs {
                args.extend(["--qualification-job".into(), job.clone()]);
            }
        }
        Action::Integrate { commit } => {
            args.extend(["integrate-test".into(), "--commit".into(), commit.clone()])
        }
    }
    if let Some(initiator) = initiator {
        args.push("--initiated-by".into());
        args.push(initiator.to_string());
    }
    Ok(Invocation {
        tooling,
        action,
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
fn start_detached(
    python: &Path,
    program: &[OsString],
    cwd: &Path,
    log: &Path,
    input: Option<&[u8]>,
) -> Result<u32, String> {
    let mut command = Command::new(python);
    command
        .arg("-I")
        .arg("-c")
        .arg(DETACH)
        .arg(log)
        .arg(cwd)
        .args(program)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hidden(&mut command);
    let mut child = command
        .spawn()
        .map_err(|error| format!("its starter could not run: {error}"))?;
    if let Some(input) = input {
        child
            .stdin
            .take()
            .ok_or_else(|| "its starter did not open its secret input".to_owned())?
            .write_all(input)
            .map_err(|error| format!("its starter could not receive its secret input: {error}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("its starter could not be waited for: {error}"))?;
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

fn release_log(call: &Invocation) -> Result<PathBuf, String> {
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
    Ok(call.tooling.logs.join(format!(
        "{}-test-{}-{stamp}.log",
        call.action.word(),
        call.action.target()
    )))
}

fn supervisor_program(
    call: &Invocation,
    log: &Path,
    arm: &crate::detached::ReleaseArm,
) -> Vec<OsString> {
    let root = tool_root(&call.tooling.tool);
    let mut deploy: Vec<OsString> = vec![
        call.tooling.python.clone().into(),
        call.tooling.tool.clone().into(),
    ];
    deploy.extend(call.args.iter().map(OsString::from));
    let mut program = vec![
        call.tooling.python.clone().into(),
        "-I".into(),
        "-c".into(),
        SUPERVISE.into(),
        root.clone().into(),
        arm.report_url.clone().into(),
        call.action.target().into(),
        log.into(),
    ];
    program.extend(deploy);
    program
}

fn launch(call: &Invocation, log: &Path, arm: &crate::detached::ReleaseArm) -> Result<u32, String> {
    // TEST SEAM, DEBUG BUILDS ONLY: compiled out of every release build (the release tool builds
    // `--release`), so no product server can be made to take it. The one test that uses it sets
    // it only in the environment of the separate helper front process it starts
    // (`tests/governed_release_front.rs`), never in a shared test process.
    #[cfg(debug_assertions)]
    if std::env::var_os("MENTIS_TEST_RELEASE_START_FAILURE").is_some() {
        return Err("test-only supervisor starter failure".into());
    }
    let root = tool_root(&call.tooling.tool);
    let program = supervisor_program(call, log, arm);
    let pid = start_detached(
        &call.tooling.python,
        &program,
        &root,
        log,
        Some(arm.token.as_bytes()),
    )?;
    Ok(pid)
}

/// Build is detached like every release-tool build, but it is not a deployment event and does
/// not suspend or resume the asking Work. Only deploy arms that event-driven continuation.
fn launch_build(call: &Invocation, log: &Path) -> Result<u32, String> {
    let mut program: Vec<OsString> = vec![
        call.tooling.python.clone().into(),
        call.tooling.tool.clone().into(),
    ];
    program.extend(call.args.iter().map(OsString::from));
    start_detached(
        &call.tooling.python,
        &program,
        &tool_root(&call.tooling.tool),
        log,
        None,
    )
}

fn launch_failure_report(error: &str, log: &Path, token: &str) -> Value {
    json!({
        "token": token,
        "result": "failed",
        "summary": format!("TEST release could not start: {error}"),
        "evidence": [log.to_string_lossy()],
    })
}

/// Closing the arm is part of a failed launch, not best-effort cleanup: the Work must never wait
/// on a detached operation whose supervisor did not start.
async fn close_failed_launch(
    arm: &crate::detached::ReleaseArm,
    error: &str,
    log: &Path,
    shared: &Shared,
) -> Result<(), String> {
    let window = Arc::clone(&shared.context.window);
    let bundle = window
        .bundle()
        .map_err(|why| format!("the failed release could not be rendered: {why}"))?;
    let writer = shared
        .writer()
        .ok_or_else(|| "there is no writer to close the failed release".to_owned())?;
    let root = shared.mirror.brain().to_path_buf();
    let operation = arm.operation.clone();
    let body =
        mentis_record::pyjson::loads(&launch_failure_report(error, log, &arm.token).to_string())
            .ok_or_else(|| "the failed release report could not be represented".to_owned())?;
    let ran = tokio::task::spawn_blocking(move || {
        writer.run(move |tx| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |since| since.as_secs_f64());
            let mut next = super::door::new_id;
            let token = || None;
            let mut world = crate::turns::World {
                now,
                new_id: &mut next,
                window: &window,
                bundle: &bundle,
                report_at: None,
                token: &token,
                offers: None,
                exact: None,
                job_nodes: None,
            };
            crate::detached::report(tx, &root, &operation, &body, &mut world)
        })
    })
    .await
    .map_err(|why| format!("the failed release report job failed: {why}"))?
    .map_err(|why| format!("the failed release could not be closed: {why}"))?;
    if ran.answer.status != 200 {
        return Err(format!(
            "the failed release close was refused: {}",
            ran.answer.body.dumps()
        ));
    }
    if let Some(asked) = ran.dispatch {
        match shared.writer() {
            Some(writer) => super::dispatch::hand_off_asked(shared, writer, asked),
            None => {
                return Err("the failed release closed but its resumed Work could not start".into());
            }
        }
    }
    Ok(())
}

async fn arm(
    call: &Invocation,
    log: &Path,
    granted: &DoorGrant,
    shared: &Shared,
) -> Result<crate::detached::ReleaseArm, (u16, String)> {
    super::door::check_grant(granted, shared).map_err(|why| {
        let (status, body) = refusal(
            403,
            "governance",
            format!("the run's grant no longer stands: {why}. Nothing was started"),
        );
        (status, body.to_string())
    })?;
    let (_, allowed) = super::door::authority_now(granted, shared)
        .await
        .map_err(|why| {
            let (status, body) = refusal(
                503,
                "record",
                format!(
                    "the Work's release authority could not be read: {why}. Nothing was started"
                ),
            );
            (status, body.to_string())
        })?;
    if !allowed.contains(&OP) {
        let (status, body) = refusal(
            403,
            "governance",
            "the Work no longer has initiate_release authority. Nothing was started".into(),
        );
        return Err((status, body.to_string()));
    }
    let identity = granted.grant().identity.clone().ok_or_else(|| {
        let (status, body) = refusal(
            403,
            "governance",
            "the run has no Work identity. Nothing was started".into(),
        );
        (status, body.to_string())
    })?;
    let grant = crate::artifacts::Grant {
        scope: granted.grant().scope.clone(),
        participant: identity.participant,
        execution: identity.instance,
        runtime: identity.runtime,
        expectation: identity.expectation,
        conversation: identity.conversation,
        delivered: granted.grant().delivered.clone(),
        operations: granted.grant().operations.clone(),
        run: identity.run,
        persona: identity.persona,
        host: identity.host,
    };
    let window = Arc::clone(&shared.context.window);
    let bundle = window.bundle().map_err(|why| {
        let (status, body) = refusal(
            503,
            "record",
            format!("the release event could not be rendered: {why}. Nothing was started"),
        );
        (status, body.to_string())
    })?;
    let writer = shared.writer().ok_or_else(|| {
        let (status, body) = refusal(
            503,
            "record",
            "there is no writer to record the release event. Nothing was started".into(),
        );
        (status, body.to_string())
    })?;
    let root = shared.mirror.brain().to_path_buf();
    let report_at = shared.native_via.clone();
    let release = call.action.target().to_string();
    let location = log.to_string_lossy().into_owned();
    let ran = tokio::task::spawn_blocking(move || {
        writer.run(move |tx| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |since| since.as_secs_f64());
            let mut next = super::door::new_id;
            let token = || crate::session_grant::token().ok();
            let mut world = crate::turns::World {
                now,
                new_id: &mut next,
                window: &window,
                bundle: &bundle,
                report_at: Some(&report_at),
                token: &token,
                offers: None,
                exact: None,
                job_nodes: None,
            };
            let mut rec = crate::artifacts::Rec::new(tx, &root);
            match crate::detached::arm_release(&mut rec, &grant, &release, &location, &mut world) {
                Ok(answer) => Ok(answer),
                Err(crate::artifacts::Stop::Write(error)) => Err(error),
                Err(crate::artifacts::Stop::Forward(why)) => Err(WriteError::Refused {
                    detail: format!("release event forwarded: {why}"),
                }),
            }
        })
    })
    .await;
    match ran {
        Ok(Ok(Ok(arm))) => Ok(arm),
        Ok(Ok(Err(answer))) => Err((answer.status, answer.body.dumps())),
        Ok(Err(error)) => {
            let (status, body) = refusal(
                503,
                "record",
                format!("the release event could not be recorded: {error}. Nothing was started"),
            );
            Err((status, body.to_string()))
        }
        Err(error) => {
            let (status, body) = refusal(
                503,
                "record",
                format!("the release event job failed: {error}. Nothing was started"),
            );
            Err((status, body.to_string()))
        }
    }
}

pub async fn answer(
    args: &Map<String, Value>,
    granted: &DoorGrant,
    shared: &Shared,
) -> (u16, String) {
    let initiator = initiator(granted.grant().identity.as_ref());
    let (call, key) = match invocation(args, initiator.as_ref()) {
        Ok(called) => called,
        Err((status, body)) => return (status, body.to_string()),
    };
    // One initiate_release at a time in this server, so a resend of a key cannot pass the look
    // below while its first sending is still starting the deploy.
    let _one = ONE_AT_A_TIME.lock().await;
    let kept = key.as_deref().map(|key| Kept::of(&call, key));
    if let Some(kept) = &kept {
        match kept.earlier() {
            Ok(None) => {}
            Ok(Some((status, body))) | Err((status, body)) => return (status, body.to_string()),
        }
    }
    if let Action::Integrate { .. } = call.action {
        return integrate(call, kept).await;
    }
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
    if let Some(kept) = &kept
        && let Err(error) = kept.starting()
    {
        return (
            503,
            refusal(
                503,
                "deployment-tool",
                format!(
                    "this op_key could not be kept before the deploy starts, so a resend could \
                     start it twice: {error}. Nothing was started"
                ),
            )
            .1
            .to_string(),
        );
    }
    let log = match release_log(&call) {
        Ok(log) => log,
        Err(error) => {
            if let Some(kept) = &kept {
                kept.forget();
            }
            return (503, refusal(503, "deployment-tool", error).1.to_string());
        }
    };
    if let Action::Build { commit, .. } = &call.action {
        let started = call.clone();
        let launched = log.clone();
        let result = tokio::task::spawn_blocking(move || launch_build(&started, &launched))
            .await
            .unwrap_or_else(|error| Err(error.to_string()));
        return match result {
            Ok(pid) => {
                let body = json!({
                    "ok": true,
                    "operation": OP,
                    "action": "build",
                    "environment": "test",
                    "commit": commit,
                    "pid": pid,
                    "log": log.to_string_lossy(),
                    "note": "the release tool's release-test was started outside this server's process tree: it builds (or reuses) the release of this commit and records its qualification from the named node jobs; its log and the release lifecycle record are the outcome. Deploy it with action deploy and release = this commit once it is qualified",
                });
                if let Some(kept) = &kept {
                    let _ = kept.started(&body);
                }
                (202, body.to_string())
            }
            Err(error) => {
                if let Some(kept) = &kept {
                    kept.forget();
                }
                (
                    503,
                    refusal(
                        503,
                        "deployment-tool",
                        format!("the mechanical release build could not be started: {error}"),
                    )
                    .1
                    .to_string(),
                )
            }
        };
    }
    let arm = match arm(&call, &log, granted, shared).await {
        Ok(arm) => arm,
        Err(answer) => {
            if let Some(kept) = &kept {
                kept.forget();
            }
            return answer;
        }
    };
    let waiting_on = arm.operation.clone();
    let started = call.clone();
    let launch_log = log.clone();
    let launch_arm = arm.clone();
    let launched = tokio::task::spawn_blocking(move || launch(&started, &launch_log, &launch_arm))
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
    match launched {
        Ok(pid) => {
            let wait = call
                .args
                .iter()
                .skip_while(|arg| *arg != "--wait-for-runs")
                .nth(1)
                .and_then(|wait| wait.parse::<u64>().ok())
                .unwrap_or(WAIT_DEFAULT_S);
            let body = json!({
                "ok": true,
                "operation": OP,
                "environment": "test",
                "release": call.action.target(),
                "pid": pid,
                "log": log.to_string_lossy(),
                "waiting_on": waiting_on,
                "wait_for_runs_s": wait,
                "note": "the existing mechanical deployment tool was started outside this server's process tree; it repeats every check under the environment's lock, waits for runs as the tool's rules say, and its switched or refused completion reports once to Mentis and resumes this waiting Work",
                "your_run_holds_it": your_run_holds_it(wait),
                "next": NEXT,
                "verify_later": verify_later(&log, &call.tooling.config),
            });
            if let Some(kept) = &kept {
                // When this fails the key stays "starting": a resend is refused, never repeated.
                let _ = kept.started(&body);
            }
            (202, body.to_string())
        }
        Err(error) => {
            let close_error = close_failed_launch(&arm, &error, &log, shared).await.err();
            if let Some(kept) = &kept {
                kept.forget();
            }
            (
                503,
                refusal(
                    503,
                    "deployment-tool",
                    match close_error {
                        None => format!(
                            "the mechanical deployment tool could not be started: {error}. Its waiting Work was told and resumed"
                        ),
                        Some(close) => format!(
                            "the mechanical deployment tool could not be started: {error}; its waiting Work could not be closed: {close}"
                        ),
                    },
                )
                .1
                .to_string(),
            )
        }
    }
}

/// `integrate`: the release tool's `integrate-test`, waited for (at most INTEGRATE_MOST_S), its
/// output kept in a log beside the deploy logs. Exit 0: integrated (or already there), its answer
/// is the tool's. Exit 2: refused, nothing pushed, the key is not kept (a resend checks again).
/// Anything else (a failure, the bound passed): whether the push happened is not known here, the
/// key stays as it is (a resend is refused, never repeated) and the answer says where to look.
async fn integrate(call: Invocation, kept: Option<Kept>) -> (u16, String) {
    if let Some(kept) = &kept
        && let Err(error) = kept.starting()
    {
        return (
            503,
            refusal(
                503,
                "deployment-tool",
                format!(
                    "this op_key could not be kept before the integration, so a resend could push twice: {error}. Nothing was pushed"
                ),
            )
            .1
            .to_string(),
        );
    }
    let ran = call.clone();
    let done = tokio::task::spawn_blocking(move || run_bounded(&ran, INTEGRATE_MOST_S))
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
    let target = call.action.target().to_string();
    match done {
        Ok((Some(0), out, log)) => {
            let mut body = serde_json::from_str::<Value>(out.trim()).unwrap_or(json!({}));
            if !body.is_object() {
                body = json!({});
            }
            body["ok"] = json!(true);
            body["operation"] = json!(OP);
            body["action"] = json!("integrate");
            body["commit"] = json!(target);
            body["log"] = json!(log.to_string_lossy());
            if let Some(kept) = &kept {
                let _ = kept.started(&body);
            }
            (200, body.to_string())
        }
        Ok((Some(2), out, _log)) => {
            if let Some(kept) = &kept {
                kept.forget();
            }
            (
                409,
                refusal(409, "integration-gate", out.trim().to_string())
                    .1
                    .to_string(),
            )
        }
        Ok((code, out, log)) => (
            503,
            refusal(
                503,
                "deployment-tool",
                format!(
                    "the integration of {target} did not finish cleanly (exit {code:?}): whether it was pushed is in {} and the integration branch itself; this op_key is not used again. {}",
                    log.display(),
                    out.trim().chars().rev().take(1500).collect::<Vec<_>>().into_iter().rev().collect::<String>()
                ),
            )
            .1
            .to_string(),
        ),
        Err(error) => {
            if let Some(kept) = &kept {
                kept.forget();
            }
            (
                503,
                refusal(
                    503,
                    "deployment-tool",
                    format!("the integration tool could not be run: {error}. Nothing was pushed"),
                )
                .1
                .to_string(),
            )
        }
    }
}

/// Run the release tool as `call` says, wait at most `most_s`, keep its output in a log beside
/// the deploy logs. (exit code -- None when it was ended at the bound --, stdout + stderr, log).
fn run_bounded(call: &Invocation, most_s: u64) -> Result<(Option<i32>, String, PathBuf), String> {
    std::fs::create_dir_all(&call.tooling.logs)
        .map_err(|error| format!("its log folder could not be made: {error}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis())
        .unwrap_or(0);
    let log = call.tooling.logs.join(format!(
        "{}-test-{}-{stamp}.log",
        call.action.word(),
        call.action.target()
    ));
    let out = std::fs::File::create(&log).map_err(|error| format!("its log: {error}"))?;
    let err = out
        .try_clone()
        .map_err(|error| format!("its log: {error}"))?;
    let mut command = Command::new(&call.tooling.python);
    command
        .arg(&call.tooling.tool)
        .args(&call.args)
        .current_dir(tool_root(&call.tooling.tool))
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err);
    hidden(&mut command);
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(most_s);
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(100))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    let said = std::fs::read_to_string(&log).unwrap_or_default();
    // the tool prints its JSON answer on stdout and its refusal on stderr: the answer is the
    // JSON object, else the words
    let answer = match (said.find("{\n"), said.rfind("\n}")) {
        (Some(start), Some(end)) if code == Some(0) && end > start => {
            said[start..end + 2].to_string()
        }
        _ => said,
    };
    Ok((code, answer, log))
}

/// E-20 (demonstration E, live on TEST): the run that asked waited to watch its deploy, and the
/// deploy waited for that very run -- the only run in flight -- until its wait ran out and it
/// refused, twice. Nothing about runs is excluded or ended here (a restart ends a run, and the
/// wait/drain rules are the release tool's); the asking run is told, in the answer it acts on,
/// that it holds the deploy and must end.
fn your_run_holds_it(wait: u64) -> String {
    format!(
        "YOUR OWN RUN HOLDS THIS DEPLOY. The release tool switches TEST only when no run is in \
         flight there, and the run that asked for it -- this one -- is in flight until it ends. \
         It waits at most {wait} s for every run, this one included, to end; if any is still \
         going then it refuses and changes nothing. Nothing is stopped or excluded for it."
    )
}

const NEXT: &str = "End this run now: record in your answer what you asked (the release, this \
     op_key, the pid and the log above) and that the outcome is verified in a later run, without \
     claiming the request met, then end. Do not wait, sleep, or watch the log in this run: that \
     keeps the deploy waiting for you until it refuses.";

fn verify_later(log: &Path, config: &Path) -> String {
    format!(
        "A later run verifies the outcome: the last lines of {} say that TEST switched to this \
         release, or what refused it; `mentis_env.py --config {} status` and the release \
         lifecycle record say what TEST serves. Mentis does not start that later run by itself \
         unless the request carries a continuation contract (coordinate_work action='bound', \
         recorded by its Work's coordinator or the owner, with pause_s of at least 600 so the \
         continued run starts after the switch); otherwise the verification is owed to whoever \
         continues this request: say so in your answer.",
        log.display(),
        config.display()
    )
}

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// ONE DEPLOY PER OP_KEY (E-19), as every keyed worker write is done once (`mentis/opkeys.py`).
///
/// WHERE IT IS KEPT. In `<MENTIS_RELEASE_LOGS>/op-keys/<sha256 of the key>.json`: the test
/// environment's own folder beside the deploy logs, outside every release's folder, so it
/// survives the restart the deploy itself causes and every later deploy. It is written
/// ("starting") after the preflight passed and before the deploy is started, and completed
/// ("started", with the answer) once the deploy's pid is known.
///
/// A RESEND of the same key with the same release and wait gets the first answer again with
/// `replayed: true`, and nothing is started. With a different release or wait it is refused: a
/// new deploy uses a new key. A key left "starting" (this server stopped between keeping the key
/// and recording the start) is refused, never started again: whether that deploy started is in
/// the deploy logs and the release lifecycle record. A refused preflight keeps nothing, so a
/// resend checks again, as a refused write keeps no key in `opkeys`.
///
/// AFTER A RESTART the key is still here; but a dispatched run's grant ends with the server that
/// minted it, so the door refuses that run's resend before it reaches this (the bridge reports it
/// refused, not recorded) -- either way no second deploy.
struct Kept {
    file: PathBuf,
    asked: Value,
}

impl Kept {
    fn of(call: &Invocation, key: &str) -> Kept {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(key.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        // a deploy's key is kept as it always was (keys sent before the other actions existed
        // replay unchanged); the other actions name themselves
        let asked = match &call.action {
            Action::Deploy { release, wait } => {
                json!({"release": release, "environment": "test", "wait_for_runs_s": wait.to_string()})
            }
            Action::Build { commit, jobs } => {
                json!({"action": "build", "commit": commit, "environment": "test", "qualification_jobs": jobs})
            }
            Action::Integrate { commit } => {
                json!({"action": "integrate", "commit": commit, "environment": "test"})
            }
        };
        Kept {
            file: call
                .tooling
                .logs
                .join("op-keys")
                .join(format!("{digest}.json")),
            asked,
        }
    }

    /// The answer to a resend, if this key was sent before.
    fn earlier(&self) -> Result<Option<(u16, Value)>, (u16, Value)> {
        let text = match std::fs::read_to_string(&self.file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(refusal(
                    503,
                    "deployment-tool",
                    format!(
                        "this op_key's earlier sending could not be read ({}): {error}. Nothing \
                         was started",
                        self.file.display()
                    ),
                ));
            }
        };
        let kept: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if kept["asked"] != self.asked {
            return Err(refusal(
                409,
                "op-key",
                format!(
                    "this op_key was already sent with other arguments ({}); a new deploy uses a \
                     new op_key. Nothing was started",
                    kept["asked"]
                ),
            ));
        }
        match (kept["state"].as_str(), kept["answer"].as_object()) {
            (Some("started"), Some(answer)) => {
                let mut answer = answer.clone();
                answer.insert("replayed".into(), Value::Bool(true));
                answer.insert(
                    "replayed_note".into(),
                    Value::String(
                        "this op_key already started this deploy; this is its first answer and \
                         nothing was started again"
                            .into(),
                    ),
                );
                Ok(Some((202, Value::Object(answer))))
            }
            _ => Err(refusal(
                409,
                "op-key",
                format!(
                    "an earlier sending of this op_key began starting this deploy and its start \
                     was not recorded (the server stopped in between), so it is not started \
                     again. Whether it started is in {} and the release lifecycle record; a new \
                     deploy uses a new op_key. Nothing was started",
                    self.file
                        .parent()
                        .and_then(Path::parent)
                        .unwrap_or(&self.file)
                        .display()
                ),
            )),
        }
    }

    fn write(&self, state: &str, answer: Option<&Value>) -> std::io::Result<()> {
        let folder = self.file.parent().expect("op-keys folder");
        std::fs::create_dir_all(folder)?;
        let partial = self
            .file
            .with_extension(format!("partial-{}", std::process::id()));
        std::fs::write(
            &partial,
            json!({"format": 1, "asked": self.asked, "state": state, "answer": answer}).to_string(),
        )?;
        std::fs::rename(&partial, &self.file)
    }

    fn starting(&self) -> std::io::Result<()> {
        self.write("starting", None)
    }

    fn started(&self, answer: &Value) -> std::io::Result<()> {
        self.write("started", Some(answer))
    }

    /// The deploy could not be started: nothing to replay, so a resend tries again.
    fn forget(&self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_detached_report_token_is_never_a_supervisor_argument() {
        let call = invocation_with(
            tooling_under_test(),
            Action::Deploy {
                release: "r1".into(),
                wait: 30,
            },
            None,
        )
        .unwrap();
        let arm = crate::detached::ReleaseArm {
            operation: "opr-release".into(),
            token: "bearer-secret".into(),
            report_url: "http://127.0.0.1/api/detached/opr-release/report".into(),
        };
        let program = supervisor_program(&call, Path::new("C:/logs/release.log"), &arm);
        assert!(
            program.iter().all(|word| word != "bearer-secret"),
            "a same-user process can inspect supervisor argv: {program:?}"
        );
    }

    #[test]
    fn a_starter_failure_has_a_terminal_detached_report() {
        let report = launch_failure_report(
            "starter refused",
            Path::new("C:/logs/release.log"),
            "bearer-secret",
        );
        assert_eq!(report["token"], "bearer-secret");
        assert_eq!(report["result"], "failed");
        assert!(
            report["summary"]
                .as_str()
                .unwrap()
                .contains("starter refused")
        );
        assert_eq!(report["evidence"], json!(["C:/logs/release.log"]));
    }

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
        let (action, key) = checked(
            json!({"release": "20261204-abc", "environment": "test", "wait_for_runs_s": 45,
                   "op_key": "k-1"})
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(key.as_deref(), Some("k-1"));
        let call = invocation_with(tooling_under_test(), action, None).unwrap();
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
            None,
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

    /// Delivery correction A2: every owner-only act reached through a worker operation (deploying
    /// to DAY-TO-DAY or production) is refused by that operation, whatever the run's grant holds.
    #[test]
    fn every_owner_only_release_target_is_refused_to_a_run() {
        use mentis_ops::rules::permitted::{OWNER_ONLY, OwnerDoor};
        let mut seen = 0;
        for (act, _, _, door) in OWNER_ONLY {
            let OwnerDoor::Refused(op, target) = door else {
                continue;
            };
            assert_eq!(op, "initiate_release", "{act}");
            for environment in [target, "day-to-day", "DAY-TO-DAY", "prod"] {
                let (status, body) = invocation(
                    json!({"release": "r1", "environment": environment})
                        .as_object()
                        .unwrap(),
                    None,
                )
                .unwrap_err();
                assert_eq!(status, 403, "{act}: {environment}");
                assert_eq!(body["refusal"]["boundary"], "owner-only", "{act}");
                // FU-3: the refusal names the act in the list's own words.
                let said = body["error"].as_str().unwrap();
                assert!(said.contains(&format!("{act}: the owner does this (")), "{said}");
                assert!(said.contains("ask the owner with `request_decision`"), "{said}");
            }
            seen += 1;
        }
        assert_eq!(seen, 1);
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

    #[test]
    fn authorized_by_is_refused_and_never_widens_authority() {
        let (status, body) = checked(
            json!({"release": "r1", "environment": "test",
                   "authorized_by": {"source": "owner-in-chat", "note": "deploy it"}})
            .as_object()
            .unwrap(),
        )
        .unwrap_err();
        assert_eq!(status, 400);
        let words = body["error"].as_str().unwrap();
        assert!(
            words.contains("authorized only by the carried Work's initiate_release authority")
                && words.contains("Nothing was started"),
            "{words}"
        );
    }

    #[test]
    fn a_kept_key_replays_its_first_answer_refuses_other_arguments_and_a_half_start() {
        let logs = std::env::temp_dir().join(format!("relop-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&logs);
        let mut tooling = tooling_under_test();
        tooling.logs = logs.clone();
        let call = |release: &str, wait: u64| {
            invocation_with(
                tooling.clone(),
                Action::Deploy {
                    release: release.into(),
                    wait,
                },
                None,
            )
            .unwrap()
        };
        let kept = Kept::of(&call("r1", 30), "key-a");
        assert_eq!(kept.earlier().unwrap(), None, "a new key was never sent");

        // The server stopped between keeping the key and recording the start: never again.
        kept.starting().unwrap();
        let (status, body) = kept.earlier().unwrap_err();
        assert_eq!(status, 409);
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("not started again"),
            "{body}"
        );

        kept.started(&json!({"ok": true, "pid": 7, "release": "r1"}))
            .unwrap();
        // A new Kept over the same folder stands in for the server after its restart.
        let (status, body) = Kept::of(&call("r1", 30), "key-a")
            .earlier()
            .unwrap()
            .unwrap();
        assert_eq!(status, 202);
        assert_eq!(body["pid"], 7);
        assert_eq!(body["replayed"], true);

        for other in [
            Kept::of(&call("r2", 30), "key-a"),
            Kept::of(&call("r1", 31), "key-a"),
        ] {
            let (status, body) = other.earlier().unwrap_err();
            assert_eq!(status, 409);
            assert!(
                body["error"].as_str().unwrap().contains("other arguments"),
                "{body}"
            );
        }
        assert_eq!(Kept::of(&call("r1", 30), "key-b").earlier().unwrap(), None);
        kept.forget();
        assert_eq!(kept.earlier().unwrap(), None);
        let _ = std::fs::remove_dir_all(&logs);
    }

    /// E-22: the deploy's record names the run that initiated it. The initiator comes from the
    /// door's grant only, rides into both the checks-only preflight and the deploy, and changes
    /// nothing about what is checked or which deploy runs (the op_key's arguments are the same).
    #[test]
    fn the_initiating_run_from_the_grant_reaches_the_release_tool_as_provenance() {
        use super::super::grants::Identity;
        let identity = Identity {
            instance: Some("exe-1".into()),
            participant: Some("ent-carrier".into()),
            runtime: Some("claude".into()),
            expectation: Some("opr-work".into()),
            conversation: Some("ent-conv".into()),
            run: None,
            persona: Some("  ".into()),
            host: Some("a claimed host is not provenance of a deploy".into()),
        };
        let who = initiator(Some(&identity)).unwrap();
        assert_eq!(
            who,
            json!({"execution": "exe-1", "participant": "ent-carrier", "runtime": "claude",
                   "work": "opr-work", "conversation": "ent-conv"})
        );
        assert_eq!(initiator(None), None);
        assert_eq!(
            initiator(Some(&Identity {
                runtime: Some("claude".into()),
                ..Identity::default()
            })),
            None,
            "a grant that names no run names no initiator"
        );
        let deploy = || Action::Deploy {
            release: "r1".into(),
            wait: 30,
        };
        let call = invocation_with(tooling_under_test(), deploy(), Some(&who)).unwrap();
        assert_eq!(&call.args[7], "--initiated-by");
        let carried: Value = serde_json::from_str(&call.args[8]).unwrap();
        assert_eq!(carried, who);
        assert_eq!(call.args.len(), 9);
        let plain = invocation_with(tooling_under_test(), deploy(), None).unwrap();
        assert_eq!(Kept::of(&call, "k").asked, Kept::of(&plain, "k").asked);
    }

    /// Demonstration E: the same operation, granted the same way, starts the other mechanical
    /// steps of the TEST release process -- build (and qualify) a release of an accepted commit,
    /// and integrate an accepted commit into TEST's line -- each the release tool's own command,
    /// with only the arguments that action takes.
    #[test]
    fn build_and_integrate_are_the_release_tools_own_commands_with_their_own_arguments() {
        let asked = |args: Value| checked(args.as_object().unwrap());
        let (build, key) = asked(json!({"action": "build", "environment": "test",
            "commit": "3B6EE60C8CB3", "qualification_jobs": ["opr-gate-1"], "op_key": "k"}))
        .unwrap();
        assert_eq!(key.as_deref(), Some("k"));
        assert_eq!(
            build,
            Action::Build {
                commit: "3b6ee60c8cb3".into(),
                jobs: vec!["opr-gate-1".into()]
            }
        );
        let who = json!({"execution": "exe-1"});
        let call = invocation_with(tooling_under_test(), build, Some(&who)).unwrap();
        assert_eq!(
            call.args,
            [
                "--config",
                "C:/live/tools/env/environments.json",
                "release-test",
                "--commit",
                "3b6ee60c8cb3",
                "--qualification-job",
                "opr-gate-1",
                "--initiated-by",
                &who.to_string()
            ]
        );
        let (integrate, _) =
            asked(json!({"action": "integrate", "environment": "test", "commit": "3b6ee60c"}))
                .unwrap();
        let call = invocation_with(tooling_under_test(), integrate, None).unwrap();
        assert_eq!(
            call.args,
            [
                "--config",
                "C:/live/tools/env/environments.json",
                "integrate-test",
                "--commit",
                "3b6ee60c"
            ]
        );
        // each action takes only its own arguments; production and an unknown action never start
        for (args, status, words) in [
            (
                json!({"action": "integrate", "environment": "test", "commit": "3b6ee60c",
                    "release": "r1"}),
                400,
                "not an argument of initiate_release action integrate",
            ),
            (
                json!({"action": "integrate", "environment": "test", "commit": "3b6ee60c",
                    "qualification_jobs": []}),
                400,
                "not an argument of initiate_release action integrate",
            ),
            (
                json!({"action": "build", "environment": "test", "commit": "3b6ee60c",
                    "wait_for_runs_s": 5}),
                400,
                "not an argument of initiate_release action build",
            ),
            (
                json!({"action": "deploy", "environment": "test", "release": "r1",
                    "commit": "3b6ee60c"}),
                400,
                "not an argument of initiate_release action deploy",
            ),
            (
                json!({"action": "build", "environment": "test", "commit": "--help"}),
                400,
                "7 to 40 hex",
            ),
            (
                json!({"action": "integrate", "environment": "test", "commit": "main"}),
                400,
                "7 to 40 hex",
            ),
            (
                json!({"action": "build", "environment": "test", "commit": "3b6ee60c",
                    "qualification_jobs": ["--force"]}),
                400,
                "operation ids",
            ),
            (
                json!({"action": "build", "environment": "test", "commit": "3b6ee60c",
                    "qualification_jobs": "opr-1"}),
                400,
                "a list of at most",
            ),
            (
                json!({"action": "promote", "environment": "test", "release": "r1"}),
                400,
                "deploy (the default), build or integrate",
            ),
            (
                json!({"action": "integrate", "environment": "production", "commit": "3b6ee60c"}),
                403,
                "only the mechanical TEST",
            ),
            (
                json!({"action": "integrate", "environment": "test", "commit": "3b6ee60c",
                    "authorized_by": {"source": "owner"}}),
                400,
                "authorized only by",
            ),
        ] {
            let (got, body) = asked(args.clone()).unwrap_err();
            assert_eq!(got, status, "{args}: {body}");
            assert!(body.to_string().contains(words), "{args}: {body}");
        }
    }

    /// An op_key keeps what each action asked; a deploy's key keeps the shape it always had, so a
    /// key sent before the other actions existed still replays.
    #[test]
    fn an_op_key_is_bound_to_its_action_and_a_deploy_key_keeps_its_old_shape() {
        let call = |action| invocation_with(tooling_under_test(), action, None).unwrap();
        let deploy = Kept::of(
            &call(Action::Deploy {
                release: "r1".into(),
                wait: 30,
            }),
            "k",
        );
        assert_eq!(
            deploy.asked,
            json!({"release": "r1", "environment": "test", "wait_for_runs_s": "30"})
        );
        let integrate = Kept::of(
            &call(Action::Integrate {
                commit: "abcdef1".into(),
            }),
            "k",
        );
        let build = Kept::of(
            &call(Action::Build {
                commit: "abcdef1".into(),
                jobs: vec![],
            }),
            "k",
        );
        assert_ne!(integrate.asked, build.asked);
        assert_eq!(integrate.asked["action"], "integrate");
        assert_eq!(
            deploy.file, integrate.file,
            "the key names the file; the arguments must match"
        );
    }
}
