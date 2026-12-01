//! `mentis service stop` on an installation without a Brain: it ends the packaged process and
//! what that process started, and succeeds once they have ended.
#![cfg(windows)]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use mentis_install::service::{self, Action, Kind, Service};
use mentis_install::{Configuration, Layout, Mode};

#[test]
fn a_node_s_stop_ends_its_processes_and_forgets_them() {
    let top = std::env::temp_dir().join(format!("mentis-service-stop-{}", std::process::id()));
    let _ = fs::remove_dir_all(&top);
    let layout = Layout::new(top.join("installed"), None, None, true).unwrap();
    let mut config = Configuration::new(
        Mode::ExecutionNode,
        layout,
        None,
        8760,
        None,
        Some("http://127.0.0.1:8760".into()),
    )
    .unwrap();
    config.service = Some(Service {
        kind: Kind::WindowsTask,
        name: "mentis-stop-test".into(),
    });
    fs::create_dir_all(&config.layout.configuration).unwrap();

    // The packaged process, as `mentis start` publishes it, with a process of its own.
    let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32")
        .join("cmd.exe");
    let mut node = Command::new(&cmd)
        .args(["/d", "/c", "ping.exe", "-n", "60", "127.0.0.1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let state = config.layout.configuration.join("service-runtime.json");
    let published = serde_json::json!({"format": 1, "pid": node.id(), "executable": cmd});
    fs::write(&state, serde_json::to_vec(&published).unwrap()).unwrap();
    // Its output ends when the last process holding it has: `ping` too.
    let mut said = node.stdout.take().unwrap();
    let reader = thread::spawn(move || std::io::copy(&mut said, &mut std::io::sink()));
    thread::sleep(Duration::from_secs(2));
    assert!(!reader.is_finished());

    service::action(&config, Action::Stop).unwrap();

    assert!(node.try_wait().unwrap().is_some());
    assert!(!state.exists());
    for _ in 0..100 {
        if reader.is_finished() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert!(reader.is_finished(), "what it started is still running");
    // Nothing recorded as running: stopping again says so by succeeding.
    service::action(&config, Action::Stop).unwrap();
    fs::remove_dir_all(&top).unwrap();
}
