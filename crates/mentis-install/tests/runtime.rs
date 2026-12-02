//! The runtime an installation starts with, as `mentis start` (and so an installed service)
//! resolves it: its own MARS where there is one, unavailable where there is none, and the
//! operator's environment above both.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use mentis_install::runtime::{AgentRuntime, CORE_WRITES, resolve, server_settings};
use mentis_install::{Configuration, Layout, Mode};

fn installed(name: &str) -> (PathBuf, Configuration) {
    let top = std::env::temp_dir().join(format!("mentis-runtime-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&top);
    let layout = Layout::new(top.join("installed"), None, None, true).unwrap();
    let config = Configuration::new(Mode::Standalone, layout, None, 8760, None, None).unwrap();
    (top, config)
}

fn mars_in(directory: &Path) -> PathBuf {
    let mars = directory
        .join("bin")
        .join(format!("mars{}", std::env::consts::EXE_SUFFIX));
    fs::create_dir_all(mars.parent().unwrap()).unwrap();
    fs::write(&mars, b"present").unwrap();
    mars
}

fn declares(directory: &Path, name: &str, text: &str) {
    fs::create_dir_all(directory.join("etc")).unwrap();
    fs::write(directory.join("etc").join(name), text).unwrap();
}

/// The runtime under the operator's environment `set`, and what was said about it.
fn resolved(config: &Configuration, set: &[(&str, &str)]) -> (AgentRuntime, Vec<String>) {
    let said = RefCell::new(Vec::new());
    let runtime = resolve(
        config,
        |name| {
            set.iter()
                .find(|(held, _)| *held == name)
                .map(|(_, value)| (*value).to_owned())
        },
        |words| said.borrow_mut().push(words),
    );
    (runtime, said.into_inner())
}

fn unavailable(runtime: &AgentRuntime) {
    let command = if cfg!(windows) {
        "cmd.exe /d /c exit 127"
    } else {
        "/bin/false"
    };
    assert_eq!(runtime.command, command);
    assert_eq!(
        runtime.environment,
        BTreeMap::new(),
        "no native dispatch without a runtime"
    );
}

#[test]
fn an_installation_without_a_runtime_starts_unavailable_and_says_so_only_if_one_was_named() {
    let (top, mut config) = installed("absent");
    let (runtime, said) = resolved(&config, &[]);
    unavailable(&runtime);
    assert!(said.is_empty(), "{said:?}");

    config.runtime = Some(top.join("not-there"));
    let (runtime, said) = resolved(&config, &[]);
    unavailable(&runtime);
    assert!(
        said.len() == 1 && said[0].contains("unavailable"),
        "{said:?}"
    );
    let _ = fs::remove_dir_all(top);
}

#[test]
fn a_mars_beside_the_installation_is_run_with_native_dispatch_and_its_own_data() {
    let (top, config) = installed("beside");
    let mars = mars_in(&config.layout.root.join("runtime"));
    let (runtime, said) = resolved(&config, &[]);
    assert_eq!(runtime.command, format!("\"{}\" stdio", mars.display()));
    assert_eq!(runtime.environment["MENTIS_DISPATCH"], "rust");
    assert_eq!(
        PathBuf::from(&runtime.environment["MARS_DATA_DIR"]),
        config.layout.data.join("mars")
    );
    assert_eq!(runtime.environment.len(), 2);
    assert!(said.is_empty(), "{said:?}");
    let _ = fs::remove_dir_all(top);
}

#[test]
fn a_runtime_package_s_declarations_are_used_and_the_operator_s_environment_wins() {
    let (top, mut config) = installed("declared");
    let package = top.join("mentis runtime");
    mars_in(&package);
    declares(
        &package,
        "runtime.env",
        "# as the offline package writes it\nMENTIS_DISPATCH=rust\nMENTIS_MARS_COMMAND=\"/opt/r/bin/mars stdio\"\nMARS_BACKENDS_FILE=\"/opt/r/etc/backends.json\"\nMENTIS_OWNER_AUTH_FILE=/tmp/theirs\nPATH=/tmp\n",
    );
    declares(
        &package,
        "local-model.env",
        "MARS_LOCAL_PYTHON=/opt/r/python/bin/python3.12\r\nOLLAMA_HOST=127.0.0.1:11434\r\n",
    );
    config.runtime = Some(package);
    config.write().unwrap();
    // A service reads the same configuration a `service install --runtime` wrote.
    let config = Configuration::read(&config.layout.config_file()).unwrap();

    let (runtime, said) = resolved(&config, &[]);
    assert_eq!(runtime.command, "/opt/r/bin/mars stdio");
    let names: Vec<&str> = runtime.environment.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "MARS_BACKENDS_FILE",
            "MARS_DATA_DIR",
            "MARS_LOCAL_PYTHON",
            "MENTIS_DISPATCH",
            "OLLAMA_HOST"
        ]
    );
    assert_eq!(
        runtime.environment["MARS_BACKENDS_FILE"],
        "/opt/r/etc/backends.json"
    );
    assert_eq!(
        runtime.environment["MARS_LOCAL_PYTHON"],
        "/opt/r/python/bin/python3.12"
    );
    assert!(
        said.len() == 2 && said[0].contains("MENTIS_OWNER_AUTH_FILE") && said[1].contains("PATH"),
        "a package sets only the runtime's own variables: {said:?}"
    );

    // What the operator set is left to the process to inherit.
    let (runtime, _) = resolved(
        &config,
        &[
            ("OLLAMA_HOST", "127.0.0.1:1"),
            ("MARS_DATA_DIR", "/theirs"),
            ("MENTIS_DISPATCH", "rust"),
        ],
    );
    let names: Vec<&str> = runtime.environment.keys().map(String::as_str).collect();
    assert_eq!(names, ["MARS_BACKENDS_FILE", "MARS_LOCAL_PYTHON"]);

    // The operator's own command is the whole runtime: nothing of the package is read.
    let (runtime, said) = resolved(&config, &[("MENTIS_MARS_COMMAND", "their mars stdio")]);
    assert_eq!(runtime.command, "their mars stdio");
    assert!(
        runtime.environment.is_empty() && said.is_empty(),
        "{said:?}"
    );
    let _ = fs::remove_dir_all(top);
}

#[test]
fn a_declaration_that_cannot_be_read_leaves_the_runtime_unavailable() {
    let (top, config) = installed("unreadable");
    let runtime_at = config.layout.root.join("runtime");
    mars_in(&runtime_at);
    // A directory where the file should be: it exists and no read of it succeeds.
    fs::create_dir_all(runtime_at.join("etc").join("runtime.env")).unwrap();
    let (runtime, said) = resolved(&config, &[]);
    unavailable(&runtime);
    assert!(
        said.len() == 1 && said[0].contains("runtime.env"),
        "{said:?}"
    );
    let _ = fs::remove_dir_all(top);
}

#[test]
fn a_configuration_without_a_runtime_setting_reads_as_it_did() {
    let (top, config) = installed("older");
    config.write().unwrap();
    let text = fs::read_to_string(config.layout.config_file()).unwrap();
    assert!(!text.contains("\"runtime\""), "{text}");
    assert_eq!(
        Configuration::read(&config.layout.config_file())
            .unwrap()
            .runtime_directory(),
        config.layout.root.join("runtime")
    );
    let _ = fs::remove_dir_all(top);
}

/// The server settings under the operator's environment `set`.
fn settings(config: &Configuration, set: &[(&str, &str)]) -> Vec<(String, String)> {
    server_settings(config, |name| {
        set.iter()
            .find(|(held, _)| *held == name)
            .map(|(_, value)| (*value).to_owned())
    })
    .into_iter()
    .collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

#[test]
fn a_brain_configuration_enables_the_self_contained_core_writes() {
    let (top, config) = installed("no settings");
    assert_eq!(
        settings(&config, &[]),
        pairs(&[("MENTIS_RUST_WRITES", CORE_WRITES)])
    );
    config.write().unwrap();
    let written = fs::read_to_string(config.layout.config_file()).unwrap();
    assert!(!written.contains("native_dispatch"), "{written}");
    assert!(!written.contains("node_links"), "{written}");
    assert_eq!(
        Configuration::read(&config.layout.config_file()).unwrap(),
        config
    );
    let _ = fs::remove_dir_all(top);
}

#[test]
fn named_server_settings_are_kept_and_the_operator_s_environment_wins() {
    let (top, mut config) = installed("settings");
    config.set_server(Some(true), None).unwrap();
    assert_eq!(
        settings(&config, &[]),
        pairs(&[
            ("MENTIS_DISPATCH", "rust"),
            ("MENTIS_RUST_WRITES", CORE_WRITES),
        ])
    );
    config.set_server(None, Some(true)).unwrap();
    config.write().unwrap();
    let mut read = Configuration::read(&config.layout.config_file()).unwrap();
    let both = pairs(&[
        ("MENTIS_DISPATCH", "rust"),
        ("MENTIS_NODE_LINKS", "1"),
        ("MENTIS_RUST_WRITES", CORE_WRITES),
    ]);
    assert_eq!(settings(&read, &[]), both);
    // A blank variable is not a setting.
    assert_eq!(settings(&read, &[("MENTIS_NODE_LINKS", " ")]), both);
    assert_eq!(
        settings(&read, &[("MENTIS_NODE_LINKS", "0")]),
        pairs(&[
            ("MENTIS_DISPATCH", "rust"),
            ("MENTIS_RUST_WRITES", CORE_WRITES),
        ])
    );
    assert_eq!(
        settings(
            &read,
            &[("MENTIS_DISPATCH", "rust"), ("MENTIS_NODE_LINKS", "on")]
        ),
        pairs(&[("MENTIS_RUST_WRITES", CORE_WRITES)])
    );
    // Unnamed leaves the optional settings as they are; off removes them, while a Brain still
    // receives its self-contained core writes.
    read.set_server(None, None).unwrap();
    assert_eq!(settings(&read, &[]), both);
    read.set_server(Some(false), Some(false)).unwrap();
    assert_eq!(
        settings(&read, &[]),
        pairs(&[("MENTIS_RUST_WRITES", CORE_WRITES)])
    );
    let _ = fs::remove_dir_all(top);
}

#[test]
fn a_topology_with_no_server_takes_no_server_setting() {
    let (top, standalone) = installed("node settings");
    let mut node = Configuration::new(
        Mode::ExecutionNode,
        standalone.layout.clone(),
        None,
        8760,
        None,
        Some("http://127.0.0.1:8760".into()),
    )
    .unwrap();
    for (dispatch, links) in [(Some(true), None), (None, Some(true))] {
        let refused = node.set_server(dispatch, links).unwrap_err();
        assert!(refused.0.contains("runs no server"), "{refused}");
    }
    node.set_server(Some(false), None).unwrap();
    assert!(!node.native_dispatch && !node.node_links);
    let _ = fs::remove_dir_all(top);
}
