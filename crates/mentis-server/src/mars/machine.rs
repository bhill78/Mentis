//! What an execution node measures of its own machine, for placement and for the record
//! (distributed execution, 2026-12-06). Measured here, on the node, when it says hello and again
//! every [`REFRESH`] while linked (`node.rs`); the server keeps the latest with the time it
//! arrived (`Link::facts_at`) and says how old it is wherever it is shown or recorded.
//!
//! A value that could not be measured is never given as zero: it is left out of the measured
//! fields and named in `unavailable` with why. Nothing here is a utilisation estimate: logical
//! CPUs, physical memory (total and currently available, as the operating system reports it) and
//! free disk space at each place the node works.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

/// How often a linked node measures again and re-sends its hello.
pub const REFRESH: Duration = Duration::from_secs(60);

/// After how long since it arrived a node's measurement is reported stale.
pub const STALE_AFTER_S: f64 = 300.0;

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

/// `(total, available)` physical memory in MiB.
#[cfg(windows)]
fn memory() -> Result<(u64, u64), String> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok((status.ullTotalPhys / (1024 * 1024), status.ullAvailPhys / (1024 * 1024)))
}

/// `(total, available)` physical memory in MiB, from `/proc/meminfo`.
#[cfg(target_os = "linux")]
fn memory() -> Result<(u64, u64), String> {
    let text = std::fs::read_to_string("/proc/meminfo").map_err(|e| e.to_string())?;
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
    };
    match (field("MemTotal:"), field("MemAvailable:")) {
        (Some(total), Some(available)) => Ok((total / 1024, available / 1024)),
        _ => Err("/proc/meminfo does not give MemTotal and MemAvailable".into()),
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn memory() -> Result<(u64, u64), String> {
    Err("memory is not measured on this platform".into())
}

/// This machine, measured now: logical CPUs, memory, and free disk space at each of `places`
/// (the node's workspaces and job root), each named by its role, never its path (a node's hello
/// carries no path of its machine). `measured_at` is this machine's clock.
pub fn measure(places: &[(String, PathBuf)]) -> Value {
    let mut facts = Map::new();
    let mut unavailable = Map::new();
    facts.insert("measured_at".into(), json!(now()));
    match std::thread::available_parallelism() {
        Ok(n) => {
            facts.insert("cpus".into(), json!(n.get()));
        }
        Err(e) => {
            unavailable.insert("cpus".into(), json!(e.to_string()));
        }
    }
    match memory() {
        Ok((total, available)) => {
            facts.insert("memory_total_mb".into(), json!(total));
            facts.insert("memory_available_mb".into(), json!(available));
        }
        Err(why) => {
            unavailable.insert("memory".into(), json!(why));
        }
    }
    let mut disks = Vec::new();
    for (role, place) in places {
        match crate::source_service::free_space(place) {
            Ok(bytes) => disks.push(json!({
                "place": role,
                "free_gb": (bytes as f64 / 1_073_741_824.0 * 10.0).round() / 10.0,
            })),
            Err(why) => disks.push(json!({"place": role, "unavailable": why})),
        }
    }
    facts.insert("disk".into(), Value::Array(disks));
    if !unavailable.is_empty() {
        facts.insert("unavailable".into(), Value::Object(unavailable));
    }
    Value::Object(facts)
}

/// How a held measurement stands at `at`: `measured` (with its age) when it arrived within
/// [`STALE_AFTER_S`], `stale` (with its age) after that, `unknown` when none ever arrived.
pub fn standing(machine: Option<&Value>, arrived_at: Option<f64>, at: f64) -> Value {
    match (machine, arrived_at) {
        (Some(machine), Some(arrived)) if machine.is_object() => {
            let age = (at - arrived).max(0.0);
            let mut out = machine.clone();
            out["state"] = json!(if age > STALE_AFTER_S { "stale" } else { "measured" });
            out["age_s"] = json!((age * 10.0).round() / 10.0);
            out
        }
        _ => json!({"state": "unknown", "why": "this node has not reported a measurement"}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_measurement_names_what_it_could_not_measure_and_never_says_zero() {
        let here = std::env::temp_dir();
        let gone = here.join("no-such-place-for-machine-facts");
        let facts = measure(&[("here".into(), here.clone()), ("gone".into(), gone)]);
        assert!(facts["measured_at"].as_f64().unwrap() > 0.0);
        assert!(facts["cpus"].as_u64().unwrap() >= 1);
        if let Some(total) = facts.get("memory_total_mb") {
            assert!(total.as_u64().unwrap() > 0);
        } else {
            assert!(facts["unavailable"]["memory"].is_string());
        }
        let disks = facts["disk"].as_array().unwrap();
        assert!(disks[0]["free_gb"].is_number());
        assert!(disks[1]["unavailable"].is_string() && disks[1].get("free_gb").is_none());
        assert!(!facts.to_string().contains(&*here.to_string_lossy()), "no path in a measurement");
    }

    #[test]
    fn standing_is_measured_stale_or_unknown() {
        let m = json!({"measured_at": 1.0, "cpus": 4});
        assert_eq!(standing(Some(&m), Some(100.0), 160.0)["state"], "measured");
        assert_eq!(standing(Some(&m), Some(100.0), 160.0)["age_s"], 60.0);
        assert_eq!(standing(Some(&m), Some(100.0), 100.0 + STALE_AFTER_S + 1.0)["state"], "stale");
        assert_eq!(standing(None, None, 5.0)["state"], "unknown");
    }
}
