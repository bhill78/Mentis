//! SECURITY (CR9-1, -3, -4, -5, -6): a shell wrapper is read as its script only while no startup
//! file its shell may load lies in a writable workspace, as spelt or as it really is, under the
//! RUNTIME's environment as MARS declared it (`mars/tooling.startup_env`), never the server's.

use std::collections::BTreeMap;
use std::path::Path;

use mentis_server::mars::permissions::{Consent, OperationEvidence, describe_request};
use serde_json::{Value, json};

const DEV: &[&str] = &["read", "edit", "test", "build", "run", "git"];
const NAMES: [&str; 11] = [
    "HOME", "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "BASH_ENV", "ENV", "PSModulePath",
    "XDG_CONFIG_HOME", "XDG_DATA_HOME", "SystemRoot", "ProgramFiles",
];
const BASH: &str = "/usr/bin/bash -lc 'git status'";
const CODEX: &str =
    "\"C:\\\\Windows\\\\System32\\\\WindowsPowerShell\\\\v1.0\\\\powershell.exe\" -Command 'git status'";
const PWSH: &str = "/usr/bin/pwsh -Command 'git status'";

fn consent(repo: &Path) -> Consent {
    Consent {
        mode: "task".into(),
        workspaces: vec![repo.to_string_lossy().into_owned()],
        categories: DEV.iter().map(|c| (*c).to_owned()).collect(),
        tools: Vec::new(),
        research: false,
    }
}

/// A declared startup environment: every name, `null` unless given.
fn env(given: &[(&str, &Path)]) -> Value {
    let mut vars: BTreeMap<&str, Value> = NAMES.iter().map(|name| (*name, Value::Null)).collect();
    for (name, value) in given {
        vars.insert(name, json!(value.to_string_lossy()));
    }
    json!({"how": "declared", "vars": vars})
}

fn read(command: &str, repo: &Path, shell: Option<&str>, startup: Value) -> OperationEvidence {
    let request = json!({
        "tool_call": {"kind": "execute", "title": command,
                      "raw_input": {"command": command, "cwd": repo.to_string_lossy()}},
        "options": [{"optionId": "allow_once", "kind": "allow_once"},
                    {"optionId": "cancel", "kind": "reject_once"}],
        "shell": shell, "shell_cwd": shell.map(|_| repo.to_string_lossy()),
        "startup_env": startup
    });
    describe_request(&request, Some(repo), &repo.with_file_name("brain"), &consent(repo))
}

fn readable(operation: &OperationEvidence) -> bool {
    operation.category == "read" && operation.within
}

#[test]
fn startup_code_the_run_could_write_stops_the_reading() {
    let root = std::env::temp_dir().join(format!("wrapper-startup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (home, other, repo) = (root.join("home"), root.join("other"), root.join("repo"));
    for folder in [&home, &other, &repo] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let homes = env(&[("HOME", &home), ("USERPROFILE", &other)]);
    let bash = |startup: Value| read(BASH, &repo, Some("bash"), startup);
    let codex = |startup: Value| read(CODEX, &repo, None, startup);
    let pwsh = |startup: Value| read(PWSH, &repo, Some("bash"), startup);

    // control: homes outside the workspace -- read
    assert!(readable(&bash(homes.clone())), "control bash");
    assert!(readable(&pwsh(homes.clone())), "control pwsh");
    if !cfg!(windows) {
        // (on Windows the real Documents folder is consulted as well)
        assert!(readable(&codex(homes.clone())), "control codex");
    }

    // CR9-5: nothing declared, declared not-reported, or a name left out -- nothing is read
    for startup in [
        Value::Null,
        json!({"how": "not-reported", "vars": null}),
        json!({"how": "declared", "vars": {"HOME": home.to_string_lossy()}}),
        json!({"how": "observed", "vars": homes["vars"].clone()}),
    ] {
        assert!(!readable(&bash(startup.clone())), "bash with {startup}");
        assert!(!readable(&codex(startup.clone())), "codex with {startup}");
    }
    // no home at all
    assert!(!readable(&bash(env(&[]))), "no home");

    // CR9-5: the runtime entry's own environment, whatever the server's: BASH_ENV / ENV into
    // the workspace, HOME the workspace, PSModulePath in the workspace
    let startup = repo.join("startup.sh");
    for name in ["BASH_ENV", "ENV"] {
        let declared = env(&[("HOME", &home), ("USERPROFILE", &other), (name, &startup)]);
        assert!(!readable(&bash(declared)), "{name} declared");
    }
    // CR9-4: HOME is the workspace while USERPROFILE is elsewhere, and the other way round
    assert!(!readable(&bash(env(&[("HOME", &repo), ("USERPROFILE", &other)]))), "HOME is the workspace");
    assert!(!readable(&bash(env(&[("HOME", &other), ("USERPROFILE", &repo)]))), "USERPROFILE is the workspace");
    assert!(!readable(&codex(env(&[("HOME", &other), ("USERPROFILE", &repo)]))), "USERPROFILE (codex)");
    let modules = repo.join("Modules");
    let declared = env(&[("HOME", &home), ("USERPROFILE", &other), ("PSModulePath", &modules)]);
    assert!(!readable(&codex(declared)), "PSModulePath in the workspace");

    // CR9-6: PowerShell on Unix reads its profiles under XDG_CONFIG_HOME
    let declared = env(&[("HOME", &home), ("USERPROFILE", &other), ("XDG_CONFIG_HOME", &repo)]);
    assert!(!readable(&pwsh(declared.clone())), "XDG_CONFIG_HOME is the workspace (pwsh)");
    assert!(!readable(&codex(declared)), "XDG_CONFIG_HOME is the workspace (codex)");
    let elsewhere = env(&[("HOME", &home), ("USERPROFILE", &other), ("XDG_CONFIG_HOME", &other)]);
    assert!(readable(&pwsh(elsewhere)), "XDG_CONFIG_HOME elsewhere");

    // CR9-8: PowerShell's user modules under XDG_DATA_HOME, and any workspace inside a home
    let declared = env(&[("HOME", &home), ("USERPROFILE", &other), ("XDG_DATA_HOME", &repo)]);
    assert!(!readable(&pwsh(declared.clone())), "XDG_DATA_HOME is the workspace (pwsh)");
    assert!(!readable(&codex(declared)), "XDG_DATA_HOME is the workspace (codex)");
    let modules = home.join(".local/share/powershell/Modules/WorkspaceModule");
    std::fs::create_dir_all(&modules).unwrap();
    let in_home = read(PWSH, &modules, Some("bash"), homes.clone());
    assert!(!readable(&in_home), "a workspace at the home's PowerShell module folder");
    let in_home = read(BASH, &home.join(".local"), Some("bash"), homes.clone());
    assert!(!readable(&in_home), "a workspace inside the home (bash)");

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        // CR9-3: a login file that links into the workspace (the link the owner's, its target
        // not, and not yet written)
        symlink(repo.join("startup"), home.join(".bash_profile")).unwrap();
        assert!(!readable(&bash(homes.clone())), ".bash_profile links into the workspace");
        std::fs::remove_file(home.join(".bash_profile")).unwrap();
        assert!(readable(&bash(homes.clone())), "link removed");

        // a Documents folder redirected (linked) into the workspace: its profiles are the run's
        std::fs::create_dir_all(repo.join("docs")).unwrap();
        symlink(repo.join("docs"), home.join("Documents")).unwrap();
        assert!(!readable(&codex(homes.clone())), "Documents links into the workspace");
        std::fs::remove_file(home.join("Documents")).unwrap();

        // a link inside a startup folder that leads into the workspace
        std::fs::create_dir_all(home.join(".config").join("powershell")).unwrap();
        symlink(repo.join("mod"), home.join(".config").join("powershell").join("mod")).unwrap();
        assert!(!readable(&codex(homes.clone())), "a link in a startup folder");
        std::fs::remove_file(home.join(".config").join("powershell").join("mod")).unwrap();
        assert!(readable(&codex(homes.clone())), "startup folder link removed");
    }
    let _ = std::fs::remove_dir_all(root);
}
