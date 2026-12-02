use mentis_install::updater::{Control, managed_update_with};
use mentis_install::{Configuration, Layout, Mode, PACKAGE_NAME, Refused, install};
use mentis_record::Brain;
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn root(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("mentis-m7-updater-{}-{name}", std::process::id()))
}
fn clean(path: &Path) {
    let _ = fs::remove_dir_all(path);
}

fn package(path: &Path, version: &str, bytes: &[u8]) {
    fs::create_dir_all(path.join("bin")).unwrap();
    let file = if cfg!(windows) {
        "bin/mentis-server.exe"
    } else {
        "bin/mentis-server"
    };
    fs::write(path.join(file), bytes).unwrap();
    let mut files = BTreeMap::new();
    files.insert(
        file,
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
    );
    fs::write(
        path.join(PACKAGE_NAME),
        serde_json::to_vec_pretty(&serde_json::json!({"format":1,"version":version,"files":files}))
            .unwrap(),
    )
    .unwrap();
}

struct Mock {
    events: RefCell<Vec<&'static str>>,
    fail_stop_once: Cell<bool>,
    health_failures: Cell<u8>,
}
impl Control for Mock {
    fn stop(&self) -> Result<(), Refused> {
        self.events.borrow_mut().push("stop");
        if self.fail_stop_once.replace(false) {
            Err(Refused("injected stop".into()))
        } else {
            Ok(())
        }
    }
    fn start(&self) -> Result<(), Refused> {
        self.events.borrow_mut().push("start");
        Ok(())
    }
    fn healthy(&self) -> Result<(), Refused> {
        self.events.borrow_mut().push("health");
        let left = self.health_failures.get();
        if left > 0 {
            self.health_failures.set(left - 1);
            Err(Refused("injected unhealthy".into()))
        } else {
            Ok(())
        }
    }
}

fn fixture(name: &str) -> (PathBuf, PathBuf, Configuration) {
    let top = root(name);
    clean(&top);
    let one = top.join("one");
    let two = top.join("two");
    package(&one, "1", b"one");
    package(&two, "2", b"two");
    let config = Configuration::new(
        Mode::Standalone,
        Layout::new(top.join("installed"), None, None, false).unwrap(),
        None,
        18760,
        None,
        None,
    )
    .unwrap();
    install(&one, &config).unwrap();
    Brain::create(&config.brain().unwrap()).unwrap();
    (top, two, config)
}

#[test]
fn managed_update_stops_backs_up_activates_starts_and_checks_health() {
    let (top, two, config) = fixture("success");
    let mock = Mock {
        events: RefCell::new(Vec::new()),
        fail_stop_once: Cell::new(false),
        health_failures: Cell::new(0),
    };
    let outcome = managed_update_with(&two, &config, &mock).unwrap();
    assert_eq!(outcome.version, "2");
    assert!(outcome.backup.join("BACKUP.json").is_file());
    assert!(
        outcome
            .backup
            .starts_with(config.layout.data.join("backups")),
        "update recovery points belong beside Brain data: {}",
        outcome.backup.display()
    );
    assert_eq!(*mock.events.borrow(), ["stop", "start", "health"]);
    assert!(
        !config
            .layout
            .configuration
            .join("update-journal.json")
            .exists()
    );
    assert!(
        config
            .layout
            .configuration
            .join("updates")
            .join(format!("{}.json", outcome.id))
            .is_file()
    );
    clean(&top);
}

#[test]
fn an_interrupted_update_resumes_from_its_journal() {
    let (top, two, config) = fixture("resume");
    let first = Mock {
        events: RefCell::new(Vec::new()),
        fail_stop_once: Cell::new(true),
        health_failures: Cell::new(0),
    };
    assert!(
        managed_update_with(&two, &config, &first)
            .unwrap_err()
            .0
            .contains("injected stop")
    );
    assert!(
        config
            .layout
            .configuration
            .join("update-journal.json")
            .is_file()
    );
    let resumed = Mock {
        events: RefCell::new(Vec::new()),
        fail_stop_once: Cell::new(false),
        health_failures: Cell::new(0),
    };
    assert_eq!(
        managed_update_with(&two, &config, &resumed)
            .unwrap()
            .version,
        "2"
    );
    assert_eq!(*resumed.events.borrow(), ["stop", "start", "health"]);
    clean(&top);
}

#[test]
fn unhealthy_without_a_migration_switches_back_to_the_verified_reader() {
    let (top, two, config) = fixture("rollback");
    let mock = Mock {
        events: RefCell::new(Vec::new()),
        fail_stop_once: Cell::new(false),
        health_failures: Cell::new(1),
    };
    let error = managed_update_with(&two, &config, &mock).unwrap_err();
    assert!(error.0.contains("verified previous release"));
    let current: serde_json::Value =
        serde_json::from_slice(&fs::read(config.layout.application.join(PACKAGE_NAME)).unwrap())
            .unwrap();
    assert_eq!(current["version"], "1");
    assert_eq!(
        *mock.events.borrow(),
        ["stop", "start", "health", "stop", "start", "health"]
    );
    clean(&top);
}

/// A Brain whose schema needs attention is not upgraded: refused before anything is stopped.
#[test]
fn a_brain_that_needs_attention_is_refused_before_anything_stops() {
    let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        eprintln!("skipped: MENTIS_PARITY_PYTHON is not set");
        return;
    };
    let (top, two, config) = fixture("attention");
    let done = std::process::Command::new(python)
        .arg("-I")
        .arg("-c")
        .arg(
            "import sys, sqlite3, glob, os\n\
             (db,) = glob.glob(os.path.join(sys.argv[1], '*.db'))\n\
             c = sqlite3.connect(db, isolation_level=None)\n\
             c.execute('DROP TRIGGER entry_no_delete'); c.close()",
        )
        .arg(config.brain().unwrap())
        .output()
        .unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    let mock = Mock {
        events: RefCell::new(Vec::new()),
        fail_stop_once: Cell::new(false),
        health_failures: Cell::new(0),
    };
    let refused = managed_update_with(&two, &config, &mock).unwrap_err();
    assert!(
        refused.0.contains("NEEDS ATTENTION")
            && refused.0.contains("append-only triggers missing: entry_no_delete"),
        "{}",
        refused.0
    );
    assert!(mock.events.borrow().is_empty());
    assert!(
        !config
            .layout
            .configuration
            .join("update-journal.json")
            .exists()
    );
    clean(&top);
}
