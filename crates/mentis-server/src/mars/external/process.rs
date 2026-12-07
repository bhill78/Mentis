//! Query a referenced PID only. Never enumerate, read command lines/environment, or signal.
//! The reference stays local; reports contain only the resulting state.
use super::types::ProcessState;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "platform", rename_all = "snake_case", deny_unknown_fields)]
pub enum Identity {
    Windows {
        created_filetime: u64,
    },
    Linux {
        boot_id: String,
        pid_namespace: u64,
        start_ticks: u64,
    },
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub pid: u32,
    pub identity: Option<Identity>,
}

/// Missing start identity must never establish liveness, even if that PID exists.
pub fn observe(reference: &Reference) -> ProcessState {
    if reference.pid == 0 || reference.pid > i32::MAX as u32 || reference.identity.is_none() {
        return ProcessState::Unavailable;
    }
    #[cfg(windows)]
    if !matches!(reference.identity, Some(Identity::Windows { .. })) {
        return ProcessState::Unsupported;
    }
    #[cfg(target_os = "linux")]
    if !matches!(reference.identity, Some(Identity::Linux { .. })) {
        return ProcessState::Unsupported;
    }
    match identity(reference.pid) {
        Ok((actual, running)) if Some(&actual) == reference.identity.as_ref() => {
            if running {
                ProcessState::Running
            } else {
                ProcessState::Exited
            }
        }
        Ok(_) => ProcessState::Mismatch,
        Err(state) => state,
    }
}

#[cfg(windows)]
pub fn identity(pid: u32) -> Result<(Identity, bool), ProcessState> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, FILETIME},
        System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
        },
    };
    if pid == 0 || pid > i32::MAX as u32 {
        return Err(ProcessState::Unavailable);
    }
    // SYNCHRONIZE permits a zero-time wait, without mistaking an exit code of 259 for running.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | 0x0010_0000, 0, pid) };
    if handle.is_null() {
        return Err(
            if std::io::Error::last_os_error().raw_os_error() == Some(5) {
                ProcessState::Denied
            } else {
                ProcessState::Unavailable
            },
        );
    }
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    let ok =
        unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) } != 0;
    let wait = unsafe { WaitForSingleObject(handle, 0) };
    unsafe { CloseHandle(handle) };
    if !ok || !matches!(wait, 0 | 258) {
        return Err(ProcessState::Unavailable);
    }
    Ok((
        Identity::Windows {
            created_filetime: ((created.dwHighDateTime as u64) << 32)
                | created.dwLowDateTime as u64,
        },
        wait == 258,
    ))
}

/// Parse only state and start ticks. `comm` can itself contain spaces and parentheses.
pub fn linux_stat(bytes: &[u8], pid: u32) -> Option<(u64, bool)> {
    if bytes.len() > 4096 {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let (prefix, _) = text.split_once(" (")?;
    if prefix.parse::<u32>().ok()? != pid {
        return None;
    }
    let after = text.rsplit_once(") ")?.1;
    let fields: Vec<_> = after.split_ascii_whitespace().take(21).collect();
    let state = *fields.first()?;
    if !matches!(
        state,
        "R" | "S" | "D" | "Z" | "T" | "t" | "X" | "x" | "K" | "W" | "P" | "I"
    ) {
        return None;
    }
    Some((
        fields.get(19)?.parse().ok()?,
        !matches!(state, "Z" | "X" | "x"),
    ))
}

#[cfg(target_os = "linux")]
pub fn identity(pid: u32) -> Result<(Identity, bool), ProcessState> {
    use std::{io::Read, os::unix::fs::MetadataExt};
    if pid == 0 || pid > i32::MAX as u32 {
        return Err(ProcessState::Unavailable);
    }
    let read = |path: &str, most: u64| -> Result<Vec<u8>, ProcessState> {
        let file = std::fs::File::open(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                ProcessState::Denied
            } else {
                ProcessState::Unavailable
            }
        })?;
        let mut bytes = Vec::new();
        file.take(most + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ProcessState::Unavailable)?;
        if bytes.len() as u64 > most {
            return Err(ProcessState::Unavailable);
        }
        Ok(bytes)
    };
    let stat_path = format!("/proc/{pid}/stat");
    let ns_path = format!("/proc/{pid}/ns/pid");
    let ns_before = std::fs::metadata(&ns_path)
        .map_err(|_| ProcessState::Unavailable)?
        .ino();
    let (start_ticks, running) =
        linux_stat(&read(&stat_path, 4096)?, pid).ok_or(ProcessState::Unavailable)?;
    let boot = read("/proc/sys/kernel/random/boot_id", 64)?;
    let boot_id = std::str::from_utf8(&boot)
        .map_err(|_| ProcessState::Unavailable)?
        .trim()
        .to_owned();
    if boot_id.len() != 36 || !boot_id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return Err(ProcessState::Unavailable);
    }
    // Recheck after namespace/boot reads, so a concurrent exit/PID reuse cannot mix identities.
    let again = linux_stat(&read(&stat_path, 4096)?, pid).ok_or(ProcessState::Unavailable)?;
    let ns_after = std::fs::metadata(&ns_path)
        .map_err(|_| ProcessState::Unavailable)?
        .ino();
    if again.0 != start_ticks || ns_before != ns_after {
        return Err(ProcessState::Mismatch);
    }
    Ok((
        Identity::Linux {
            boot_id,
            pid_namespace: ns_after,
            start_ticks,
        },
        running && again.1,
    ))
}
#[cfg(not(any(windows, target_os = "linux")))]
pub fn identity(_: u32) -> Result<(Identity, bool), ProcessState> {
    Err(ProcessState::Unsupported)
}
