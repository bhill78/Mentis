use mentis_install::{Configuration, Layout, Mode, PACKAGE_NAME, install, rollback, update};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn absolute(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("mentis-m7-{}-{name}", std::process::id()))
}

fn clean(path: &Path) {
    let _ = fs::remove_dir_all(path);
}

fn package(path: &Path) {
    package_as(path, "test", b"server");
}

fn package_as(path: &Path, version: &str, contents: &[u8]) {
    fs::create_dir_all(path.join("bin")).unwrap();
    fs::write(
        path.join("bin").join(if cfg!(windows) {
            "mentis-server.exe"
        } else {
            "mentis-server"
        }),
        contents,
    )
    .unwrap();
    let name = if cfg!(windows) {
        "bin/mentis-server.exe"
    } else {
        "bin/mentis-server"
    };
    let mut files: BTreeMap<&str, String> = BTreeMap::new();
    files.insert(
        name,
        Sha256::digest(contents)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    );
    fs::write(
        path.join(PACKAGE_NAME),
        serde_json::to_vec_pretty(&serde_json::json!({
            "format": 1, "version": version, "files": files
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn update_and_rollback_keep_every_release_and_never_touch_state() {
    let top = absolute("update-rollback");
    let first = top.join("first");
    let second = top.join("second");
    package_as(&first, "1.0.0", b"first server");
    package_as(&second, "2.0.0", b"second server");
    let layout = Layout::new(top.join("installed"), None, None, false).unwrap();
    let config = Configuration::new(Mode::Standalone, layout, None, 8760, None, None).unwrap();
    install(&first, &config).unwrap();
    let brain_marker = config.layout.data.join("brain/kept");
    fs::create_dir_all(brain_marker.parent().unwrap()).unwrap();
    fs::write(&brain_marker, b"brain").unwrap();
    let config_before = fs::read(config.layout.config_file()).unwrap();

    let changed = update(&second, &config).unwrap();
    assert_eq!(
        (
            changed.previous_version.as_str(),
            changed.current_version.as_str()
        ),
        ("1.0.0", "2.0.0")
    );
    assert_eq!(
        fs::read(
            config
                .layout
                .application
                .join("bin")
                .join(if cfg!(windows) {
                    "mentis-server.exe"
                } else {
                    "mentis-server"
                })
        )
        .unwrap(),
        b"second server"
    );
    assert!(changed.previous_application.is_dir());
    assert_eq!(fs::read(&brain_marker).unwrap(), b"brain");
    assert_eq!(
        fs::read(config.layout.config_file()).unwrap(),
        config_before
    );

    let reversed = rollback(&config).unwrap();
    assert_eq!(
        (
            reversed.previous_version.as_str(),
            reversed.current_version.as_str()
        ),
        ("2.0.0", "1.0.0")
    );
    assert_eq!(
        fs::read(
            config
                .layout
                .application
                .join("bin")
                .join(if cfg!(windows) {
                    "mentis-server.exe"
                } else {
                    "mentis-server"
                })
        )
        .unwrap(),
        b"first server"
    );
    assert!(reversed.previous_application.is_dir());
    assert_eq!(fs::read(&brain_marker).unwrap(), b"brain");
    clean(&top);
}

#[test]
fn a_damaged_update_changes_nothing() {
    let top = absolute("update-damaged");
    let first = top.join("first");
    let second = top.join("second");
    package_as(&first, "1", b"first");
    package_as(&second, "2", b"second");
    let layout = Layout::new(top.join("installed"), None, None, false).unwrap();
    let config = Configuration::new(Mode::Standalone, layout, None, 8760, None, None).unwrap();
    install(&first, &config).unwrap();
    fs::write(
        second.join("bin").join(if cfg!(windows) {
            "mentis-server.exe"
        } else {
            "mentis-server"
        }),
        b"damaged",
    )
    .unwrap();
    assert!(update(&second, &config).is_err());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(
            &fs::read(config.layout.application.join(PACKAGE_NAME)).unwrap()
        )
        .unwrap()["version"],
        "1"
    );
    assert!(!config.layout.root.join("releases").exists());
    clean(&top);
}

#[test]
fn the_four_simple_choices_are_configuration_not_service_assembly() {
    let root = absolute("modes");
    for mode in [Mode::Standalone, Mode::CentralServer] {
        let layout = Layout::new(root.join(format!("{mode:?}")), None, None, false).unwrap();
        let config = Configuration::new(mode, layout, None, 8760, None, None).unwrap();
        assert!(config.brain().is_some());
        assert!(config.node_file().is_none());
    }
    for mode in [Mode::ExecutionNode, Mode::Hybrid] {
        let layout = Layout::new(root.join(format!("{mode:?}")), None, None, false).unwrap();
        let config = Configuration::new(
            mode,
            layout,
            None,
            8760,
            None,
            Some("https://brain.example".into()),
        )
        .unwrap();
        assert!(config.brain().is_none());
        assert!(config.node_file().is_some());
    }
    clean(&root);
}

#[test]
fn portable_is_one_folder_with_three_separate_kinds_of_state() {
    let root = absolute("portable");
    let layout = Layout::new(root.clone(), None, None, true).unwrap();
    assert_eq!(layout.application, root.join("app"));
    assert_eq!(layout.configuration, root.join("config"));
    assert_eq!(layout.data, root.join("data"));
    assert!(Layout::new(root, Some(absolute("elsewhere")), None, true).is_err());
}

#[test]
fn an_install_verifies_every_byte_before_laying_out_anything() {
    let top = absolute("verify");
    let package_dir = top.join("package");
    let root = top.join("installed");
    package(&package_dir);
    fs::write(
        package_dir.join("bin").join(if cfg!(windows) {
            "mentis-server.exe"
        } else {
            "mentis-server"
        }),
        b"changed",
    )
    .unwrap();
    let layout = Layout::new(root.clone(), None, None, false).unwrap();
    let config = Configuration::new(Mode::Standalone, layout, None, 8760, None, None).unwrap();
    assert!(
        install(&package_dir, &config)
            .unwrap_err()
            .to_string()
            .contains("changed or damaged")
    );
    assert!(!root.exists());
    clean(&top);
}

#[test]
fn install_never_folds_configuration_or_brain_data_into_application_bytes() {
    let top = absolute("separate");
    let package_dir = top.join("package");
    package(&package_dir);
    let layout = Layout::new(
        top.join("program"),
        Some(top.join("settings")),
        Some(top.join("brains")),
        false,
    )
    .unwrap();
    let config = Configuration::new(Mode::Standalone, layout, None, 8760, None, None).unwrap();
    install(&package_dir, &config).unwrap();
    assert!(config.layout.application.join(PACKAGE_NAME).is_file());
    assert!(config.layout.config_file().is_file());
    assert!(config.layout.data.is_dir());
    assert!(!config.layout.application.join("config").exists());
    assert!(!config.layout.application.join("data").exists());
    assert_eq!(
        config.owner_credential(),
        top.join("settings/owner-auth.json")
    );
    clean(&top);
}

#[test]
fn a_package_cannot_escape_its_application_tree() {
    let top = absolute("escape");
    fs::create_dir_all(&top).unwrap();
    fs::write(
        top.join(PACKAGE_NAME),
        br#"{"format":1,"version":"x","files":{"../outside":"00"}}"#,
    )
    .unwrap();
    let layout = Layout::new(top.join("root"), None, None, false).unwrap();
    let config = Configuration::new(Mode::Standalone, layout, None, 8760, None, None).unwrap();
    assert!(
        install(&top, &config)
            .unwrap_err()
            .to_string()
            .contains("safe relative")
    );
    clean(&top);
}

#[test]
fn node_start_configuration_is_the_pairing_files_contract() {
    let root = absolute("node-contract");
    let layout = Layout::new(root, None, None, false).unwrap();
    let config = Configuration::new(
        Mode::ExecutionNode,
        layout,
        None,
        8760,
        None,
        Some("https://brain.example".into()),
    )
    .unwrap();
    assert_eq!(
        config.node_file().unwrap(),
        config.layout.configuration.join("node.json")
    );
    assert!(config.brain().is_none());
}
