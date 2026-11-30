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
