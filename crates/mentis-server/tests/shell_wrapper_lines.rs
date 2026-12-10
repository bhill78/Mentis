//! SECURITY + REGRESSION (wrapper repair 2): the command forms Codex writes are read as what they
//! run, and a line break is read only where it ends a statement as `;` does.
//!
//! The first repair read codex-acp's escalation line `"C:\\...\\powershell.exe" -Command
//! '<script>'` as its script, but only a one-line script: on TEST (2026-12-10, E0-2) a Builder's
//! `git add -- <paths><LF>git commit -m "..." -- <paths>` became an owner question while the same
//! two commands joined by `;` were judged by the run's consent. A study of 11,318 Codex calls
//! (evidence `wrapper-repair-2-20261210\STUDY.md`) found two routine forms the wrapper refused
//! although each command in them is read safely: a script of several lines, and a script codex
//! quotes in double quotes because it holds a backslash or an apostrophe (the two shells then
//! read `\\` differently: each reading is now judged, and the line is read when they agree).
//!
//! Each command of such a script is judged exactly as it would be on its own, and the script is
//! allowed only if every one is. A line break that does not end a statement in PowerShell or Bash
//! (a carriage return alone, a backtick, a trailing `,` `=` or operator, inside `(...)`) is not
//! read; one after `|`, `&&` or `||` joins the two lines, as both shells do.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, Writer, WriterConfig};
use mentis_server::mars::permissions::{
    Consent, LivePolicy, OperationEvidence, RunIdentity, SessionFacts, describe_request,
};
use serde_json::{Value, json};

const POWERSHELL: &str = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";
const DEV: &[&str] = &["read", "edit", "test", "build", "run", "git"];

/// codex-acp 2.3.0's `shlexQuote` (as in `shell_wrappers.rs`).
fn shlex_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".into();
    }
    const UNQ: u8 = 1;
    const SQ: u8 = 2;
    const DQ: u8 = 4;
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        let start = at;
        let mut allowed = UNQ | SQ | DQ;
        if chars[at] == '^' {
            allowed = SQ;
            at += 1;
        }
        while at < chars.len() {
            let c = chars[at];
            let mut next = allowed;
            if !(c.is_ascii_alphanumeric() || "+-./:@]_".contains(c)) {
                next &= !UNQ;
            }
            if "'^\\".contains(c) {
                next &= !SQ;
            }
            if "`$!^".contains(c) {
                next &= !DQ;
            }
            if next == 0 {
                break;
            }
            allowed = next;
            at += 1;
        }
        let chunk: String = chars[start..at].iter().collect();
        if allowed & UNQ != 0 {
            out += &chunk;
        } else if allowed & SQ != 0 {
            out += &format!("'{chunk}'");
        } else {
            out += &format!("\"{}\"", chunk.replace('\\', "\\\\").replace('"', "\\\""));
        }
    }
    out
}

/// The line codex-acp sends to run `script` in Windows PowerShell.
fn codex_line(script: &str) -> String {
    [POWERSHELL, "-Command", script]
        .iter()
        .map(|word| shlex_quote(word))
        .collect::<Vec<_>>()
        .join(" ")
}

fn workspace() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "shell-wrapper-lines-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    for folder in ["repo/.git", "repo/calc", "repo/tests", "repo/tools", "outside"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    std::fs::write(root.join("repo").join("calc").join("stats.py"), "x = 1\n").unwrap();
    std::fs::write(root.join("repo").join(".env"), "SECRET=1\n").unwrap();
    std::fs::write(root.join("outside").join("victim.txt"), "keep\n").unwrap();
    root
}

fn consent(repo: &Path, categories: &[&str]) -> Consent {
    Consent {
        mode: "task".into(),
        workspaces: vec![repo.to_string_lossy().into_owned()],
        categories: categories.iter().map(|c| (*c).to_owned()).collect(),
        tools: Vec::new(),
        research: false,
    }
}

/// The runtime's home: its own folder, so the test workspaces lie outside every home.
fn home() -> PathBuf {
    let home = std::env::temp_dir().join(format!("shell-wrapper-lines-home-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    home
}

/// The runtime's startup environment as MARS declares it (`mars/tooling.startup_env`).
fn declared() -> Value {
    let home = home().to_string_lossy().into_owned();
    let system = |name: &str| std::env::var(name).map_or(Value::Null, Value::String);
    json!({"how": "declared", "vars": {
        "HOME": home, "USERPROFILE": home, "HOMEDRIVE": null, "HOMEPATH": null,
        "BASH_ENV": null, "ENV": null, "PSModulePath": null, "XDG_CONFIG_HOME": null,
        "XDG_DATA_HOME": null, "SystemRoot": system("SystemRoot"), "ProgramFiles": system("ProgramFiles")
    }})
}

/// A permission request as codex-acp sends it: shell and where it starts not reported.
fn codex(command: &str, repo: &Path) -> Value {
    json!({
        "tool_call": {"kind": "execute", "status": "pending", "title": "Run command",
                      "raw_input": {"command": command, "cwd": repo.to_string_lossy()}},
        "options": [{"optionId": "allow_once", "kind": "allow_once"},
                    {"optionId": "cancel", "kind": "reject_once"}],
        "shell": null, "shell_cwd": null, "startup_env": declared()
    })
}

/// The script as a runtime that reports its shell would send it.
fn direct(command: &str, repo: &Path, shell: &str) -> Value {
    let name = if shell == "powershell" { "PowerShell" } else { "Bash" };
    json!({
        "tool_call": {"kind": "execute", "title": command,
                      "raw_input": {"command": command, "cwd": repo.to_string_lossy()},
                      "_meta": {"mars/tool": {"name": name, "shell": shell}}},
        "options": [{"optionId": "allow_once", "kind": "allow_once"},
                    {"optionId": "cancel", "kind": "reject_once"}],
        "shell": shell, "shell_cwd": repo.to_string_lossy(), "startup_env": declared()
    })
}

fn read(request: &Value, repo: &Path, categories: &[&str]) -> OperationEvidence {
    describe_request(request, Some(repo), &repo.with_file_name("brain"), &consent(repo, categories))
}

/// What a decision rests on: everything but how the question is worded.
fn seen(operation: &OperationEvidence) -> (String, bool, Vec<String>, Vec<String>, Vec<String>) {
    (
        operation.category.clone(),
        operation.within,
        operation.outside.clone(),
        operation.resources.clone(),
        operation.parts.clone(),
    )
}

fn unreadable(operation: &OperationEvidence) -> bool {
    operation.category == "other"
        && !operation.within
        && operation
            .outside
            .iter()
            .any(|why| why.contains("cannot be read safely"))
}

/// The scripts of several lines Codex wrote in the study (paths shortened), each with the same
/// commands joined by `;`.
const MULTI_LINE: &[&str] = &[
    // E0-2 on TEST, 2026-12-10
    "git add -- calc/stats.py tests/test_stats.py\ngit commit -m \"Implement restore drill runner\" -- calc/stats.py tests/test_stats.py",
    "git switch -c feature/restore-drill\ngit add -- calc/stats.py\ngit commit -m \"Add stats\" -- calc/stats.py",
    "git diff --check -- calc/stats.py\ngit add -- calc/stats.py\ngit commit -m \"Align stats\" -- calc/stats.py",
    "git status --short --branch\ngit rev-parse HEAD\ngit branch --show-current",
    "git log -4 --format='%H %s'\ngit status --short --branch",
    "Get-Content calc/stats.py -TotalCount 70\nGet-Content tests/test_stats.py\nGet-Content README.md",
    "python -m pytest -q\ngit status --short",
    "Set-Location tests\ngit status --short",
    "git status --short\n\n\ngit diff --stat\n",
    "git status --short\r\ngit diff --stat",
];

#[test]
fn a_script_of_several_lines_is_read_as_its_commands_joined_by_semicolons() {
    let root = workspace();
    let repo = root.join("repo");
    for script in MULTI_LINE {
        let joined = script
            .split('\n')
            .map(|line| line.trim_end_matches('\r'))
            .filter(|line| !line.trim().is_empty())
            .collect::<Vec<_>>()
            .join("; ");
        let line = codex_line(script);
        for categories in [DEV, &["read", "edit", "git"][..], &["read"][..]] {
            let wrapped = read(&codex(&line, &repo), &repo, categories);
            let alone = read(&direct(script, &repo, "powershell"), &repo, categories);
            let semicolons = read(&direct(&joined, &repo, "powershell"), &repo, categories);
            if script.contains('\r') {
                // codex-acp never sends a carriage return; a wrapper line holding one is not read
                assert!(unreadable(&wrapped), "{line:?}: read");
            } else {
                assert!(!unreadable(&wrapped), "{line:?}: not read as its script");
                assert_eq!(seen(&wrapped), seen(&alone), "{line:?} under {categories:?}");
                assert_eq!(wrapped.command.as_deref(), Some(line.as_str()), "the question shows what runs");
            }
            assert_eq!(seen(&alone), seen(&semicolons), "{script:?} under {categories:?}");
        }
    }
    // the E0-2 line as it reached Mentis, byte for byte, in its own consent: git, within
    let e02 = "\"C:\\\\Windows\\\\System32\\\\WindowsPowerShell\\\\v1.0\\\\powershell.exe\" -Command 'git add -- calc/stats.py tests/test_stats.py\ngit commit -m \"Implement restore drill runner\" -- calc/stats.py tests/test_stats.py'";
    assert_eq!(e02, codex_line(MULTI_LINE[0]));
    let operation = read(&codex(e02, &repo), &repo, DEV);
    assert_eq!((operation.category.as_str(), operation.within), ("git", true));
    // a line break inside a quoted string is part of the string
    let message = read(&codex(&codex_line("git commit -m \"first line\nsecond line\""), &repo), &repo, DEV);
    assert_eq!((message.category.as_str(), message.within), ("git", true));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn every_command_of_a_script_of_several_lines_must_be_allowed() {
    let root = workspace();
    let repo = root.join("repo");
    let outside = root.join("outside").to_string_lossy().replace('\\', "/");
    for script in [
        "git add -- calc/stats.py\ngit push origin main".to_owned(),
        "git status\ncurl.exe -sS https://example.com".into(),
        "git status\nGet-Content .env".into(),
        format!("git status\nSet-Content -Path '{outside}/probe.txt' -Value x"),
        format!("git add -- calc/stats.py\nRemove-Item -Recurse -Force '{outside}'"),
        "git status\nInvoke-Expression 'git status'".into(),
    ] {
        let wrapped = read(&codex(&codex_line(&script), &repo), &repo, DEV);
        assert!(!wrapped.within, "{script:?}: allowed");
        let alone = read(&direct(&script, &repo, "powershell"), &repo, DEV);
        if !unreadable(&wrapped) {
            assert_eq!(seen(&wrapped), seen(&alone), "{script:?}");
        }
    }
    let _ = std::fs::remove_dir_all(root);
}

/// SECURITY: a line break where PowerShell (or Bash) goes on with the statement, or ends one the
/// reader would not end, is not read; in the wrapper and with the shell reported alike.
#[test]
fn a_line_break_that_does_not_end_a_statement_is_not_read() {
    let root = workspace();
    let repo = root.join("repo");
    let outside = root.join("outside").to_string_lossy().replace('\\', "/");
    for script in [
        // a carriage return alone ends a PowerShell statement (and a comment): Bash keeps it
        format!("git status\rRemove-Item -Recurse -Force '{outside}'"),
        format!("git status # note\rRemove-Item -Recurse -Force '{outside}'"),
        // a backtick goes on to the next line
        "git status `\n--short".into(),
        // an array, an assignment or an expression goes on
        format!("Get-Content calc/stats.py,\n'{outside}/victim.txt'"),
        "$p =\n'calc/stats.py'".into(),
        "$ok = $true -and\n$false".into(),
        "$n = 1 +\n2".into(),
        // inside (...) or [...]
        format!("Get-Content (Join-Path '{outside}'\n'victim.txt')"),
        "Write-Output @(\n'a'\n'b')".into(),
    ] {
        let wrapped = read(&codex(&codex_line(&script), &repo), &repo, DEV);
        assert!(unreadable(&wrapped), "{script:?}: read as {} within={}", wrapped.category, wrapped.within);
        let alone = read(&direct(&script, &repo, "powershell"), &repo, DEV);
        assert!(!alone.within, "{script:?} (PowerShell reported): allowed");
        assert!(unreadable(&alone), "{script:?} (PowerShell reported): read as {}", alone.category);
    }
    // the carriage return in Bash too, and with no shell reported
    for shell in ["bash", "powershell"] {
        let operation = read(&direct(&format!("git status\rrm -rf '{outside}'"), &repo, shell), &repo, DEV);
        assert!(unreadable(&operation), "{shell}: a carriage return was read");
    }
    let bare = read(&codex(&format!("git status\rRemove-Item -Recurse '{outside}'"), &repo), &repo, DEV);
    assert!(unreadable(&bare), "no shell reported: a carriage return was read");
    let _ = std::fs::remove_dir_all(root);
}

/// A line that ends in `|`, `&&` or `||` goes on to the next in both shells: read as one line.
#[test]
fn a_pipe_or_chain_that_goes_on_to_the_next_line_is_read_as_one_line() {
    let root = workspace();
    let repo = root.join("repo");
    let outside = root.join("outside").to_string_lossy().replace('\\', "/");
    for (script, one_line, shell) in [
        (
            format!("Get-ChildItem '{outside}' |\nMove-Item -Destination ."),
            format!("Get-ChildItem '{outside}' | Move-Item -Destination ."),
            "powershell",
        ),
        (
            format!("Get-ChildItem '{outside}' |\n\nCopy-Item -Destination ."),
            format!("Get-ChildItem '{outside}' | Copy-Item -Destination ."),
            "powershell",
        ),
        ("git status &&\ngit diff".into(), "git status && git diff".into(), "bash"),
        ("cd tests ||\nrm -rf calc".into(), "cd tests || rm -rf calc".into(), "bash"),
        ("git status --short |\n  head -5".into(), "git status --short | head -5".into(), "bash"),
    ] {
        let split = read(&direct(&script, &repo, shell), &repo, DEV);
        let joined = read(&direct(&one_line, &repo, shell), &repo, DEV);
        assert_eq!(seen(&split), seen(&joined), "{script:?} in {shell}");
    }
    // the piped writer is still asked, through the wrapper too
    let moved = read(
        &codex(&codex_line(&format!("Get-ChildItem '{outside}' |\nMove-Item -Destination .")), &repo),
        &repo,
        DEV,
    );
    assert!(!moved.within, "a piped Move-Item on the next line was allowed");
    let _ = std::fs::remove_dir_all(root);
}

/// SECURITY: what stays unreadable in the wrapper line itself.
#[test]
fn a_wrapper_line_with_a_line_break_outside_its_script_is_not_read() {
    let root = workspace();
    let repo = root.join("repo");
    let ps = shlex_quote(POWERSHELL);
    for line in [
        // a line break outside the quoted script would end the command
        format!("{ps} -Command 'git status'\nRemove-Item -Recurse C:/x"),
        format!("{ps} -Command\n'git status'"),
        format!("{ps}\n-Command 'git status'"),
        format!("{ps} -Command 'git status'\n"),
        // a carriage return anywhere
        format!("{ps} -Command 'git status\r\ngit diff'"),
        format!("{ps} -Command 'git status\rgit diff'"),
        // Bash drops a backslash-newline inside double quotes; PowerShell keeps it
        format!("{ps} -Command \"git status\\\ngit diff\""),
        // a blank other than a space or a tab between words
        format!("{ps}\u{2028}-Command 'git status'"),
        format!("{ps} -Command\u{a0}'git status'"),
        // a here-string runs what it holds
        codex_line("@'\nprint(1)\n'@ | python -"),
        // a nested wrapper is read once more and no further
        codex_line("bash -lc \"cmd /c git status\ngit diff\""),
        // a network or device path is not the system's shell, however it collapses (CR10-1)
        r#"//usr/bin/bash.exe -c "git status # \\x""#.into(),
        "//usr/bin/bash.exe -c 'git status'".into(),
        // a rooted program is, on Windows, the current drive's: two readings that differ are
        // not judged (CR10-2)
        r#"/usr/bin/bash.exe -c "git status # \\x""#.into(),
        // nor any program but Windows PowerShell's own: a path under Program Files may pass
        // through a link into the workspace (CR10-3)
        r#""C:/Program Files/TrustedApp/link/bash.exe" -c "git status # \\x""#.into(),
        r#""C:/Program Files/Git/bin/bash.exe" -c "git status # \\x""#.into(),
        format!("{} -Command 'git status'", shlex_quote(r"\\host\share\WindowsPowerShell\v1.0\powershell.exe")),
        format!("{} -Command 'git status'", shlex_quote(r"\\?\C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")),
        // a bare program word: PowerShell runs the line and passes each quoted piece as its own
        // argument (`git -C ..\outside status`), where Bash joins them (CR10 round 1)
        format!("{} -Command \"git -C\"'..\\outside status'", POWERSHELL.replace('\\', "\\\\")),
        "C:/Windows/System32/WindowsPowerShell/v1.0/powershell.exe -Command \"git -C\"'../outside status'".into(),
        "C:/Windows/System32/WindowsPowerShell/v1.0/powershell.exe -Command \"git commit -m \"\"x\"\"\"".into(),
    ] {
        let operation = read(&codex(&line, &repo), &repo, DEV);
        assert!(
            operation.category == "other" && !operation.within,
            "{line:?}: read as {} within={}",
            operation.category,
            operation.within
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

/// codex-acp quotes a script holding a backslash or an apostrophe in double quotes: Bash reads
/// `\\` as one backslash, PowerShell as two. Both readings are judged; the line is read when they
/// agree, and is otherwise asked.
#[test]
fn a_script_the_two_readings_quote_differently_is_judged_in_both() {
    let root = workspace();
    let repo = root.join("repo");
    for script in [
        r"git add -- calc\stats.py",
        r"python tools\inventory.py collect",
        r"Get-Content calc\stats.py -TotalCount 40",
        "rg -n 'mean|median' calc tests",
        "git add -- calc\\stats.py\ngit commit -m \"Fix mean\" -- calc/stats.py",
    ] {
        let line = codex_line(script);
        assert!(line.contains("-Command \""), "{line}: not double-quoted");
        let wrapped = read(&codex(&line, &repo), &repo, DEV);
        let alone = read(&direct(script, &repo, "powershell"), &repo, DEV);
        if unreadable(&wrapped) {
            // the readings were judged differently: asked, as before
            continue;
        }
        assert_eq!(seen(&wrapped), seen(&alone), "{line}");
    }
    let simple = read(&codex(&codex_line(r"git add -- calc\stats.py"), &repo), &repo, DEV);
    if cfg!(windows) {
        assert_eq!((simple.category.as_str(), simple.within), ("git", true));
    } else {
        // off Windows `C:\...` names a file in the working directory: only identical scripts
        // are read there, as before this repair (CR10-2)
        assert!(unreadable(&simple), "{simple:?}");
    }
    // read as before this repair: codex splits its quoting around `!` (`'"'!x'"'`), and both
    // readings join the pieces
    let globs = codex_line("rg --files -g '!*.pyc' -g '!**/__pycache__/**'");
    assert!(globs.contains("'\"'!"), "{globs}");
    let operation = read(&codex(&globs, &repo), &repo, DEV);
    assert_eq!((operation.category.as_str(), operation.within), ("read", true), "{globs}");
    // where one reading cannot be read, or the two are judged differently, the line is asked
    for script in [
        r#"git commit -m "it's done" -- calc\stats.py"#, // \" ends PowerShell's string early
        "git commit -m \"it's done\"\ngit push origin main",
        r"Remove-Item -Recurse -Force ..\outside", // judged alike in both, and not covered
    ] {
        let operation = read(&codex(&codex_line(script), &repo), &repo, DEV);
        assert!(!operation.within, "{script:?}: allowed");
    }
    let _ = std::fs::remove_dir_all(root);
}

/// SECURITY (CR9-1, CR9-8, CR9-5): a script of several lines is unwrapped under exactly the
/// startup conditions of a one-line script.
#[test]
fn a_script_of_several_lines_keeps_the_startup_boundaries() {
    let home = home();
    let inside = home.join("projects").join("repo");
    std::fs::create_dir_all(inside.join(".git")).unwrap();
    let script = "git add -- a.py\ngit commit -m \"x\" -- a.py";
    let operation = read(&codex(&codex_line(script), &inside), &inside, DEV);
    assert!(operation.category == "other" && !operation.within, "workspace in the home: read");
    // no startup environment declared: not unwrapped
    let root = workspace();
    let repo = root.join("repo");
    let mut request = codex(&codex_line(script), &repo);
    request["startup_env"] = Value::Null;
    let undeclared = read(&request, &repo, DEV);
    assert!(undeclared.category == "other" && !undeclared.within, "no startup_env: read");
    let _ = std::fs::remove_dir_all(root);
}

// ---------------------------------------------------------------------------------------------
// The production callback, end to end.

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python(script: &str, arg: &Path) -> String {
    let made = Command::new(
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the corpus oracle"),
    )
    .current_dir(repo_root())
    .env("PYTHONPATH", repo_root())
    .env("PYTHONDONTWRITEBYTECODE", "1")
    .arg("-c")
    .arg(script)
    .arg(arg)
    .output()
    .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    String::from_utf8(made.stdout).unwrap().trim().to_owned()
}

fn wire(command: &str, repo: &Path) -> Value {
    json!({
        "jsonrpc": "2.0", "id": 7, "method": "session/request_permission",
        "params": {
            "sessionId": "s-1",
            "toolCall": {"toolCallId": "call_1", "kind": "execute", "status": "pending",
                         "title": "Run command",
                         "rawInput": {"command": command, "cwd": repo.to_string_lossy()}},
            "options": [
                {"optionId": "allow_once", "name": "Yes, proceed", "kind": "allow_once"},
                {"optionId": "cancel", "name": "No", "kind": "reject_once"}
            ]
        }
    })
}

/// A Brain holding one run whose request consents `categories` in `repo` (the task's consent).
fn policy_for(root: &Path, repo: &Path, categories: &[&str], n: u32) -> (LivePolicy, Writer) {
    let brain = root.join(format!("brain-{n}"));
    python(
        "import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()",
        &brain,
    );
    let owner = python(
        "import sys\nfrom mentis.api import open_corpus\nfrom mentis.worker import Surface\nc=open_corpus(sys.argv[1])\nprint(Surface(sys.argv[1], corpus=c).cv.create_participant('@Owner', about='the owner'))\nc.close()",
        &brain,
    );
    let (writer, _task) = Writer::open(&brain, WriterConfig::default()).unwrap();
    let run = RunIdentity {
        run: format!("opr-lines-run-{n}"),
        at: 1_796_100_000.0,
        actor: "ent-agent".into(),
        conversation: "ent-conversation".into(),
        turn: "ent-turn".into(),
        execution: format!("exe-lines-{n}"),
        runtime: "codex".into(),
    };
    let consent = mentis_record::pyjson::dict([
        ("mode", Py::str("task")),
        ("workspaces", Py::List(vec![Py::str(repo.to_string_lossy())])),
        ("categories", Py::List(categories.iter().map(|c| Py::str(*c)).collect())),
    ]);
    let mut detail = mentis_record::pyjson::dict([("expects", Py::str("result"))]);
    detail.set("consent", consent);
    writer
        .append_act(ActRecord {
            id: format!("opr-request-{n}"),
            at: run.at - 1.0,
            actor: owner,
            act: "expectation-recorded".into(),
            conversation: Some(run.conversation.clone()),
            turn: Some(run.turn.clone()),
            detail: Some(detail),
            ..ActRecord::default()
        })
        .unwrap();
    writer
        .append_act(ActRecord {
            id: run.run.clone(),
            at: run.at,
            actor: run.actor.clone(),
            act: "execution-started".into(),
            conversation: Some(run.conversation.clone()),
            turn: Some(run.turn.clone()),
            execution: Some(run.execution.clone()),
            runtime: Some(run.runtime.clone()),
            caused_by: Some(format!("opr-request-{n}")),
            detail: Some(mentis_record::pyjson::dict([(
                "workspace",
                Py::str(repo.to_string_lossy()),
            )])),
            ..ActRecord::default()
        })
        .unwrap();
    let policy =
        LivePolicy::new(writer.clone(), &brain, run, Some(repo), Duration::from_millis(300)).unwrap();
    (policy, writer)
}

fn answered(policy: &mut LivePolicy, command: &str, repo: &Path) -> bool {
    let reported = json!({"startup_env": declared()});
    let facts = SessionFacts::new(Some(&repo.to_string_lossy()), Some(&reported));
    policy.handle(&facts.request(&wire(command, repo))).result["outcome"]["optionId"] == "allow_once"
}

#[test]
fn the_production_callback_allows_a_script_of_several_lines_only_when_every_command_is_covered() {
    let root = workspace();
    let repo = root.join("repo");
    let outside = root.join("outside").to_string_lossy().replace('\\', "/");
    let (mut policy, writer) = policy_for(&root, &repo, DEV, 1);
    for script in [
        "git add -- calc/stats.py tests/test_stats.py\ngit commit -m \"Implement restore drill runner\" -- calc/stats.py tests/test_stats.py",
        "git switch -c feature/restore-drill\ngit add -- calc/stats.py\ngit commit -m \"Add stats\" -- calc/stats.py",
        "git status --short --branch\ngit rev-parse HEAD",
    ] {
        assert!(answered(&mut policy, &codex_line(script), &repo), "{script:?} was not allowed");
    }
    // two readings judged alike: read on Windows only (CR10-2)
    let backslash = codex_line(r"git add -- calc\stats.py");
    assert_eq!(answered(&mut policy, &backslash, &repo), cfg!(windows), "{backslash:?}");
    for script in [
        "git add -- calc/stats.py\ngit push origin main".to_owned(),
        format!("git status\nSet-Content -Path '{outside}/probe.txt' -Value x"),
        format!("git status\nRemove-Item -Recurse -Force '{outside}'"),
        "git status\nGet-Content .env".into(),
        format!("Get-ChildItem '{outside}' |\nMove-Item -Destination ."),
        "git status `\n--short".into(),
    ] {
        assert!(!answered(&mut policy, &codex_line(&script), &repo), "{script:?} was allowed");
    }
    for line in [
        format!("{} -Command 'git status'\nRemove-Item -Recurse C:/x", shlex_quote(POWERSHELL)),
        format!("{} -Command 'git status\rRemove-Item -Recurse C:/x'", shlex_quote(POWERSHELL)),
    ] {
        assert!(!answered(&mut policy, &line, &repo), "{line:?} was allowed");
    }
    drop(policy);
    drop(writer);
    // a commit without the git category is still not the task's, on several lines too
    let (mut narrow, narrow_writer) = policy_for(&root, &repo, &["read", "edit"], 2);
    assert!(!answered(&mut narrow, &codex_line("git status\ngit commit -m y"), &repo));
    assert!(answered(&mut narrow, &codex_line("git status\ngit diff --stat"), &repo));
    drop(narrow);
    drop(narrow_writer);
    let _ = std::fs::remove_dir_all(root);
}
