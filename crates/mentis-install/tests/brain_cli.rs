//! `mentis brain status|verify|inspect` against `python -m mentis.brain` over the same folders: the
//! same answers byte for byte and the same exit statuses. The native command runs with an empty
//! environment.

use mentis_install::initialize_new_brain;
use mentis_record::{BackupKind, Brain, create_backup};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn scratch(name: &str) -> PathBuf {
    let top =
        std::env::temp_dir().join(format!("mentis-npcli-brain-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&top);
    fs::create_dir_all(&top).unwrap();
    // Linux's temporary folder may be a link; Windows' canonical form is not what is typed.
    if cfg!(windows) {
        top
    } else {
        fs::canonicalize(&top).unwrap()
    }
}

fn born(top: &Path) -> PathBuf {
    let root = top.join("brain");
    Brain::create(&root).unwrap();
    initialize_new_brain(&root).unwrap();
    root
}

fn native(args: &[&str], folder: &Path) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mentis"));
    command.env_clear().arg("brain").args(args).arg(folder);
    // Windows will not start a process without its system root.
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    command.output().unwrap()
}

fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

fn run_python(interpreter: &std::ffi::OsStr, args: &[&str], folder: &Path) -> Output {
    Command::new(interpreter)
        .current_dir(repository())
        .env("PYTHONIOENCODING", "utf-8")
        .args(args)
        .arg(folder)
        .output()
        .unwrap()
}

fn said(output: &Output) -> (Option<i32>, String) {
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
    )
}

/// Runs `change` (Python, the folder as `sys.argv[1]`) on a Brain: the faults to be found.
fn spoil(interpreter: &std::ffi::OsStr, root: &Path, change: &str) {
    let output = run_python(interpreter, &["-c", change], root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

const DROPPED_TRIGGER: &str = "import sqlite3,sys,os; c=sqlite3.connect(os.path.join(sys.argv[1],'corpus.db')); c.execute('DROP TRIGGER entry_no_update'); c.commit(); c.close()";
const FORGED_ROW: &str = "import sqlite3,sys,os; c=sqlite3.connect(os.path.join(sys.argv[1],'corpus.db')); sql=c.execute(\"SELECT sql FROM sqlite_master WHERE name='entry_no_update'\").fetchone()[0]; c.execute('DROP TRIGGER entry_no_update'); c.execute(\"UPDATE entry SET body='{}' WHERE seq=(SELECT MAX(seq) FROM entry)\"); c.execute(sql); c.commit(); c.close()";
const DROPPED_INDEX: &str = "import sqlite3,sys,os; c=sqlite3.connect(os.path.join(sys.argv[1],'corpus.db')); c.execute('DROP INDEX idx_entry_family'); c.commit(); c.close()";
const LEGACY_OPEN: &str = "import sqlite3,sys,os; c=sqlite3.connect(os.path.join(sys.argv[1],'corpus.db')); c.execute('PRAGMA user_version=1'); c.commit(); c.close()";
const NEWER_MARKER: &str = "import sys,os,json; p=os.path.join(sys.argv[1],'mentis-corpus.json'); open(p,'w').write(json.dumps({'corpus_version':99}))";
const MISSING_DELETION: &str = "import sqlite3,sys,os,json; r=sys.argv[1]; c=sqlite3.connect(os.path.join(r,'corpus.db')); cid=c.execute('SELECT corpus_id FROM corpus').fetchone()[0]; conv=c.execute('SELECT id FROM entry ORDER BY seq LIMIT 1').fetchone()[0]; c.close(); open(os.path.abspath(r)+'.erasures.jsonl','w').write(json.dumps({'corpus_id':cid,'conversation':conv,'deletion':'opr-000000000000','at':1.5,'by':'owner','rows':1})+'\\n'+'not json\\n')";
const VERSION_ONE: &str = "import sys; from mentis.spine import migrations as m; m.create_brain(sys.argv[1], ms=(m.ADOPT,))";
const NOT_A_DATABASE: &str = "import sys,os; os.makedirs(sys.argv[1],exist_ok=True); open(os.path.join(sys.argv[1],'corpus.db'),'wb').write(b'this is no database at all'*100)";
const RESTORING: &str = "import sys,os; open(os.path.join(sys.argv[1],'.mentis.restoring'),'w').write('{\"quarantine_id\": \"q-1\"}')";

#[test]
fn every_brain_answer_matches_python_on_the_same_folder() {
    let Some(interpreter) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        eprintln!("skipped: MENTIS_PARITY_PYTHON is not set");
        return;
    };
    let top = scratch("parity");
    let mut folders: Vec<(&str, PathBuf)> = Vec::new();
    let sound = born(&top.join("sound"));
    folders.push(("sound", sound.clone()));
    for (name, change) in [
        ("trigger", DROPPED_TRIGGER),
        ("forged", FORGED_ROW),
        ("index", DROPPED_INDEX),
        ("legacy", LEGACY_OPEN),
        ("marker", NEWER_MARKER),
        ("deletion", MISSING_DELETION),
        ("restoring", RESTORING),
    ] {
        let root = born(&top.join(name));
        spoil(&interpreter, &root, change);
        folders.push((name, root));
    }
    for (name, change) in [("v1", VERSION_ONE), ("garbage", NOT_A_DATABASE)] {
        let root = top.join(name).join("brain");
        spoil(&interpreter, &root, change);
        folders.push((name, root));
    }
    let backups = top.join("backups");
    let made = create_backup(&sound, &backups, BackupKind::LocalRecovery).unwrap();
    folders.push(("backup", made.path.clone()));
    folders.push(("backup-set", backups));
    folders.push(("empty", top.clone()));
    folders.push(("absent", top.join("nowhere").join("..").join("absent")));

    let mut differed = Vec::new();
    for (name, folder) in &folders {
        for (ours, theirs) in [
            (vec!["inspect", "--json"], vec!["inspect", "--json"]),
            (vec!["inspect"], vec!["inspect"]),
            (vec!["status"], vec!["status"]),
            (vec!["verify"], vec!["verify"]),
        ] {
            // Python's backup folders and non-Brains end `status` and `verify` in ways of
            // their own; `inspect` is what asks any folder.
            if matches!(ours[0], "status" | "verify")
                && matches!(*name, "backup" | "backup-set" | "garbage")
            {
                continue;
            }
            let mut args = vec!["-m", "mentis.brain"];
            args.extend(theirs);
            let python = said(&run_python(&interpreter, &args, folder));
            let output = native(&ours, folder);
            let mut rust = said(&output);
            let mut python = python;
            // Where Python names a command of its own that has a native equal.
            for (theirs, native) in [
                (
                    format!(
                        "Run `python -m mentis.migrate \\\"{}\\\" --plan`",
                        folder.display().to_string().replace('\\', "\\\\")
                    ),
                    format!(
                        "Run `mentis brain migrate --brain \\\"{}\\\"`",
                        folder.display().to_string().replace('\\', "\\\\")
                    ),
                ),
                (
                    format!(
                        "Run `python -m mentis.migrate \"{}\" --plan`",
                        folder.display()
                    ),
                    format!(
                        "Run `mentis brain migrate --brain \"{}\"`",
                        folder.display()
                    ),
                ),
                (
                    "`python -m mentis.brain restore <brain> --resume <quarantine id> [--reverse]`"
                        .into(),
                    "`mentis backup resume --brain <brain> --id <quarantine id> [--reverse]`"
                        .into(),
                ),
            ] {
                python.1 = python.1.replace(&theirs, &native);
            }
            if rust != python {
                differed.push(format!(
                    "{name} {ours:?}\n--- python {:?}\n{}\n--- rust {:?}\n{}\n{}",
                    python.0,
                    python.1,
                    rust.0,
                    std::mem::take(&mut rust.1),
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
        }
    }
    assert!(differed.is_empty(), "{}", differed.join("\n"));
    fs::remove_dir_all(top).unwrap();
}

#[test]
fn a_new_brain_is_checked_without_python() {
    let top = scratch("flow");
    let root = born(&top);
    for (args, shows) in [
        (&["status"][..], "\"writable\": true"),
        (&["verify"], "\"ok\": true"),
        (&["inspect"], "a Mentis Brain this release uses as it is"),
        (&["inspect", "--json"], "\"schema\": \"compatible\""),
    ] {
        let output = native(args, &root);
        let (code, text) = said(&output);
        assert_eq!(code, Some(0), "{args:?}: {text}");
        assert!(text.contains(shows), "{args:?}: {text}");
    }
    let absent = native(&["verify"], &top.join("absent"));
    assert_eq!(absent.status.code(), Some(2));
    assert!(!top.join("absent").exists(), "verify created a folder");
    fs::remove_dir_all(top).unwrap();
}
