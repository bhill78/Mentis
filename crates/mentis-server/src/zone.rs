//! The host's time zone, as Python's `time.localtime` reads it, for the times a run's line is worded
//! in (`mentis_ops::working::run_state`, `runs.clock`).
//!
//! `mentis-ops` forbids `unsafe`, so the zone it is given lives here: on Unix the C library's
//! `localtime_r` (what CPython's `time.localtime` calls, `TZ` included), on Windows
//! `SystemTimeToTzSpecificLocalTime` with the active zone, the rule the C runtime's `localtime`
//! applies. A time the host cannot convert is worded in UTC rather than not at all.

use mentis_ops::working::{Civil, LocalTime, civil_of};

/// The zone the front's host is set to.
#[derive(Clone, Copy, Debug, Default)]
pub struct HostZone;

impl LocalTime for HostZone {
    fn civil(&self, seconds: i64) -> Civil {
        local(seconds).unwrap_or_else(|| civil_of(seconds, 0))
    }
}

#[cfg(unix)]
fn local(seconds: i64) -> Option<Civil> {
    let at: libc::time_t = seconds.try_into().ok()?;
    // SAFETY: `tm` is plain data, zeroed is a valid value, and `localtime_r` only writes into the
    // one we lend it; it reads `at` and the process's zone.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let got = unsafe { libc::localtime_r(&at, &mut tm) };
    if got.is_null() {
        return None;
    }
    Some(Civil {
        year: i64::from(tm.tm_year) + 1900,
        month: u32::try_from(tm.tm_mon + 1).ok()?,
        day: u32::try_from(tm.tm_mday).ok()?,
        hour: u32::try_from(tm.tm_hour).ok()?,
        minute: u32::try_from(tm.tm_min).ok()?,
        // a leap second reads as the minute's last, as `time.localtime` gives 60 and `strftime`
        // prints it; kept as given
        second: u32::try_from(tm.tm_sec).ok()?,
    })
}

#[cfg(windows)]
fn local(seconds: i64) -> Option<Civil> {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::Time::SystemTimeToTzSpecificLocalTime;

    let utc = civil_of(seconds, 0);
    let utc = SYSTEMTIME {
        wYear: u16::try_from(utc.year).ok()?,
        wMonth: utc.month as u16,
        wDayOfWeek: 0,
        wDay: utc.day as u16,
        wHour: utc.hour as u16,
        wMinute: utc.minute as u16,
        wSecond: utc.second as u16,
        wMilliseconds: 0,
    };
    let mut out = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    // SAFETY: both SYSTEMTIMEs are valid for the call; a null zone means the active one.
    let done = unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut out) };
    if done == 0 {
        return None;
    }
    Some(Civil {
        year: i64::from(out.wYear),
        month: u32::from(out.wMonth),
        day: u32::from(out.wDay),
        hour: u32::from(out.wHour),
        minute: u32::from(out.wMinute),
        second: u32::from(out.wSecond),
    })
}

#[cfg(not(any(unix, windows)))]
fn local(_seconds: i64) -> Option<Civil> {
    None
}
