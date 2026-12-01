//! The platform start/stop boundary used by the common installer and updater.
//!
//! Linux uses one user systemd unit. Windows uses one Task Scheduler task owned by the installing
//! user; it is the user-session equivalent of the Windows installer's Start/Stop shortcuts and
//! does not require an administrator or a service wrapper. Both run the same `mentis start`
//! command and the same topology configuration.

use serde::{Deserialize, Serialize};
use std::fs;
#[cfg(windows)]
use std::fs::OpenOptions;
#[cfg(windows)]
use std::io::{Read, Write};
#[cfg(windows)]
use std::net::TcpStream;
#[cfg(windows)]
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(windows)]
use std::process::ExitStatus;
#[cfg(windows)]
use std::process::Stdio;
#[cfg(windows)]
use std::time::{Duration, Instant};
#[cfg(windows)]
use std::{ffi::OsString, thread};

#[cfg(windows)]
use crate::logs;
use crate::{Configuration, Refused};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    SystemdUser,
    WindowsTask,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Service {
    pub kind: Kind,
    pub name: String,
}

/// How long an ended process's last words are waited for.
#[cfg(windows)]
pub(crate) const LAST_WORDS: Duration = Duration::from_secs(5);

#[cfg(windows)]
#[derive(Debug, Deserialize, Serialize)]
struct RuntimeState {
    format: u32,
    pid: u32,
    executable: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    boot_secret: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Start,
    Stop,
}

pub fn install(
    config_path: &Path,
    config: &mut Configuration,
    name: Option<&str>,
) -> Result<Service, Refused> {
    let name = safe_name(name.unwrap_or(&format!("mentis-{}", config.port)))?;
    let service = if cfg!(windows) {
        install_windows(config_path, &name)?
    } else if cfg!(target_os = "linux") {
        install_linux(config_path, &name)?
    } else {
        return Err(Refused(
            "service installation is verified on Windows and Linux; macOS remains unverified"
                .into(),
        ));
    };
    config.service = Some(service.clone());
    config.write()?;
    Ok(service)
}

pub fn action(config: &Configuration, asked: Action) -> Result<(), Refused> {
    let service = config
        .service
        .as_ref()
        .ok_or_else(|| Refused("no service is installed for this configuration".into()))?;
    let status = match service.kind {
        Kind::SystemdUser => Command::new("systemctl")
            .args([
                "--user",
                match asked {
                    Action::Start => "start",
                    Action::Stop => "stop",
                },
                &format!("{}.service", service.name),
            ])
            .status(),
        Kind::WindowsTask => {
            if asked == Action::Stop {
                return stop_windows(config);
            }
            Command::new("schtasks.exe")
                .args(["/Run", "/TN", &windows_task_name(&service.name)])
                .status()
        }
    }
    .map_err(|e| Refused(format!("cannot ask the platform service manager: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(Refused(format!(
            "the platform service manager refused {} for {}",
            match asked {
                Action::Start => "start",
                Action::Stop => "stop",
            },
            service.name
        )))
    }
}

/// The log process of this start: an installed Windows service's, whose task keeps no output.
/// Linux keeps its unit's output in the journal. A start that would be refused because the
/// installation is already running leaves the running start's log alone, and a log that cannot be
/// kept is said and never stops the start.
#[cfg(windows)]
pub(crate) fn keeper(
    config: &Configuration,
    secrets: impl FnOnce() -> Vec<String>,
) -> Option<logs::Keeper> {
    let windows = config
        .service
        .as_ref()
        .is_some_and(|service| service.kind == Kind::WindowsTask);
    if !windows || already_running(&runtime_state_path(config)) {
        return None;
    }
    let directory = logs::directory(&config.layout.data);
    let started = std::env::current_exe()
        .and_then(|program| logs::Keeper::start(&program, &directory, &secrets()));
    match started {
        Ok(mut keeper) => {
            keeper.say(&format!(
                "starting the installation at {}",
                config.layout.root.display()
            ));
            Some(keeper)
        }
        Err(error) => {
            eprintln!(
                "mentis: cannot keep a log in {} ({error}): starting without one",
                directory.display()
            );
            None
        }
    }
}

/// Runs the packaged process while publishing exactly enough state for a later per-user Windows
/// `service stop` to address that process and, for a Brain server, its authenticated drain route.
/// With a log keeper, what the process says is piped to it.
#[cfg(windows)]
pub fn run_windows(
    command: &mut Command,
    config: &Configuration,
    boot_secret: Option<&str>,
    keeper: Option<&mut logs::Keeper>,
) -> Result<ExitStatus, Refused> {
    let state_path = runtime_state_path(config);
    clear_stale_state(&state_path)?;
    let executable = PathBuf::from(command.get_program());
    let reserved = RuntimeState {
        format: 1,
        pid: 0,
        executable: executable.clone(),
        boot_secret: boot_secret.map(str::to_owned),
    };
    let mut state_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&state_path)
        .map_err(|e| Refused(format!("cannot reserve {}: {e}", state_path.display())))?;
    serde_json::to_writer(&mut state_file, &reserved)
        .map_err(|e| Refused(format!("cannot write {}: {e}", state_path.display())))?;
    state_file
        .flush()
        .map_err(|e| Refused(format!("cannot flush {}: {e}", state_path.display())))?;

    if let Some(keeper) = &keeper {
        // A pipe that cannot be shared leaves the process its console.
        if let Ok((output, errors)) = keeper.output() {
            command.stdout(output).stderr(errors);
        }
    }
    let spawned = command.spawn();
    // The command held its own writers of the pipe, which would keep it open.
    command.stdout(Stdio::inherit()).stderr(Stdio::inherit());
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_file(&state_path);
            return Err(Refused(format!(
                "cannot start {}: {error}",
                executable.display()
            )));
        }
    };
    let running = RuntimeState {
        format: 1,
        pid: child.id(),
        executable,
        boot_secret: boot_secret.map(str::to_owned),
    };
    if let Err(error) = fs::write(&state_path, serde_json::to_vec(&running).unwrap()) {
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_file(&state_path);
        return Err(Refused(format!(
            "cannot publish {}: {error}",
            state_path.display()
        )));
    }
    let result = child.wait().map_err(|e| {
        Refused(format!(
            "cannot wait for {}: {e}",
            running.executable.display()
        ))
    });
    if let (Some(keeper), Ok(status)) = (keeper, &result) {
        keeper.say(&format!("the server ended: {status}"));
    }
    if read_runtime_state(&state_path).is_ok_and(|state| state.pid == running.pid) {
        let _ = fs::remove_file(&state_path);
    }
    result
}

#[cfg(windows)]
fn stop_windows(config: &Configuration) -> Result<(), Refused> {
    let state_path = runtime_state_path(config);
    let mut state = match read_runtime_state(&state_path) {
        Ok(state) => state,
        Err(_) if !state_path.exists() => return Ok(()),
        Err(error) => return Err(error),
    };
    // A stop may meet the very short interval between reserving the state file and spawning.
    for _ in 0..20 {
        if state.pid != 0 {
            break;
        }
        thread::sleep(Duration::from_millis(50));
        state = read_runtime_state(&state_path)?;
    }
    if state.pid == 0 {
        return Err(Refused(
            "the Windows launcher has not published its process yet".into(),
        ));
    }
    if !process_matches(state.pid, &state.executable) {
        fs::remove_file(&state_path)
            .map_err(|e| Refused(format!("cannot remove stale {}: {e}", state_path.display())))?;
        return Ok(());
    }

    if config.mode.has_brain() {
        let secret = state
            .boot_secret
            .as_deref()
            .ok_or_else(|| Refused(format!("{} has no stop credential", state_path.display())))?;
        ask_front_to_stop(config.port, secret)?;
    } else {
        stop_tree(state.pid)?;
    }
    let until = Instant::now() + Duration::from_secs(100);
    while process_matches(state.pid, &state.executable) && Instant::now() < until {
        thread::sleep(Duration::from_millis(100));
    }
    if process_matches(state.pid, &state.executable) {
        return Err(Refused(format!(
            "packaged process {} did not stop within 100 seconds",
            state.pid
        )));
    }
    if state_path.exists() {
        let _ = fs::remove_file(state_path);
    }
    Ok(())
}

#[cfg(not(windows))]
fn stop_windows(_config: &Configuration) -> Result<(), Refused> {
    Err(Refused(
        "a Windows Task Scheduler service cannot be controlled on this platform".into(),
    ))
}

#[cfg(windows)]
fn runtime_state_path(config: &Configuration) -> PathBuf {
    config.layout.configuration.join("service-runtime.json")
}

#[cfg(windows)]
fn read_runtime_state(path: &Path) -> Result<RuntimeState, Refused> {
    serde_json::from_slice(
        &fs::read(path).map_err(|e| Refused(format!("cannot read {}: {e}", path.display())))?,
    )
    .map_err(|e| {
        Refused(format!(
            "{} is not valid runtime state: {e}",
            path.display()
        ))
    })
}

#[cfg(windows)]
fn already_running(path: &Path) -> bool {
    read_runtime_state(path)
        .is_ok_and(|state| state.pid != 0 && process_matches(state.pid, &state.executable))
}

#[cfg(windows)]
fn clear_stale_state(path: &Path) -> Result<(), Refused> {
    if !path.exists() {
        return Ok(());
    }
    let state = read_runtime_state(path)?;
    if state.pid != 0 && process_matches(state.pid, &state.executable) {
        return Err(Refused(format!(
            "packaged process {} is already running",
            state.pid
        )));
    }
    fs::remove_file(path)
        .map_err(|e| Refused(format!("cannot remove stale {}: {e}", path.display())))
}

#[cfg(windows)]
fn ask_front_to_stop(port: u16, secret: &str) -> Result<(), Refused> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| {
        Refused(format!(
            "cannot reach the packaged front on port {port}: {e}"
        ))
    })?;
    stream
        .set_read_timeout(Some(Duration::from_secs(100)))
        .map_err(|e| Refused(format!("cannot bound the stop response: {e}")))?;
    stream
        .write_all(
            format!(
                "POST /private/stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Mentis-Boot-Secret: {secret}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .map_err(|e| Refused(format!("cannot ask the packaged front to stop: {e}")))?;
    let mut response = [0u8; 512];
    let read = stream
        .read(&mut response)
        .map_err(|e| Refused(format!("cannot read the packaged front's stop answer: {e}")))?;
    let line = String::from_utf8_lossy(&response[..read]);
    let status = line
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|word| word.parse::<u16>().ok());
    if status.is_some_and(|status| (200..300).contains(&status)) {
        Ok(())
    } else {
        Err(Refused(format!(
            "the packaged front refused its authenticated stop: {}",
            line.lines().next().unwrap_or("no HTTP answer")
        )))
    }
}

#[cfg(windows)]
fn process_matches(pid: u32, expected: &Path) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };

    // SAFETY: the handle requests query-only access and is closed exactly once below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return false;
    }
    let mut buffer = vec![0u16; 32_768];
    let mut length = buffer.len() as u32;
    // SAFETY: `buffer` is writable for `length` UTF-16 units and the process handle is open.
    let read = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            buffer.as_mut_ptr(),
            &mut length,
        )
    };
    // SAFETY: `process` was opened above and has not been closed yet.
    unsafe { CloseHandle(process) };
    if read == 0 {
        return false;
    }
    let actual = PathBuf::from(OsString::from_wide(&buffer[..length as usize]));
    match (actual.canonicalize(), expected.canonicalize()) {
        (Ok(actual), Ok(expected)) => actual == expected,
        _ => actual
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&expected.as_os_str().to_string_lossy()),
    }
}

#[cfg(windows)]
fn stop_tree(pid: u32) -> Result<(), Refused> {
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let status = Command::new(Path::new(&system).join("System32/taskkill.exe"))
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| Refused(format!("cannot stop packaged node process {pid}: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(Refused(format!(
            "Windows refused to stop packaged node process {pid}"
        )))
    }
}

fn install_linux(config_path: &Path, name: &str) -> Result<Service, Refused> {
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
        Refused("HOME is not set; cannot locate the user systemd directory".into())
    })?;
    let units = home.join(".config/systemd/user");
    fs::create_dir_all(&units)
        .map_err(|e| Refused(format!("cannot create {}: {e}", units.display())))?;
    let executable = current_mentis()?;
    let unit = linux_unit(&executable, config_path);
    let path = units.join(format!("{name}.service"));
    atomic_write(&path, unit.as_bytes())?;
    let status = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status()
        .map_err(|e| Refused(format!("cannot reload user systemd: {e}")))?;
    if !status.success() {
        return Err(Refused("user systemd refused daemon-reload".into()));
    }
    let status = Command::new("systemctl")
        .args(["--user", "enable", &format!("{name}.service")])
        .status()
        .map_err(|e| Refused(format!("cannot enable {name}: {e}")))?;
    if !status.success() {
        return Err(Refused(format!("user systemd refused to enable {name}")));
    }
    Ok(Service {
        kind: Kind::SystemdUser,
        name: name.into(),
    })
}

fn install_windows(config_path: &Path, name: &str) -> Result<Service, Refused> {
    let executable = current_mentis()?;
    let command = format!(
        "\"{}\" start --config \"{}\"",
        executable.display(),
        config_path.display()
    );
    let task = windows_task_name(name);
    let status = Command::new("schtasks.exe")
        .args([
            // Standard Windows users may create and explicitly run a limited one-shot task. An
            // ONLOGON trigger requires administrator rights on supported Windows releases, which
            // would violate the per-user installer contract. Midnight is deliberately in the past:
            // the task is an inert launch entry until `mentis service start` asks it to run.
            "/Create", "/TN", &task, "/SC", "ONCE", "/ST", "00:00", "/RL", "LIMITED", "/TR",
            &command, "/F",
        ])
        .status()
        .map_err(|e| Refused(format!("cannot create scheduled task {task}: {e}")))?;
    if !status.success() {
        return Err(Refused(format!("Task Scheduler refused to create {task}")));
    }
    Ok(Service {
        kind: Kind::WindowsTask,
        name: name.into(),
    })
}

fn windows_task_name(name: &str) -> String {
    // A non-elevated user may create a limited task in Task Scheduler's root, but cannot create
    // the `Mentis` task folder. The service name is already namespaced (`mentis-<port>` by
    // default) and restricted to a command-safe alphabet, so keeping it at the root preserves the
    // per-user, no-administrator installation contract.
    name.to_owned()
}

fn current_mentis() -> Result<PathBuf, Refused> {
    std::env::current_exe()
        .map_err(|e| Refused(format!("cannot locate the mentis executable: {e}")))
}

fn safe_name(name: &str) -> Result<String, Refused> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Refused(
            "service name uses only letters, digits, '-' and '_'".into(),
        ));
    }
    Ok(name.to_owned())
}

fn linux_unit(executable: &Path, config: &Path) -> String {
    format!(
        "[Unit]\nDescription=Mentis ({})\nStartLimitIntervalSec=600\nStartLimitBurst=5\n\n[Service]\nType=simple\nExecStart={} start --config {}\nKillMode=mixed\nTimeoutStartSec=300\nTimeoutStopSec=100\nRestart=no\nLimitNOFILE=65536\nUMask=0077\nNoNewPrivileges=yes\n\n[Install]\nWantedBy=default.target\n",
        config.display(),
        systemd_word(executable),
        systemd_word(config)
    )
}

fn systemd_word(path: &Path) -> String {
    path.to_string_lossy()
        .replace('%', "%%")
        .replace(' ', "\\x20")
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), Refused> {
    let temporary = path.with_extension(format!("service-{}.tmp", std::process::id()));
    fs::write(&temporary, bytes)
        .map_err(|e| Refused(format!("cannot write {}: {e}", temporary.display())))?;
    fs::rename(&temporary, path)
        .map_err(|e| Refused(format!("cannot place {}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_runs_the_common_launcher_and_never_restarts_by_itself() {
        let unit = linux_unit(
            Path::new("/opt/Mentis app/bin/mentis"),
            Path::new("/home/me/Mentis config/mentis.json"),
        );
        assert!(unit.contains("ExecStart=/opt/Mentis\\x20app/bin/mentis start --config /home/me/Mentis\\x20config/mentis.json"));
        assert!(unit.contains("Restart=no"));
        assert!(unit.contains("KillMode=mixed"));
    }

    #[test]
    fn service_names_are_not_commands_or_paths() {
        assert_eq!(safe_name("mentis-main").unwrap(), "mentis-main");
        for bad in ["", "../main", "main.service", "main & whoami", "two words"] {
            assert!(safe_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn windows_tasks_need_no_privileged_scheduler_folder() {
        assert_eq!(windows_task_name("mentis-main"), "mentis-main");
        assert!(!windows_task_name("mentis-main").contains(['\\', '/']));
    }
}
