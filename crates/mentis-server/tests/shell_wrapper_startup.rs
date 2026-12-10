//! SECURITY (CR9-1, -3, -4): a shell wrapper is read as its script only while no startup file its
//! shell may load lies in a writable workspace, as spelt or as it really is, under every home the
//! runtime may have. One test in its own binary: it sets the process's home variables.

use std::path::Path;

use mentis_server::mars::permissions::{Consent, OperationEvidence, describe_request};
use serde_json::{Value, json};

const DEV: &[&str] = &["read", "edit", "test", "build", "run", "git"];

fn consent(repo: &Path) -> Consent {
    Consent {
        mode: "task".into(),
        workspaces: vec![repo.to_string_lossy().into_owned()],
        categories: DEV.iter().map(|c| (*c).to_owned()).collect(),
        tools: Vec::new(),
        research: false,
    }
}

fn request(command: &str, repo: &Path, shell: Option<&str>) -> Value {
    json!({
        "tool_call": {"kind": "execute", "title": command,
                      "raw_input": {"command": command, "cwd": repo.to_string_lossy()}},
        "options": [{"optionId": "allow_once", "kind": "allow_once"},
                    {"optionId": "cancel", "kind": "reject_once"}],
        "shell": shell, "shell_cwd": shell.map(|_| repo.to_string_lossy())
    })
}

fn read(command: &str, repo: &Path, shell: Option<&str>) -> OperationEvidence {
    describe_request(
        &request(command, repo, shell),
        Some(repo),
        &repo.with_file_name("brain"),
        &consent(repo),
    )
}

fn readable(operation: &OperationEvidence) -> bool {
    operation.category == "read" && operation.within
}

/// SAFETY of `set_var`/`remove_var`: this binary holds this one test, so no other thread reads
/// the environment while it changes.
fn homes(home: Option<&Path>, userprofile: Option<&Path>) {
    unsafe {
        for name in ["HOME", "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "BASH_ENV", "ENV", "PSModulePath"] {
            std::env::remove_var(name);
        }
        if let Some(home) = home {
            std::env::set_var("HOME", home);
        }
        if let Some(userprofile) = userprofile {
            std::env::set_var("USERPROFILE", userprofile);
        }
    }
}

#[test]
fn startup_files_in_a_workspace_by_any_home_spelling_or_link_stop_the_reading() {
    let root = std::env::temp_dir().join(format!("wrapper-startup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (home, other, repo) = (root.join("home"), root.join("other"), root.join("repo"));
    for folder in [&home, &other, &repo] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let bash = "/usr/bin/bash -lc 'git status'";
    let codex = "\"C:\\\\Windows\\\\System32\\\\WindowsPowerShell\\\\v1.0\\\\powershell.exe\" -Command 'git status'";

    // control: homes outside the workspace -- read
    homes(Some(&home), Some(&other));
    assert!(readable(&read(bash, &repo, Some("bash"))), "control bash");
    if !cfg!(windows) {
        assert!(readable(&read(codex, &repo, None)), "control codex");
    }

    // no home at all -- nothing is read
    homes(None, None);
    assert!(!readable(&read(bash, &repo, Some("bash"))), "no home");

    // CR9-4: HOME is the workspace while USERPROFILE is elsewhere (and the other way round)
    homes(Some(&repo), Some(&other));
    assert!(!readable(&read(bash, &repo, Some("bash"))), "HOME is the workspace");
    homes(Some(&other), Some(&repo));
    assert!(!readable(&read(bash, &repo, Some("bash"))), "USERPROFILE is the workspace");
    assert!(!readable(&read(codex, &repo, None)), "USERPROFILE is the workspace (codex)");

    // BASH_ENV / ENV name a file any script runs first
    homes(Some(&home), Some(&other));
    for name in ["BASH_ENV", "ENV"] {
        unsafe { std::env::set_var(name, "/somewhere/env.sh") };
        assert!(!readable(&read(bash, &repo, Some("bash"))), "{name} set");
        unsafe { std::env::remove_var(name) };
    }

    // a PSModulePath folder in the workspace
    unsafe { std::env::set_var("PSModulePath", repo.join("Modules")) };
    assert!(!readable(&read(codex, &repo, None)), "PSModulePath in the workspace");
    unsafe { std::env::remove_var("PSModulePath") };

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        // CR9-3: a login file that links into the workspace (the link the owner's, its target not)
        symlink(repo.join("startup"), home.join(".bash_profile")).unwrap();
        assert!(!readable(&read(bash, &repo, Some("bash"))), ".bash_profile links into the workspace");
        std::fs::remove_file(home.join(".bash_profile")).unwrap();
        assert!(readable(&read(bash, &repo, Some("bash"))), "link removed");

        // a Documents folder redirected (linked) into the workspace: its profiles are the run's
        std::fs::create_dir_all(repo.join("docs")).unwrap();
        symlink(repo.join("docs"), home.join("Documents")).unwrap();
        assert!(!readable(&read(codex, &repo, None)), "Documents links into the workspace");
        std::fs::remove_file(home.join("Documents")).unwrap();

        // a link inside a startup folder that leads into the workspace
        std::fs::create_dir_all(home.join(".config").join("powershell")).unwrap();
        symlink(repo.join("mod"), home.join(".config").join("powershell").join("mod")).unwrap();
        assert!(!readable(&read(codex, &repo, None)), "a link in a startup folder");
        std::fs::remove_file(home.join(".config").join("powershell").join("mod")).unwrap();
        assert!(readable(&read(codex, &repo, None)), "startup folder link removed");
    }
    let _ = std::fs::remove_dir_all(root);
}
