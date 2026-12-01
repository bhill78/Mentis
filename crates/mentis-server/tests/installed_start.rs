//! The command `mentis start` composes for an installed application is one this server accepts.
//! The installer and the front live in different crates, and a front argument that became
//! required (`--workspace`) once left every installed server refusing to start.

use std::fs;
use std::path::PathBuf;

use mentis_install::{Configuration, Layout, Mode, prepare_start};
use mentis_server::front::Config;

fn installed(name: &str, mode: Mode, server: Option<&str>) -> (PathBuf, Configuration) {
    let top = std::env::temp_dir().join(format!(
        "mentis-installed-start-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&top);
    let layout = Layout::new(top.join("installed"), None, None, true).unwrap();
    let config =
        Configuration::new(mode, layout, None, 8760, None, server.map(str::to_owned)).unwrap();
    let bin = config.layout.application.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(
        bin.join(format!("mentis-server{}", std::env::consts::EXE_SUFFIX)),
        b"present",
    )
    .unwrap();
    config.write().unwrap();
    (top, config)
}

fn words(command: &std::process::Command) -> Vec<String> {
    command
        .get_args()
        .map(|word| word.to_str().unwrap().to_owned())
        .collect()
}

fn secret_in(command: &std::process::Command) -> Option<String> {
    command
        .get_envs()
        .find(|(name, _)| *name == "MENTIS_BOOT_SECRET")
        .and_then(|(_, value)| value)
        .map(|value| value.to_str().unwrap().to_owned())
}

#[test]
fn the_front_accepts_the_installed_start_command_and_its_workspace() {
    let (top, config) = installed("brain", Mode::Standalone, None);
    fs::create_dir_all(config.brain().unwrap()).unwrap();

    let launch = prepare_start(&config).unwrap();
    let secret = launch.secret.clone().unwrap();
    let front = Config::from_args(&words(&launch.command), secret_in(&launch.command))
        .unwrap_or_else(|why| panic!("the front refused the installed command: {why}"));

    assert_eq!(front.brain, config.brain().unwrap());
    assert_eq!(front.workspace, config.layout.data.join("workspace"));
    assert!(front.workspace.is_dir(), "start makes the workspace");
    assert!(
        !front.brain.starts_with(&front.workspace),
        "runs do not start in a directory holding the Brain"
    );
    assert_eq!(front.secret, secret);
    let _ = fs::remove_dir_all(top);
}

#[test]
fn a_configured_workspace_is_used_and_a_relative_one_is_refused() {
    let (top, mut config) = installed("configured", Mode::Standalone, None);
    fs::create_dir_all(config.brain().unwrap()).unwrap();
    config.workspace = Some(top.join("repositories"));
    config.write().unwrap();
    let read = Configuration::read(&config.layout.config_file()).unwrap();
    let launch = prepare_start(&read).unwrap();
    let front = Config::from_args(&words(&launch.command), secret_in(&launch.command))
        .unwrap_or_else(|why| panic!("the front refused the installed command: {why}"));
    assert_eq!(front.workspace, top.join("repositories"));

    config.workspace = Some(PathBuf::from("relative"));
    let refused = match prepare_start(&config) {
        Ok(_) => panic!("a relative workspace was taken"),
        Err(refused) => refused.0,
    };
    assert!(refused.contains("absolute"), "{refused}");
    let _ = fs::remove_dir_all(top);
}

#[test]
fn each_boot_has_its_own_random_secret() {
    let (top, config) = installed("secret", Mode::Standalone, None);
    fs::create_dir_all(config.brain().unwrap()).unwrap();
    let first = prepare_start(&config).unwrap().secret.unwrap();
    let second = prepare_start(&config).unwrap().secret.unwrap();
    assert_eq!(first.len(), 64);
    assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_ne!(first, second, "the secret is not derived from the process");
    let _ = fs::remove_dir_all(top);
}

#[test]
fn an_installation_with_a_runtime_starts_the_front_with_its_mars_and_native_dispatch() {
    // An operator's own command or dispatch setting would be what is composed, as it should be.
    if std::env::var_os("MENTIS_MARS_COMMAND").is_some()
        || std::env::var_os("MENTIS_DISPATCH").is_some()
    {
        return;
    }
    let (top, mut config) = installed("with runtime", Mode::Standalone, None);
    fs::create_dir_all(config.brain().unwrap()).unwrap();
    let runtime = top.join("agent runtime");
    let mars = runtime
        .join("bin")
        .join(format!("mars{}", std::env::consts::EXE_SUFFIX));
    fs::create_dir_all(mars.parent().unwrap()).unwrap();
    fs::write(&mars, b"present").unwrap();
    let envs = |config: &Configuration| {
        let launch = prepare_start(config).unwrap();
        let front = Config::from_args(&words(&launch.command), secret_in(&launch.command))
            .unwrap_or_else(|why| panic!("the front refused the installed command: {why}"));
        let dispatch = launch
            .command
            .get_envs()
            .find(|(name, _)| *name == "MENTIS_DISPATCH")
            .and_then(|(_, value)| value)
            .map(|value| value.to_str().unwrap().to_owned());
        (front.mars, dispatch)
    };

    let (command, dispatch) = envs(&config);
    assert!(!command.contains(&"stdio".to_owned()), "{command:?}");
    assert_eq!(dispatch, None, "no runtime: agent work answers unavailable");

    config.runtime = Some(runtime);
    let (command, dispatch) = envs(&config);
    assert_eq!(command, [mars.to_str().unwrap(), "stdio"]);
    assert_eq!(dispatch.as_deref(), Some("rust"));

    config.runtime = Some(PathBuf::from("relative"));
    let refused = match prepare_start(&config) {
        Ok(_) => panic!("a relative runtime directory was taken"),
        Err(refused) => refused.0,
    };
    assert!(refused.contains("absolute"), "{refused}");
    let _ = fs::remove_dir_all(top);
}

#[test]
fn an_installed_execution_node_declares_its_workspace() {
    let (top, config) = installed("node", Mode::ExecutionNode, Some("http://127.0.0.1:8760"));
    fs::write(
        config.node_file().unwrap(),
        br#"{"server":"http://127.0.0.1:8760"}"#,
    )
    .unwrap();
    let launch = prepare_start(&config).unwrap();
    assert!(launch.secret.is_none());
    let words = words(&launch.command);
    let at = words.iter().position(|word| word == "--workspace").unwrap();
    assert_eq!(PathBuf::from(&words[at + 1]), config.workspace());
    assert!(config.workspace().is_dir());
    let _ = fs::remove_dir_all(top);
}

#[test]
fn a_server_that_only_dispatches_to_nodes_takes_its_settings_from_the_installation() {
    // An operator's own settings would be what is composed, as they should be.
    if [
        "MENTIS_MARS_COMMAND",
        "MENTIS_DISPATCH",
        "MENTIS_NODE_LINKS",
    ]
    .iter()
    .any(|name| std::env::var_os(name).is_some())
    {
        return;
    }
    let (top, mut config) = installed("nodes only", Mode::CentralServer, None);
    fs::create_dir_all(config.brain().unwrap()).unwrap();
    let composed = |config: &Configuration| {
        let launch = prepare_start(config).unwrap();
        Config::from_args(&words(&launch.command), secret_in(&launch.command))
            .unwrap_or_else(|why| panic!("the front refused the installed command: {why}"));
        ["MENTIS_DISPATCH", "MENTIS_NODE_LINKS"].map(|variable| {
            launch
                .command
                .get_envs()
                .find(|(name, _)| *name == variable)
                .and_then(|(_, value)| value)
                .map(|value| value.to_str().unwrap().to_owned())
        })
    };
    assert_eq!(composed(&config), [None, None]);
    config.set_server(Some(true), Some(true)).unwrap();
    config.write().unwrap();
    let read = Configuration::read(&config.layout.config_file()).unwrap();
    assert_eq!(composed(&read), [Some("rust".into()), Some("1".into())]);
    let _ = fs::remove_dir_all(top);
}

/// Task Scheduler keeps nothing a task writes: what the real server says, and why a start was
/// refused, must be in the installation's own log.
#[cfg(windows)]
#[test]
fn an_installed_windows_service_keeps_its_start_up_notes_and_the_server_s_errors() {
    use mentis_install::service::{Kind, Service};

    let (top, mut config) = installed("service log", Mode::Standalone, None);
    fs::copy(
        env!("CARGO_BIN_EXE_mentis-server"),
        config.layout.application.join("bin/mentis-server.exe"),
    )
    .unwrap();
    config.runtime = Some(top.join("no runtime here"));
    config.service = Some(Service {
        kind: Kind::WindowsTask,
        name: "mentis-log-test".into(),
    });
    let logs = config.layout.data.join("logs");
    let held = |name: &str| fs::read_to_string(logs.join(name)).unwrap();

    // A start the launcher refuses.
    let refused = mentis_install::start(&config).unwrap_err();
    assert!(refused.0.contains("is missing"), "{refused}");
    let first = held("service.log");
    assert!(
        first.contains("mentis: starting the installation"),
        "{first}"
    );
    assert!(
        first.contains("the configured agent runtime has no"),
        "{first}"
    );
    assert!(first.contains(&refused.0), "{first}");

    // A start the server refuses, over a directory that is no Brain: its own words, in a new file.
    fs::create_dir_all(config.brain().unwrap()).unwrap();
    let status = mentis_install::start(&config).unwrap();
    assert!(!status.success(), "{status}");
    let second = held("service.log");
    assert!(
        second.contains("the configured agent runtime has no"),
        "{second}"
    );
    assert!(second.contains(" mentis-server: "), "{second}");
    assert!(second.contains("mentis: the server ended: "), "{second}");
    assert_eq!(held("service.1.log"), first);
    assert!(
        !config.layout.application.join("logs").exists()
            && !config.brain().unwrap().join("logs").exists()
    );

    // An installation with no service says it to its console alone.
    config.service = None;
    mentis_install::start(&config).unwrap();
    assert_eq!(held("service.log"), second);
    let _ = fs::remove_dir_all(top);
}
