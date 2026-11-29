//! The platform start/stop boundary used by the common installer and updater.
//!
//! Linux uses one user systemd unit. Windows uses one Task Scheduler task owned by the installing
//! user; it is the user-session equivalent of the Windows installer's Start/Stop shortcuts and
//! does not require an administrator or a service wrapper. Both run the same `mentis start`
//! command and the same topology configuration.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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
        Kind::WindowsTask => Command::new("schtasks.exe")
            .args([
                match asked {
                    Action::Start => "/Run",
                    Action::Stop => "/End",
                },
                "/TN",
                &format!(r"Mentis\{}", service.name),
            ])
            .status(),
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
    let task = format!(r"Mentis\{name}");
    let status = Command::new("schtasks.exe")
        .args([
            "/Create", "/TN", &task, "/SC", "ONLOGON", "/RL", "LIMITED", "/TR", &command, "/F",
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
}
