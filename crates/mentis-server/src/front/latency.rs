//! Per-route latency in the front's log. `R1-acceptance.md`, "After a deploy": the release report
//! compares these with the bench while real agents are active, which is the only evidence of what
//! reached DAY-TO-DAY. It decides nothing, and nothing reads it at run time.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

/// How often lines are written, one per route asked for since its last line.
pub const LOG_EVERY: Duration = Duration::from_secs(10);

/// Buckets double from 50 microseconds, so 25 of them reach about 28 minutes. A percentile is the
/// top of its bucket: an overstatement of at most double, and it needs no sample kept.
const BUCKETS: usize = 25;
const FIRST_BUCKET_US: u64 = 50;

#[derive(Clone, Debug, Default)]
struct Route {
    counts: [u64; BUCKETS],
    total: u64,
}

impl Route {
    fn add(&mut self, took: Duration) {
        let micros = u64::try_from(took.as_micros()).unwrap_or(u64::MAX);
        let mut top = FIRST_BUCKET_US;
        let mut bucket = 0;
        while micros > top && bucket + 1 < BUCKETS {
            top = top.saturating_mul(2);
            bucket += 1;
        }
        self.counts[bucket] += 1;
        self.total += 1;
    }

    fn percentile_ms(&self, percent: u64) -> f64 {
        let wanted = (self.total * percent).div_ceil(100).max(1);
        let mut seen = 0;
        let mut top = FIRST_BUCKET_US;
        for count in self.counts {
            seen += count;
            if seen >= wanted {
                break;
            }
            top = top.saturating_mul(2);
        }
        top as f64 / 1000.0
    }
}

/// Since this front started. Cheap enough for every request: one short lock, no file.
#[derive(Debug, Default)]
pub struct Latency {
    routes: Mutex<BTreeMap<String, Route>>,
    /// Each route's count when its last line was written.
    written: Mutex<BTreeMap<String, u64>>,
}

impl Latency {
    pub fn record(&self, route: &str, took: Duration) {
        let mut routes = self.routes.lock().expect("no panic is held across this");
        match routes.get_mut(route) {
            Some(known) => known.add(took),
            None => {
                let mut new = Route::default();
                new.add(took);
                routes.insert(route.to_owned(), new);
            }
        }
    }

    /// A line, JSON, for each route asked for since its last line, and none for the others: the
    /// counts are cumulative, so an unchanged route's line would only repeat the last one.
    pub fn lines_if_changed(&self) -> Vec<String> {
        let routes = self.routes.lock().expect("no panic is held across this");
        let mut written = self.written.lock().expect("no panic is held across this");
        routes
            .iter()
            .filter_map(|(name, route)| {
                let before = written.insert(name.clone(), route.total);
                (before != Some(route.total)).then_some((name, route))
            })
            .map(|(name, route)| {
                serde_json::json!({
                    "event": "latency",
                    "route": name,
                    "count": route.total,
                    "p50_ms": route.percentile_ms(50),
                    "p95_ms": route.percentile_ms(95),
                })
                .to_string()
            })
            .collect()
    }
}

/// THE RECORD'S OWN COUNTS, beside the routes' latency: each reader pool (scopes begun, refused at
/// its cap, ended past their limit, the most open at once), the writer (jobs, a full queue, the
/// log held back by a reader, back-pressure) and the kept current work (its passes, and how long
/// reads waited for it to be current). One `{"event":"record"}` line when any count moved, so a
/// busy answer can be told from a slow one. Observation only: nothing reads it at run time.
#[derive(Debug, Default)]
pub struct RecordLog {
    last: Option<String>,
}

impl RecordLog {
    pub fn line_if_changed(
        &mut self,
        pools: Option<&[mentis_record::PoolStats]>,
        writer: Option<&mentis_record::write::WriterStats>,
        kept: &mentis_ops::current_work::Stats,
    ) -> Option<String> {
        let ms = |d: Duration| (d.as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
        let pools: serde_json::Map<String, serde_json::Value> = pools
            .unwrap_or_default()
            .iter()
            .filter(|p| p.taken > 0 || p.refused > 0)
            .map(|p| {
                (
                    p.class.to_owned(),
                    serde_json::json!({
                        "cap": p.cap, "taken": p.taken, "refused": p.refused,
                        "expired": p.expired, "peak": p.peak, "in_use": p.in_use,
                        "snapshot_wait_ms_max": p.snapshot_wait_micros_max as f64 / 1000.0,
                        "waited": p.waited, "place_wait_ms_max": p.place_wait_micros_max as f64 / 1000.0, "nested_past_cap": p.nested_past_cap,
                    }),
                )
            })
            .collect();
        let writer = writer.map(|w| {
            serde_json::json!({
                "submitted": w.submitted, "committed": w.committed, "failed": w.failed,
                "refused_full": w.refused_full, "queued": w.queued(),
                "pinned_ms_max": w.pinned_ms_max, "backpressure": w.backpressure,
                "checkpoints": w.checkpoints, "wal_frames": w.wal_frames,
                "held_ms_total": w.held_micros_total as f64 / 1000.0,
                "held_ms_max": w.held_micros_max as f64 / 1000.0,
                "queued_ms_total": w.queued_micros_total as f64 / 1000.0,
                "queued_ms_max": w.queued_micros_max as f64 / 1000.0,
            })
        });
        let passes = kept.pass_count;
        let kept = serde_json::json!({
            "passes": passes, "builds": kept.builds, "updates": kept.updates, "failures": kept.failures,
            "projected": kept.projected,
            "pass_ms_total": ms(kept.pass_time), "pass_ms_max": ms(kept.pass_time_max),
            "longest_pass": kept.longest_pass, "pass_ms_mean": if passes > 0 { ms(kept.pass_time) / passes as f64 } else { 0.0 },
            "asked": kept.asked, "asked_wait_ms_total": ms(kept.asked_wait),
            "asked_wait_ms_max": ms(kept.asked_wait_max), "asked_behind": kept.asked_behind,
            "asked_not_ready": kept.asked_not_ready, "asked_failed": kept.asked_failed, "asked_unchecked": kept.asked_unchecked,
            "transient_failures": kept.transient_failures, "retrying": kept.retrying,
            "git_ms_total": ms(kept.git_time), "git_ms_max": ms(kept.git_time_max), "git_left": kept.git_left,
        });
        let body = serde_json::json!({"pools": pools, "writer": writer, "kept": kept}).to_string();
        if self.last.as_deref() == Some(body.as_str()) {
            return None;
        }
        self.last = Some(body.clone());
        // `event` first, as on a latency line
        Some(format!("{{\"event\":\"record\",{}", &body[1..]))
    }
}

/// What a request's time is filed under when no rule named it: `/api/worker` apart, because it is
/// how an agent's calls are seen in the log, and the rest by family. A path never becomes a name,
/// so the log can't grow with what is asked.
pub fn unnamed_route(path: &str) -> &'static str {
    if path == "/api/worker" {
        "forwarded:/api/worker"
    } else if path.starts_with("/fluid/api/") {
        "forwarded:/fluid/api"
    } else if path.starts_with("/api/") {
        "forwarded:/api"
    } else {
        "forwarded:other"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_are_bucket_tops() {
        let mut route = Route::default();
        for _ in 0..94 {
            route.add(Duration::from_micros(40));
        }
        for _ in 0..6 {
            route.add(Duration::from_millis(10));
        }
        assert_eq!(route.percentile_ms(50), 0.05);
        assert_eq!(route.percentile_ms(95), 12.8);
    }

    #[test]
    fn something_longer_than_the_buckets_stays_in_the_last_one() {
        let mut route = Route::default();
        route.add(Duration::from_secs(100_000));
        assert_eq!(route.counts[BUCKETS - 1], 1);
    }

    #[test]
    fn a_line_is_written_only_when_something_moved() {
        let log = Latency::default();
        assert!(log.lines_if_changed().is_empty());
        log.record("static", Duration::from_millis(1));
        log.record("forwarded:/api/worker", Duration::from_millis(2));
        let lines = log.lines_if_changed();
        assert_eq!(lines.len(), 2);
        let line: serde_json::Value = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(line["route"], "static");
        assert_eq!(line["count"], 1);
        assert!(log.lines_if_changed().is_empty());
        log.record("static", Duration::from_millis(1));
        let lines = log.lines_if_changed();
        assert_eq!(lines.len(), 1, "only the route that moved: {lines:?}");
        let line: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(line["route"], "static");
        assert_eq!(line["count"], 2);
        assert!(log.lines_if_changed().is_empty());
    }

    #[test]
    fn no_path_becomes_a_name() {
        assert_eq!(unnamed_route("/api/worker"), "forwarded:/api/worker");
        assert_eq!(unnamed_route("/api/worker/session"), "forwarded:/api");
        assert_eq!(unnamed_route("/fluid/api/posts/1"), "forwarded:/fluid/api");
        assert_eq!(unnamed_route("/whatever/you/like"), "forwarded:other");
    }
}
