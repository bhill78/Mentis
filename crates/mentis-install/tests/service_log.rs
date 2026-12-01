//! Task Scheduler keeps nothing a task writes. `mentis start`, run as an installed Windows
//! service runs it, must leave what it and its server say in the installation's own log. The
//! server here is a stand-in that only complains: the application itself, which refuses the
//! server's arguments.
#![cfg(windows)]

use std::fs;
use std::process::{Command, Output};

use mentis_install::service::{Kind, Service};
use mentis_install::{Configuration, Layout, Mode};

const MENTIS: &str = env!("CARGO_BIN_EXE_mentis");

fn start(config: &Configuration) -> Output {
    config.write().unwrap();
    Command::new(MENTIS)
        .arg("start")
        .arg("--config")
        .arg(config.layout.config_file())
        .env("MENTIS_TEST_SECRET", "a-secret-of-the-operator")
        .env_remove("MENTIS_MARS_COMMAND")
        .output()
        .unwrap()
}

#[test]
fn an_installed_windows_service_keeps_its_start_up_notes_and_the_server_s_errors() {
    let top = std::env::temp_dir().join(format!("mentis-service-log-{}", std::process::id()));
    let _ = fs::remove_dir_all(&top);
    let layout = Layout::new(top.join("installed"), None, None, true).unwrap();
    let mut config = Configuration::new(Mode::Standalone, layout, None, 8760, None, None).unwrap();
    let bin = config.layout.application.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::copy(MENTIS, bin.join("mentis-server.exe")).unwrap();
    // A runtime directory named for what the operator's secret must not show.
    config.runtime = Some(top.join("no a-secret-of-the-operator here"));
    config.service = Some(Service {
        kind: Kind::WindowsTask,
        name: "mentis-log-test".into(),
    });
    let logs = config.layout.data.join("logs");
    let held = |name: &str| fs::read_to_string(logs.join(name)).unwrap();

    // A start the launcher refuses.
    let refused = start(&config);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let first = held("service.log");
    assert!(
        first.contains("mentis: starting the installation"),
        "{first}"
    );
    assert!(
        first.contains("the configured agent runtime has no"),
        "{first}"
    );
    assert!(first.contains("no [redacted] here"), "{first}");
    assert!(!first.contains("a-secret-of-the-operator"), "{first}");
    assert!(first.contains("is missing; create or attach it"), "{first}");

    // A start whose server ends complaining: its own words, in a new file.
    fs::create_dir_all(config.brain().unwrap()).unwrap();
    let ended = start(&config);
    assert_eq!(ended.status.code(), Some(2), "{ended:?}");
    let second = held("service.log");
    assert!(
        second.contains("the configured agent runtime has no"),
        "{second}"
    );
    assert!(second.contains("mentis: unknown command"), "{second}");
    assert!(
        second.contains("mentis: the server ended: exit code: 2"),
        "{second}"
    );
    assert_eq!(held("service.1.log"), first);
    assert!(
        String::from_utf8_lossy(&ended.stderr).contains("unknown command"),
        "a start by hand still shows it: {ended:?}"
    );
    assert!(
        !config.layout.application.join("logs").exists()
            && !config.brain().unwrap().join("logs").exists()
    );

    // An installation with no service says it to its console alone.
    config.service = None;
    let unlogged = start(&config);
    assert_eq!(unlogged.status.code(), Some(2), "{unlogged:?}");
    assert_eq!(held("service.log"), second);
    let _ = fs::remove_dir_all(top);
}
