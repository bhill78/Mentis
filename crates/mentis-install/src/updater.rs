//! Checked, resumable update transaction around the offline activation primitive.

use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mentis_record::{
    BackupKind, Brain, BrainOpener, RecordReader, create_backup, migrate, schema_status, verify_backup,
};

use crate::service::{self, Action};
use crate::{Configuration, Package, Refused, rollback, update};

const JOURNAL: &str = "update-journal.json";

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Step {
    Prepared,
    Stopped,
    BackedUp,
    Migrated,
    Activated,
    Started,
    Healthy,
    RolledBack,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Journal {
    format: u32,
    id: String,
    package: PathBuf,
    target_version: String,
    backup: PathBuf,
    step: Step,
    migrations: Vec<String>,
    outcome: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateOutcome {
    pub id: String,
    pub version: String,
    pub backup: PathBuf,
    pub migrations: Vec<String>,
}

pub trait Control {
    fn stop(&self) -> Result<(), Refused>;
    fn start(&self) -> Result<(), Refused>;
    fn healthy(&self) -> Result<(), Refused>;
}

pub struct Platform<'a>(pub &'a Configuration);

impl Control for Platform<'_> {
    fn stop(&self) -> Result<(), Refused> {
        service::action(self.0, Action::Stop)
    }
    fn start(&self) -> Result<(), Refused> {
        service::action(self.0, Action::Start)
    }
    fn healthy(&self) -> Result<(), Refused> {
        wait_healthy(self.0)
    }
}

pub fn managed_update(package: &Path, config: &Configuration) -> Result<UpdateOutcome, Refused> {
    managed_update_with(package, config, &Platform(config))
}

pub fn managed_update_with(
    package: &Path,
    config: &Configuration,
    control: &dyn Control,
) -> Result<UpdateOutcome, Refused> {
    let _lock = UpdateLock::take(config)?;
    let brain = config
        .brain()
        .ok_or_else(|| Refused("an execution-node topology has no Brain to update".into()))?;
    let path = config.layout.configuration.join(JOURNAL);
    let mut journal = if path.exists() {
        read_journal(&path)?
    } else {
        let package = package
            .canonicalize()
            .map_err(|e| Refused(format!("cannot resolve package {}: {e}", package.display())))?;
        let manifest = Package::read(&package)?;
        manifest.verify(&package)?;
        let id = format!("update-{}-{}", seconds()?, std::process::id());
        let corpus_id = Brain::open(&brain)
            .map_err(|why| Refused(format!("cannot read the Brain before update: {why}")))?
            .corpus_id()
            .to_owned();
        // A Brain whose schema needs attention is not upgraded (Python's installer: nothing is
        // repaired by installing). Said before anything is stopped.
        let schema = schema_status(&brain)
            .map_err(|why| Refused(format!("cannot read the Brain before update: {why}")))?;
        if let Some(why) = schema.needs_attention(&brain.display().to_string()) {
            return Err(Refused(format!("the update is refused and nothing was stopped: {why}")));
        }
        let backup = brain
            .parent()
            .ok_or_else(|| Refused("the Brain has no data parent".into()))?
            .join("backups")
            .join(corpus_id)
            .join(format!("{id}-before-{}", safe(&manifest.version)));
        let made = Journal {
            format: 1,
            id,
            package,
            target_version: manifest.version,
            backup,
            step: Step::Prepared,
            migrations: Vec::new(),
            outcome: None,
        };
        write_journal(&path, &made)?;
        made
    };
    if journal.format != 1 {
        return Err(Refused(format!(
            "update journal format {} is not supported",
            journal.format
        )));
    }

    if journal.step <= Step::Prepared {
        control.stop()?;
        journal.step = Step::Stopped;
        write_journal(&path, &journal)?;
    }
    if journal.step <= Step::Stopped {
        let partial = partial_of(&journal.backup);
        if partial.exists() && !journal.backup.exists() {
            let retained = partial.with_file_name(format!(
                "{}.interrupted-{}",
                partial.file_name().unwrap().to_string_lossy(),
                seconds()?
            ));
            fs::rename(&partial, &retained).map_err(|e| {
                Refused(format!(
                    "cannot retain interrupted backup {}: {e}",
                    partial.display()
                ))
            })?;
        }
        if !journal.backup.exists() {
            create_backup(&brain, &journal.backup, BackupKind::LocalRecovery).map_err(|e| {
                Refused(format!(
                    "backup failed; the service remains stopped and nothing was switched: {e}"
                ))
            })?;
        }
        let checked = verify_backup(&journal.backup, Some(&brain))
            .map_err(|e| Refused(format!("backup verification failed: {e}")))?;
        if !checked.usable
            || !checked.intact
            || !checked.problems.is_empty()
            || !checked.live_store_problems.is_empty()
        {
            return Err(Refused(format!(
                "backup {} is not usable: {:?} {:?}",
                journal.backup.display(),
                checked.problems,
                checked.live_store_problems
            )));
        }
        journal.step = Step::BackedUp;
        write_journal(&path, &journal)?;
    } else if journal.step >= Step::BackedUp {
        let checked = verify_backup(&journal.backup, Some(&brain))
            .map_err(|e| Refused(format!("the update's backup is no longer usable: {e}")))?;
        if !checked.usable || !checked.intact {
            return Err(Refused(
                "the update's recorded backup is no longer usable".into(),
            ));
        }
    }
    if journal.step <= Step::BackedUp {
        let changed = migrate(&brain).map_err(|e| Refused(e.to_string()))?;
        journal.migrations = changed.applied;
        journal.step = Step::Migrated;
        write_journal(&path, &journal)?;
    }
    if journal.step <= Step::Migrated {
        let current = Package::read(&config.layout.application)?;
        if current.version != journal.target_version {
            update(&journal.package, config)?;
        }
        journal.step = Step::Activated;
        write_journal(&path, &journal)?;
    }
    if journal.step <= Step::Activated {
        control.start()?;
        journal.step = Step::Started;
        write_journal(&path, &journal)?;
    }
    if journal.step <= Step::Started {
        if let Err(why) = control.healthy() {
            if journal.migrations.is_empty() {
                let _ = control.stop();
                rollback(config)?;
                control.start()?;
                control.healthy()?;
                journal.step = Step::RolledBack;
                journal.outcome = Some(format!(
                    "{} was unhealthy ({why}); the verified previous release is serving again",
                    journal.target_version
                ));
                archive(config, &path, &journal)?;
                return Err(Refused(journal.outcome.clone().unwrap()));
            }
            let _ = control.stop();
            return Err(Refused(format!(
                "{} is not healthy ({why}) and the update migrated the Brain; the service is stopped and both releases and backup {} are retained, so automatic rollback was refused",
                journal.target_version,
                journal.backup.display()
            )));
        }
        journal.step = Step::Healthy;
        journal.outcome = Some("healthy".into());
        write_journal(&path, &journal)?;
    }
    archive(config, &path, &journal)?;
    Ok(UpdateOutcome {
        id: journal.id,
        version: journal.target_version,
        backup: journal.backup,
        migrations: journal.migrations,
    })
}

fn archive(config: &Configuration, journal_path: &Path, journal: &Journal) -> Result<(), Refused> {
    let dir = config.layout.configuration.join("updates");
    fs::create_dir_all(&dir).map_err(|e| Refused(format!("cannot create update history: {e}")))?;
    let target = dir.join(format!("{}.json", journal.id));
    fs::rename(journal_path, &target)
        .map_err(|e| Refused(format!("cannot finish update journal: {e}")))
}

fn read_journal(path: &Path) -> Result<Journal, Refused> {
    serde_json::from_slice(
        &fs::read(path).map_err(|e| Refused(format!("cannot read {}: {e}", path.display())))?,
    )
    .map_err(|e| Refused(format!("update journal {} is invalid: {e}", path.display())))
}

fn write_journal(path: &Path, journal: &Journal) -> Result<(), Refused> {
    let bytes = serde_json::to_vec_pretty(journal)
        .map_err(|e| Refused(format!("cannot encode update journal: {e}")))?;
    let temporary = path.with_extension(format!("journal-{}.tmp", std::process::id()));
    fs::write(&temporary, bytes)
        .map_err(|e| Refused(format!("cannot write update journal: {e}")))?;
    fs::rename(&temporary, path).map_err(|e| Refused(format!("cannot place update journal: {e}")))
}

fn wait_healthy(config: &Configuration) -> Result<(), Refused> {
    let host = match config.host.as_str() {
        "0.0.0.0" => "127.0.0.1",
        "::" | "[::]" => "::1",
        other => other,
    };
    let ip: IpAddr = host
        .parse()
        .map_err(|_| Refused(format!("health check needs an IP host, not {host:?}")))?;
    let address = SocketAddr::new(ip, config.port);
    let mut last = String::new();
    for _ in 0..60 {
        match pulse(address) {
            Ok(()) => return Ok(()),
            Err(why) => last = why,
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Err(Refused(format!(
        "health check did not answer within 60 seconds: {last}"
    )))
}

fn pulse(address: SocketAddr) -> Result<(), String> {
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(1)).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;
    stream.write_all(b"GET /api/pulse HTTP/1.1\r\nHost: localhost\r\nX-Mentis-Client: 1\r\nConnection: close\r\n\r\n").map_err(|e| e.to_string())?;
    let mut bytes = [0; 32];
    let count = stream.read(&mut bytes).map_err(|e| e.to_string())?;
    if bytes[..count].starts_with(b"HTTP/1.") {
        Ok(())
    } else {
        Err("not an HTTP response".into())
    }
}

fn seconds() -> Result<u64, Refused> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|e| Refused(e.to_string()))
}
fn safe(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn partial_of(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".partial");
    dest.with_file_name(name)
}

struct UpdateLock {
    _file: File,
}

impl UpdateLock {
    fn take(config: &Configuration) -> Result<Self, Refused> {
        let path = config.layout.configuration.join("update.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| Refused(format!("cannot open update lock {}: {e}", path.display())))?;
        lock(&file).map_err(|e| {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                Refused("another update or rollback is running".into())
            } else {
                Refused(format!("cannot take update lock {}: {e}", path.display()))
            }
        })?;
        Ok(Self { _file: file })
    }
}

#[cfg(unix)]
fn lock(file: &File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if matches!(error.raw_os_error(), Some(libc::EWOULDBLOCK | libc::EACCES)) {
        Err(std::io::ErrorKind::WouldBlock.into())
    } else {
        Err(error)
    }
}

#[cfg(windows)]
fn lock(file: &File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, ERROR_LOCK_VIOLATION, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;
    let mut at: OVERLAPPED = unsafe { std::mem::zeroed() };
    let taken = unsafe {
        LockFileEx(
            file.as_raw_handle() as HANDLE,
            LOCKFILE_FAIL_IMMEDIATELY | LOCKFILE_EXCLUSIVE_LOCK,
            0,
            1,
            0,
            &mut at,
        )
    };
    if taken != 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if matches!(error.raw_os_error(), Some(code) if code == ERROR_LOCK_VIOLATION as i32 || code == ERROR_IO_PENDING as i32)
    {
        Err(std::io::ErrorKind::WouldBlock.into())
    } else {
        Err(error)
    }
}
