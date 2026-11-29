//! The host's zone (`mentis_server::zone::HostZone`) words a run's times as Python's
//! `time.localtime` and `runs.clock` do, in a zone with daylight saving: on both sides of each
//! change, at the hour that repeats, and across midnight and a year's end.
//!
//! The zone is the process's, so the test runs itself again with `TZ` set rather than changing the
//! environment of a threaded test process. Unix only: on Windows the zone is the system's and is not
//! chosen per process.
#![cfg(unix)]

use std::path::PathBuf;
use std::process::Command;

use mentis_ops::pyjson::Py;
use mentis_ops::working::{LocalTime, clock};
use mentis_server::zone::HostZone;
use serde_json::Value;

const ZONE: &str = "America/New_York";
const CHILD: &str = "MENTIS_ZONE_TEST_CHILD";

fn python() -> Command {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"))
                .join("venv/bin/python")
        });
    let mut command = Command::new(exe);
    command
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .env("PYTHONPATH", concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("TZ", ZONE);
    command
}

/// Times either side of 2026's two changes in New York, the repeated hour, a midnight, a year's
/// end, and the epoch.
fn cases() -> Vec<f64> {
    let spring = 1_773_558_000.0; // 2026-03-08 07:00 UTC = 03:00 EDT
    let autumn = 1_793_512_800.0; // 2026-11-01 06:00 UTC = 01:00 EST (second time)
    let mut out = vec![0.0, 1_798_761_599.5, 1_798_761_600.0, 1_795_873_507.25];
    for base in [spring, autumn] {
        for delta in [-3601.0, -3600.0, -1.0, 0.0, 1.0, 1799.9, 3600.0] {
            out.push(base + delta);
        }
    }
    out.push(1_795_910_400.0 - 1.0); // a second before a New York midnight (05:00 UTC)
    out
}

#[test]
fn the_host_zone_says_what_python_s_localtime_and_clock_say() {
    if std::env::var_os(CHILD).is_none() {
        let done = Command::new(std::env::current_exe().unwrap())
            .args([
                "the_host_zone_says_what_python_s_localtime_and_clock_say",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .env("TZ", ZONE)
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{}{}",
            String::from_utf8_lossy(&done.stdout),
            String::from_utf8_lossy(&done.stderr)
        );
        return;
    }
    // the zone really is New York's, not UTC: the epoch is the evening before
    assert_eq!((HostZone.civil(0).day, HostZone.civil(0).hour), (31, 19));
    let times = cases();
    let now = 1_795_873_507.5; // 2026-11-28
    let script = r#"
import json, sys, time
from mentis.operational.runs import clock
times, now = json.loads(sys.argv[1]), float(sys.argv[2])
print(json.dumps([[list(time.localtime(t))[:6], clock(t, now=now)] for t in times]))
"#;
    let done = python()
        .arg("-c")
        .arg(script)
        .arg(serde_json::to_string(&times).unwrap())
        .arg(now.to_string())
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let said: Vec<Value> = serde_json::from_slice(&done.stdout).unwrap();
    for (at, said) in times.iter().zip(said) {
        let civil = HostZone.civil(at.floor() as i64);
        let ours = serde_json::json!([
            civil.year,
            civil.month,
            civil.day,
            civil.hour,
            civil.minute,
            civil.second
        ]);
        assert_eq!(ours, said[0], "localtime({at})");
        assert_eq!(
            clock(&Py::Float(*at), now, &HostZone),
            said[1].as_str().unwrap(),
            "clock({at})"
        );
    }
}
