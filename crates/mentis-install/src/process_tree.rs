//! Ending the packaged node process and everything it started, on Windows.
//!
//! `taskkill /T` answers failure when a descendant is already ending, so its answer says nothing
//! about what is left. Here the tree is followed process by process and the stop is judged by what
//! is true afterwards: every process of it has ended, or the ones still running are named.
//!
//! A process is known by its pid and the moment Windows created it. A handle held on it keeps its
//! pid from being given to another process, so what names that pid as its parent, and is younger
//! than it, was started by it. Nothing else is ever ended.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::time::{Duration, Instant};
use std::{io, slice, thread};

use windows_sys::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SystemProcessInformation,
};
use windows_sys::Win32::Foundation::{FILETIME, STATUS_INFO_LENGTH_MISMATCH, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;

use crate::Refused;

/// A process as Windows lists it.
#[derive(Clone, Debug)]
struct Listed {
    pid: u32,
    parent: u32,
    /// When it was created, as a FILETIME.
    created: u64,
    name: String,
}

impl Listed {
    fn same(&self, other: &Listed) -> bool {
        self.pid == other.pid && self.created == other.created
    }
}

/// One process of the tree being stopped.
struct Member {
    process: Listed,
    /// Held for as long as the stop lasts. `None` where Windows gave none: the process is then
    /// known only from the list.
    handle: Option<OwnedHandle>,
    /// What Windows last said instead of ending it.
    refusal: Option<io::Error>,
}

impl Member {
    fn open(process: Listed) -> Member {
        let watch = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        let mut refusal = None;
        let mut handle = None;
        for access in [watch | PROCESS_TERMINATE, watch] {
            // SAFETY: opens a process by its pid; a handle returned is owned below.
            let raw = unsafe { OpenProcess(access, 0, process.pid) };
            if raw.is_null() {
                refusal.get_or_insert_with(io::Error::last_os_error);
                continue;
            }
            // SAFETY: opened just above, and owned nowhere else.
            let opened = unsafe { OwnedHandle::from_raw_handle(raw.cast()) };
            // The pid may already be somebody else's.
            if created(&opened) == Some(process.created) {
                handle = Some(opened);
            }
            break;
        }
        Member {
            process,
            handle,
            refusal,
        }
    }

    fn running(&self, listed: &[Listed]) -> bool {
        match &self.handle {
            // SAFETY: a handle this member owns, asked without waiting.
            Some(handle) => unsafe {
                WaitForSingleObject(handle.as_raw_handle().cast(), 0) != WAIT_OBJECT_0
            },
            None => listed.iter().any(|other| other.same(&self.process)),
        }
    }

    fn end(&mut self) {
        let Some(handle) = &self.handle else {
            return;
        };
        // SAFETY: a handle this member owns. One opened without the right is refused.
        if unsafe { TerminateProcess(handle.as_raw_handle().cast(), 1) } == 0 {
            self.refusal = Some(io::Error::last_os_error());
        }
    }
}

fn created(handle: &OwnedHandle) -> Option<u64> {
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: an open handle, and four FILETIMEs of this frame.
    let read = unsafe {
        GetProcessTimes(
            handle.as_raw_handle().cast(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    (read != 0)
        .then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// Every process of this machine, each with its parent's pid and its creation time, from one list.
/// The list gives those for processes that may not be opened, too.
fn processes() -> io::Result<Vec<Listed>> {
    // u64 words: the entries hold 8-byte fields.
    let mut buffer = vec![0u64; 64 * 1024];
    let mut attempts = 0;
    let written = loop {
        let size = (buffer.len() * 8) as u32;
        let mut needed = 0u32;
        // SAFETY: `buffer` is writable for `size` bytes.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buffer.as_mut_ptr().cast(),
                size,
                &mut needed,
            )
        };
        if status >= 0 {
            break needed as usize;
        }
        attempts += 1;
        if status != STATUS_INFO_LENGTH_MISMATCH || attempts > 8 {
            return Err(io::Error::other(format!(
                "NtQuerySystemInformation: {status:#x}"
            )));
        }
        // Room for the processes that start before it is asked again.
        let words = (needed.max(size) as usize + 64 * 1024).div_ceil(8);
        buffer.resize(words, 0);
    };
    let base = buffer.as_ptr().cast::<u8>();
    let mut listed = Vec::new();
    let mut at = 0usize;
    while at + size_of::<SYSTEM_PROCESS_INFORMATION>() <= written.min(buffer.len() * 8) {
        // SAFETY: Windows wrote an entry at this aligned offset, inside the buffer.
        let entry = unsafe { &*base.add(at).cast::<SYSTEM_PROCESS_INFORMATION>() };
        let name = if entry.ImageName.Buffer.is_null() {
            String::new()
        } else {
            // SAFETY: the name Windows wrote into the same buffer, `Length` bytes of it.
            String::from_utf16_lossy(unsafe {
                slice::from_raw_parts(
                    entry.ImageName.Buffer,
                    usize::from(entry.ImageName.Length / 2),
                )
            })
        };
        // `CreateTime` is the eight bytes at offset 32 of the entry, inside `Reserved1`.
        let mut time = [0u8; 8];
        time.copy_from_slice(&entry.Reserved1[24..32]);
        listed.push(Listed {
            pid: entry.UniqueProcessId as usize as u32,
            // `InheritedFromUniqueProcessId`, the parent's pid.
            parent: entry.Reserved2 as usize as u32,
            created: u64::from_le_bytes(time),
            name,
        });
        // A process with no thread left has ended, whoever still holds it open.
        if entry.NumberOfThreads == 0 {
            listed.pop();
        }
        if entry.NextEntryOffset == 0 {
            break;
        }
        at += entry.NextEntryOffset as usize;
    }
    Ok(listed)
}

/// Whether `parent` started `child`, both read against the list `child` is in. `pinned` says a
/// handle holds the parent's pid; without one the parent must be in that same list, or the pid may
/// have been somebody else's when the child was started.
fn started(parent: &Listed, pinned: bool, child: &Listed, listed: &[Listed]) -> bool {
    child.parent == parent.pid
        && child.pid != parent.pid
        // Older than its parent: started by an earlier holder of that pid.
        && child.created >= parent.created
        && (pinned || listed.iter().any(|other| other.same(parent)))
}

/// Adds what the tree's processes have started, except this process, which is doing the stopping.
fn grow(tree: &mut Vec<Member>, listed: &[Listed]) -> usize {
    let before = tree.len();
    loop {
        let new: Vec<Listed> = listed
            .iter()
            .filter(|child| {
                child.pid != std::process::id()
                    && !tree.iter().any(|member| member.process.same(child))
                    && tree.iter().any(|member| {
                        started(&member.process, member.handle.is_some(), child, listed)
                    })
            })
            .cloned()
            .collect();
        if new.is_empty() {
            return tree.len() - before;
        }
        // Parents join, and are ended, before what they started.
        tree.extend(new.into_iter().map(Member::open));
    }
}

/// Ends the process `pid`, still running `executable`, and every process of its tree, and answers
/// once all of them have ended. A process still running after `bound` is a refusal that names it.
pub(crate) fn stop(pid: u32, executable: &Path, bound: Duration) -> Result<(), Refused> {
    let unreadable =
        |error: io::Error| Refused(format!("cannot read Windows' list of processes: {error}"));
    let until = Instant::now() + bound;
    let listed = processes().map_err(unreadable)?;
    let Some(root) = listed.into_iter().find(|process| process.pid == pid) else {
        return Ok(());
    };
    let root = Member::open(root);
    // Asked while the handle holds the pid, so the answer is about that process.
    if !crate::service::process_matches(pid, executable) {
        return Ok(());
    }
    let mut tree = vec![root];
    loop {
        // Asked before the list is read: whatever an ended process had started is then in it.
        let ended = tree
            .iter()
            .all(|member| member.handle.is_none() || !member.running(&[]));
        let listed = processes().map_err(unreadable)?;
        let new = grow(&mut tree, &listed);
        let mut running: Vec<&mut Member> = tree
            .iter_mut()
            .filter(|member| member.running(&listed))
            .collect();
        if ended && new == 0 && running.is_empty() {
            return Ok(());
        }
        if Instant::now() >= until {
            let left: Vec<String> = running
                .iter()
                .map(|member| {
                    let why = member.refusal.as_ref().map_or_else(String::new, |error| {
                        format!(", Windows would not end it: {error}")
                    });
                    format!(
                        "process {} ({}{why})",
                        member.process.pid, member.process.name
                    )
                })
                .collect();
            return Err(Refused(format!(
                "the packaged node did not stop within {} seconds; still running: {}",
                bound.as_secs(),
                if left.is_empty() {
                    "processes it is still starting".to_owned()
                } else {
                    left.join("; ")
                }
            )));
        }
        for member in &mut running {
            member.end();
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};

    use super::*;

    const WRITE_DAC: u32 = 0x0004_0000;

    fn system(program: &str) -> PathBuf {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join(program)
    }

    fn quiet(program: &str, arguments: &[&str]) -> Child {
        Command::new(system(program))
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    /// `cmd` running `cmd` running `ping`, which would go on for a minute. Answers the outer
    /// `cmd`, and the other two as listed.
    fn three_deep() -> (Child, Listed, Listed) {
        let mut root = quiet(
            "cmd.exe",
            &[
                "/d",
                "/c",
                "cmd.exe",
                "/d",
                "/c",
                "ping.exe",
                "-n",
                "60",
                "127.0.0.1",
            ],
        );
        let until = Instant::now() + Duration::from_secs(30);
        let mut found = None;
        while found.is_none() && Instant::now() < until {
            thread::sleep(Duration::from_millis(50));
            let listed = processes().unwrap();
            let child = |parent: u32, name: &str| {
                listed
                    .iter()
                    .find(|one| one.parent == parent && one.name.eq_ignore_ascii_case(name))
                    .cloned()
            };
            found = child(root.id(), "cmd.exe")
                .and_then(|inner| child(inner.pid, "ping.exe").map(|ping| (inner, ping)));
        }
        let Some((inner, ping)) = found else {
            let _ = root.kill();
            let _ = root.wait();
            panic!("the tree did not start");
        };
        (root, inner, ping)
    }

    /// Holds a process, to ask after it and to end it whatever it comes to allow.
    fn hold(process: &Listed) -> OwnedHandle {
        let access = PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | WRITE_DAC;
        // SAFETY: opens a process by its pid; the handle is owned below.
        let raw = unsafe { OpenProcess(access, 0, process.pid) };
        assert!(!raw.is_null(), "{}", io::Error::last_os_error());
        // SAFETY: opened just above, and owned nowhere else.
        unsafe { OwnedHandle::from_raw_handle(raw.cast()) }
    }

    fn ended(handle: &OwnedHandle, within_ms: u32) -> bool {
        // SAFETY: a handle this test owns.
        unsafe { WaitForSingleObject(handle.as_raw_handle().cast(), within_ms) == WAIT_OBJECT_0 }
    }

    /// From here on the process may be watched and asked about, and not ended.
    fn forbid_ending(handle: &OwnedHandle) {
        // Everyone: SYNCHRONIZE and PROCESS_QUERY_LIMITED_INFORMATION, nothing else.
        let text: Vec<u16> = "D:P(A;;0x101000;;;WD)\0".encode_utf16().collect();
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: a terminated string, and a local for the descriptor Windows allocates.
        let made = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(made, 0, "{}", io::Error::last_os_error());
        // SAFETY: a handle opened with WRITE_DAC, and the descriptor made above, freed once.
        unsafe {
            let set = SetKernelObjectSecurity(
                handle.as_raw_handle().cast(),
                DACL_SECURITY_INFORMATION,
                descriptor,
            );
            assert_ne!(set, 0, "{}", io::Error::last_os_error());
            LocalFree(descriptor);
        }
    }

    #[test]
    fn the_list_dates_a_process_as_windows_does() {
        let own = std::process::id();
        let listed = processes().unwrap();
        let this = listed.iter().find(|one| one.pid == own).unwrap().clone();
        assert!(this.name.to_ascii_lowercase().ends_with(".exe"), "{this:?}");
        assert!(this.parent != 0, "{this:?}");
        // Held only where the handle's creation time is the listed one.
        let member = Member::open(this);
        assert!(member.handle.is_some(), "{:?}", member.refusal);
        assert!(member.running(&listed));
    }

    #[test]
    fn only_what_a_process_started_is_its_tree() {
        let one = |pid, parent, created| Listed {
            pid,
            parent,
            created,
            name: String::new(),
        };
        let parent = one(10, 1, 100);
        let child = one(11, 10, 150);
        let listed = [parent.clone(), child.clone()];
        assert!(started(&parent, true, &child, &listed));
        assert!(started(&parent, false, &child, &listed));
        // Older than the process that now has its parent's pid.
        assert!(!started(&parent, true, &one(12, 10, 99), &listed));
        // Somebody else's.
        assert!(!started(&parent, true, &one(13, 9, 150), &listed));
        // The parent is neither held nor listed: its pid may be another process's by now.
        let later = [one(10, 1, 120), child.clone()];
        assert!(!started(&parent, false, &child, &later));
        assert!(started(&parent, true, &child, &later));
    }

    #[test]
    fn a_tree_is_ended_whole_and_nothing_beside_it() {
        let mut beside = quiet("ping.exe", &["-n", "60", "127.0.0.1"]);
        let (mut root, inner, ping) = three_deep();
        let held = [hold(&inner), hold(&ping)];

        stop(root.id(), &system("cmd.exe"), Duration::from_secs(30)).unwrap();

        assert!(root.try_wait().unwrap().is_some());
        assert!(held.iter().all(|process| ended(process, 0)));
        assert!(beside.try_wait().unwrap().is_none());
        beside.kill().unwrap();
        beside.wait().unwrap();
        // The pid of a process that has ended: nothing left to do.
        stop(root.id(), &system("cmd.exe"), Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn another_program_under_the_recorded_pid_is_left_alone() {
        let (mut root, inner, ping) = three_deep();
        let held = [hold(&inner), hold(&ping)];

        stop(root.id(), &system("ping.exe"), Duration::from_secs(5)).unwrap();

        assert!(root.try_wait().unwrap().is_none());
        assert!(!held.iter().any(|process| ended(process, 0)));
        stop(root.id(), &system("cmd.exe"), Duration::from_secs(30)).unwrap();
        root.wait().unwrap();
    }

    #[test]
    fn a_process_that_really_survives_is_a_refusal_that_names_it() {
        let (mut root, inner, ping) = three_deep();
        let held_inner = hold(&inner);
        let held_ping = hold(&ping);
        forbid_ending(&held_ping);

        let began = Instant::now();
        let refused = stop(root.id(), &system("cmd.exe"), Duration::from_secs(3));
        let took = began.elapsed();
        let survived = !ended(&held_ping, 0);
        // SAFETY: the handle opened while that was still allowed.
        unsafe { TerminateProcess(held_ping.as_raw_handle().cast(), 1) };

        let said = refused.unwrap_err().to_string();
        assert!(survived, "{said}");
        let named = format!(
            "still running: process {} (ping.exe, windows would not end it: ",
            ping.pid
        );
        assert!(said.to_ascii_lowercase().contains(&named), "{said}");
        assert!(said.contains("within 3 seconds"), "{said}");
        assert!(
            !said.contains(&format!("process {} (", inner.pid)),
            "{said}"
        );
        assert!(
            took >= Duration::from_secs(3) && took < Duration::from_secs(20),
            "{took:?}"
        );
        // The rest of the tree was ended all the same.
        assert!(root.try_wait().unwrap().is_some());
        assert!(ended(&held_inner, 0));
        assert!(ended(&held_ping, 10_000));
    }
}
