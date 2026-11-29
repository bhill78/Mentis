//! The writer under load: throughput, latency per job size, queue depth, lock wait, and readers'
//! latency, at 1/4/8/16/64 concurrent submitters; then writer processes contending for the writer
//! lock, and Python's `Store` writing beside it. Each run on its own Brain copy, removed after.
//!
//! `cargo bench -p mentis-record --bench writer_stress` (`M2_STRESS_SECONDS`, default 4, per point).
//! Prints one JSON line per point; `M2_STRESS_OUT` names a file for the same lines.

#[path = "../tests/stress/mod.rs"]
mod stress;

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use mentis_record::write::{
    ActRecord, CheckpointPolicy, Txn, WriteError, Writer, WriterConfig, WriterStats,
};
use mentis_record::{Brain, BrainOpener, Flow, Param, ReadClass, RecordReader};
use stress::*;

#[derive(Clone, Copy)]
enum Size {
    Act,
    Group,
    Batch,
}

impl Size {
    fn name(self) -> &'static str {
        match self {
            Size::Act => "1 act",
            Size::Group => "group (3 rows)",
            Size::Batch => "batch (30 rows)",
        }
    }
    fn rows(self) -> u64 {
        match self {
            Size::Act => 1,
            Size::Group => 3,
            Size::Batch => 30,
        }
    }
}

fn job(tx: &mut Txn<'_>, size: Size, tag: u32, k: u32) -> Result<Duration, WriteError> {
    match size {
        Size::Act => {
            tx.append_act(&ActRecord {
                id: format!("opr-dddd{tag:02x}{k:06x}"),
                at: now_ns() as f64 / 1e9,
                actor: "owner".into(),
                act: "probe".into(),
                about: Some(mentis_record::pyjson::Py::List(Vec::new())),
                ..ActRecord::default()
            })?;
        }
        Size::Group => {
            write_group(tx, tag, k, 0)?;
        }
        Size::Batch => {
            write_group(tx, tag, k, 27)?;
        }
    }
    Ok(tx.waited())
}

fn conversation_of(root: &Path) -> String {
    // Through the reader's own connection, as everything here reads the Brain.
    let reader = Brain::open(root).unwrap();
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut got = None;
    let _ = scope.query(
        "SELECT conversation FROM operational WHERE conversation IS NOT NULL \
         GROUP BY conversation ORDER BY COUNT(*) DESC LIMIT 1",
        &[],
        &mut |row| {
            got = row.value(0)?.text().map(str::to_owned);
            Ok(Flow::Stop)
        },
    );
    got.unwrap_or_else(|| "ent-000000000000".into())
}

/// Readers beside the writers: a Conversation's last 50 acts, in one scope each time.
fn readers(root: &Path, n: usize, stop: Arc<AtomicBool>) -> Vec<std::thread::JoinHandle<Vec<u64>>> {
    let reader = Arc::new(Brain::open(root).unwrap());
    let conv = Arc::new(conversation_of(root));
    (0..n)
        .map(|_| {
            let (reader, stop, conv) = (Arc::clone(&reader), Arc::clone(&stop), Arc::clone(&conv));
            std::thread::spawn(move || {
                let mut took = Vec::new();
                while !stop.load(Ordering::Relaxed) {
                    let asked = Instant::now();
                    let Ok(mut scope) = reader.read_scope(ReadClass::Foreground) else {
                        continue;
                    };
                    let mut n = 0;
                    let _ = scope.query(
                        "SELECT id, act, detail FROM operational WHERE conversation = ?1 \
                         ORDER BY seq DESC LIMIT 50",
                        &[Param::Text(&conv)],
                        &mut |_| {
                            n += 1;
                            Ok(Flow::Continue)
                        },
                    );
                    drop(scope);
                    took.push(asked.elapsed().as_micros() as u64);
                    std::thread::sleep(Duration::from_millis(2));
                }
                took
            })
        })
        .collect()
}

fn seconds() -> f64 {
    std::env::var("M2_STRESS_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4.0)
}

fn summary(name: &str, mut v: Vec<u64>) -> String {
    v.sort_unstable();
    format!(
        "\"{name}\": {{\"n\": {}, \"p50\": {}, \"p95\": {}, \"p99\": {}, \"max\": {}}}",
        v.len(),
        pct(&v, 0.5),
        pct(&v, 0.95),
        pct(&v, 0.99),
        v.last().copied().unwrap_or(0)
    )
}

/// Submitters in this process for `secs`; answers (latency µs, lock wait µs, refusals).
fn drive(
    writer: &Writer,
    submitters: u32,
    size: Size,
    secs: f64,
    tag0: u32,
) -> (Vec<u64>, Vec<u64>, u64) {
    let until = Instant::now() + Duration::from_secs_f64(secs);
    let refused = AtomicU64::new(0);
    let got: Vec<(Vec<u64>, Vec<u64>)> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..submitters)
            .map(|t| {
                let writer = writer.clone();
                let refused = &refused;
                s.spawn(move || {
                    let (mut lat, mut wait) = (Vec::new(), Vec::new());
                    let tag = tag0 + t;
                    let mut k = 0u32;
                    while Instant::now() < until {
                        let asked = Instant::now();
                        match writer.run(move |tx| job(tx, size, tag, k)) {
                            Ok(waited) => {
                                lat.push(asked.elapsed().as_micros() as u64);
                                wait.push(waited.as_micros() as u64);
                            }
                            Err(_) => {
                                refused.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        k += 1;
                    }
                    (lat, wait)
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let (mut lat, mut wait) = (Vec::new(), Vec::new());
    for (l, w) in got {
        lat.extend(l);
        wait.extend(w);
    }
    (lat, wait, refused.load(Ordering::Relaxed))
}

fn point(submitters: u32, size: Size) {
    point_with(submitters, size, 2, "threads");
}

/// Where the long tail comes from: one submitter, with and without readers beside it.
fn tail() {
    for readers in [0, 2] {
        let label = if readers == 0 {
            "tail, no readers"
        } else {
            "tail, 2 readers"
        };
        point_with(1, Size::Group, readers, label);
    }
}

/// `M2_STRESS_POLICY=inline`: SQLite's own checkpoints inside commits (what `writer-stress.md`'s
/// baseline ran); otherwise the writer's (`write/checkpoint.rs`).
fn config() -> WriterConfig {
    let checkpoints = match std::env::var("M2_STRESS_POLICY").as_deref() {
        Ok("inline") => CheckpointPolicy::Inline,
        _ => CheckpointPolicy::Writer,
    };
    let mut bounds = mentis_record::write::CheckpointBounds::default();
    if let Some(n) = std::env::var("M2_STRESS_BUSY_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        bounds.busy_frames = n;
    }
    if let Some(n) = std::env::var("M2_STRESS_BP_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        bounds.backpressure_frames = n;
    }
    WriterConfig {
        checkpoints,
        checkpoint_bounds: bounds,
        ..WriterConfig::default()
    }
}

fn policy() -> &'static str {
    match config().checkpoints {
        CheckpointPolicy::Inline => "inline",
        CheckpointPolicy::Writer => "writer",
    }
}

fn checkpoint_fields(s: &WriterStats) -> String {
    format!(
        "\"checkpoints\": {{\"passive\": {}, \"truncated\": {}, \"truncate_held_off\": {}, \"pinned_ms_max\": {}, \"writer_passive\": {}, \"writer_ms_max\": {:.1}, \"backpressure\": {}, \
         \"ms_total\": {:.1}, \"ms_max\": {:.1}}}",
        s.checkpoints,
        s.truncations,
        s.truncations_held_off,
        s.pinned_ms_max,
        s.writer_checkpoints,
        s.writer_checkpoint_micros_max as f64 / 1000.0,
        s.backpressure,
        s.checkpoint_micros_total as f64 / 1000.0,
        s.checkpoint_micros_max as f64 / 1000.0
    )
}

fn point_with(submitters: u32, size: Size, reader_threads: usize, label: &str) {
    let copy = copy("bench");
    let secs = seconds();
    let (writer, task) = Writer::open(&copy.root, config()).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let rs = readers(&copy.root, reader_threads, Arc::clone(&stop));
    let depth = {
        let (writer, stop, root) = (writer.clone(), Arc::clone(&stop), copy.root.clone());
        std::thread::spawn(move || {
            let (mut seen, mut wal) = (Vec::new(), 0u64);
            let mut at = 0u32;
            while !stop.load(Ordering::Relaxed) {
                seen.push(writer.stats().queued());
                if at.is_multiple_of(50) {
                    wal = wal.max(wal_bytes(&root));
                }
                at += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
            (seen, wal)
        })
    };
    let cpu0 = cpu_seconds();
    let started = Instant::now();
    let (lat, wait, refused) = drive(&writer, submitters, size, secs, 0x80);
    let took = started.elapsed().as_secs_f64();
    stop.store(true, Ordering::Relaxed);
    let read: Vec<u64> = rs.into_iter().flat_map(|h| h.join().unwrap()).collect();
    let (depth, wal_max) = depth.join().unwrap();
    let cpu = match (cpu0, cpu_seconds()) {
        (Some(a), Some(b)) => format!("{:.0}", (b - a) / took * 100.0),
        _ => "null".into(),
    };
    let stats = writer.stats();
    let commits = lat.len() as f64;
    let slow = lat.iter().filter(|l| **l > 50_000).count();
    let depth_max = depth.iter().copied().max().unwrap_or(0);
    let depth_mean = depth.iter().sum::<u64>() as f64 / depth.len().max(1) as f64;
    drop(writer);
    task.join();
    emit(format!(
        "{{\"point\": \"{label}\", \"submitters\": {submitters}, \"slow_over_50ms\": {slow}, \"job\": \"{}\", \
         \"commits_per_s\": {:.0}, \"rows_per_s\": {:.0}, \"refused\": {refused}, {}, {}, {}, \
         \"queue_depth\": {{\"mean\": {depth_mean:.1}, \"max\": {depth_max}}}, \
         \"policy\": \"{}\", \"cpu_pct\": {cpu}, \"wal_mb_max\": {:.1}, {}}}",
        size.name(),
        commits / took,
        commits * size.rows() as f64 / took,
        summary("latency_us", lat),
        summary("lock_wait_us", wait),
        summary("reader_us", read),
        policy(),
        wal_max as f64 / 1e6,
        checkpoint_fields(&stats),
    ));
}

/// A reader holding one snapshot for 10 s in the middle of 20 s of writes (8 submitters, groups):
/// the log's size over time, and the writers' latency.
fn long_reader() {
    let copy = copy("bench-long-reader");
    let (writer, task) = Writer::open(&copy.root, config()).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let sampler = {
        let (stop, root) = (Arc::clone(&stop), copy.root.clone());
        std::thread::spawn(move || {
            let began = Instant::now();
            let mut series = Vec::new();
            while !stop.load(Ordering::Relaxed) {
                series.push((began.elapsed().as_secs_f64(), wal_bytes(&root)));
                std::thread::sleep(Duration::from_millis(250));
            }
            series
        })
    };
    let holder = {
        let root = copy.root.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            let c = held_reader(&root);
            std::thread::sleep(Duration::from_secs(10));
            drop(c);
        })
    };
    let started = Instant::now();
    let (lat, wait, refused) = drive(&writer, 8, Size::Group, 20.0, 0x80);
    let took = started.elapsed().as_secs_f64();
    let _ = holder.join();
    std::thread::sleep(Duration::from_millis(500));
    stop.store(true, Ordering::Relaxed);
    let series = sampler.join().unwrap();
    let stats = writer.stats();
    drop(writer);
    task.join();
    let at = |from: f64, to: f64| {
        series
            .iter()
            .filter(|(t, _)| *t >= from && *t < to)
            .map(|(_, b)| *b)
            .max()
            .unwrap_or(0) as f64
            / 1e6
    };
    let points: Vec<String> = series
        .iter()
        .step_by(4)
        .map(|(t, b)| format!("[{t:.1}, {:.1}]", *b as f64 / 1e6))
        .collect();
    emit(format!(
        "{{\"point\": \"long reader\", \"policy\": \"{}\", \"commits_per_s\": {:.0}, \"refused\": {refused}, \
         {}, {}, \"wal_mb_max\": {{\"before\": {:.1}, \"held\": {:.1}, \"after\": {:.1}, \"end\": {:.1}}}, \
         {}, \"wal_mb_series\": [{}]}}",
        policy(),
        lat.len() as f64 / took,
        summary("latency_us", lat),
        summary("lock_wait_us", wait),
        at(0.0, 5.0),
        at(5.0, 15.0),
        at(15.0, 21.0),
        series.last().map_or(0.0, |(_, b)| *b as f64 / 1e6),
        checkpoint_fields(&stats),
        points.join(", ")
    ));
}

/// Bursts: 200 groups as fast as one submitter can, then 300 ms with nothing, for 12 s. Where
/// the writer's checkpoints fall in the pauses, no commit in a burst pays for one.
fn bursts() {
    let copy = copy("bench-bursts");
    let (writer, task) = Writer::open(&copy.root, config()).unwrap();
    let mut lat = Vec::new();
    let started = Instant::now();
    let mut k = 0u32;
    while started.elapsed() < Duration::from_secs(12) {
        for _ in 0..200 {
            let asked = Instant::now();
            writer.run(move |tx| job(tx, Size::Group, 0x88, k)).unwrap();
            lat.push(asked.elapsed().as_micros() as u64);
            k += 1;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let stats = writer.stats();
    drop(writer);
    task.join();
    let slow = lat.iter().filter(|l| **l > 50_000).count();
    emit(format!(
        "{{\"point\": \"bursts\", \"policy\": \"{}\", \"commits\": {}, \"slow_over_50ms\": {slow}, {}, {}}}",
        policy(),
        lat.len(),
        summary("latency_us", lat),
        checkpoint_fields(&stats)
    ));
}

fn baseline_readers() {
    let copy = copy("bench-idle");
    let stop = Arc::new(AtomicBool::new(false));
    let rs = readers(&copy.root, 2, Arc::clone(&stop));
    std::thread::sleep(Duration::from_secs_f64(seconds()));
    stop.store(true, Ordering::Relaxed);
    let read: Vec<u64> = rs.into_iter().flat_map(|h| h.join().unwrap()).collect();
    emit(format!(
        "{{\"point\": \"no writes\", {}}}",
        summary("reader_us", read)
    ));
}

/// A writer process of its own: `child <root> <tag> <threads> <secs>`; prints its numbers.
fn child(args: &[String]) {
    let root = Path::new(&args[0]);
    let (tag, threads, secs): (u32, u32, f64) = (
        args[1].parse().unwrap(),
        args[2].parse().unwrap(),
        args[3].parse().unwrap(),
    );
    let (writer, task) = Writer::open(root, config()).unwrap();
    let (lat, wait, refused) = drive(&writer, threads, Size::Group, secs, tag);
    drop(writer);
    task.join();
    println!(
        "{{\"commits\": {}, \"refused\": {refused}, {}, {}}}",
        lat.len(),
        summary("latency_us", lat),
        summary("lock_wait_us", wait)
    );
}

fn processes(n: u32, threads: u32) {
    let copy = copy("bench-procs");
    let secs = seconds();
    let exe = std::env::current_exe().unwrap();
    let started = Instant::now();
    let kids: Vec<_> = (0..n)
        .map(|p| {
            std::process::Command::new(&exe)
                .args(["child", copy.root.to_str().unwrap()])
                .arg((0x90 + p * threads).to_string())
                .arg(threads.to_string())
                .arg(secs.to_string())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut lines = Vec::new();
    for kid in kids {
        let out = kid.wait_with_output().unwrap();
        lines.push(String::from_utf8_lossy(&out.stdout).trim().to_owned());
    }
    let took = started.elapsed().as_secs_f64();
    let commits: u64 = lines
        .iter()
        .filter_map(|l| {
            l.split("\"commits\": ")
                .nth(1)?
                .split(',')
                .next()?
                .parse::<u64>()
                .ok()
        })
        .sum();
    emit(format!(
        "{{\"point\": \"processes\", \"processes\": {n}, \"threads_each\": {threads}, \
         \"job\": \"group (3 rows)\", \"commits_per_s\": {:.0}, \"per_process\": [{}]}}",
        commits as f64 / took,
        lines.join(", ")
    ));
}

const PYTHON_LOOP: &str = r#"
import sys, time
from mentis.spine.store import Store
root, secs = sys.argv[1], float(sys.argv[2])
s = Store(root, access="write")
until, n, errors, lat = time.time() + secs, 0, 0, []
while time.time() < until:
    t = time.perf_counter()
    try:
        with s.write():
            e = f"ent-ffffc0{n:06x}"
            s.append_entry({"id": e, "family": "entry", "definition": {"name": "contribution", "version": 1},
                            "body": {"parts": [{"type": "text", "text": "py"}]}, "attributed_to": "owner",
                            "written_by": "m2-bench-py", "recorded_at": time.time()})
            s.append_delivery({"id": f"dlv-ffffc0{n:06x}", "execution": f"exe-{n:012x}", "mechanism": "mcp",
                               "at": time.time(), "material": {"turn": e}, "operation_ok": True})
            s.append_operational({"id": f"opr-ffffc0{n:06x}", "at": time.time(), "actor": "owner",
                                  "act": "turn-said", "turn": e, "about": [e], "detail": {}})
        lat.append(int((time.perf_counter() - t) * 1e6))
    except Exception:
        errors += 1
    n += 1
s.close()
lat.sort()
p = lambda q: lat[min(len(lat) - 1, round((len(lat) - 1) * q))] if lat else 0
print(f'{{"python_commits_per_s": {len(lat) / secs:.0f}, "python_errors": {errors}, '
      f'"python_latency_us": {{"p50": {p(0.5)}, "p95": {p(0.95)}, "p99": {p(0.99)}}}}}')
"#;

/// Python's `Store` alone, then beside 8 Rust submitters on one copy.
fn python_beside() {
    for with_rust in [false, true] {
        let copy = copy("bench-python");
        let secs = seconds();
        let py = python()
            .arg("-c")
            .arg(PYTHON_LOOP)
            .arg(&copy.root)
            .arg(secs.to_string())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let rust = if with_rust {
            let (writer, task) = Writer::open(&copy.root, config()).unwrap();
            let started = Instant::now();
            let (lat, wait, refused) = drive(&writer, 8, Size::Group, secs, 0x80);
            let took = started.elapsed().as_secs_f64();
            drop(writer);
            task.join();
            format!(
                ", \"rust_commits_per_s\": {:.0}, \"rust_refused\": {refused}, {}, {}",
                lat.len() as f64 / took,
                summary("rust_latency_us", lat),
                summary("rust_lock_wait_us", wait)
            )
        } else {
            String::new()
        };
        let out = py.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let audit = audit(&copy.root);
        let (rv, pv, _) = verify_both(&copy.root);
        emit(format!(
            "{{\"point\": \"python {}\", {}{rust}, \"torn\": {}, \"forks\": {}, \"overlaps\": {}, \
             \"verify_rust\": {rv}, \"verify_python\": {pv}}}",
            if with_rust {
                "beside 8 Rust submitters"
            } else {
                "alone"
            },
            said.trim_start_matches('{').trim_end_matches('}'),
            audit.torn.len(),
            audit.forks,
            audit.overlaps
        ));
    }
}

/// What a reader asks, timed apart: a Conversation's last 50 acts (light), every participation link
/// (an index walk, as the lists' reads do), and every entry's body length (a whole-table read, as a
/// slow view's is).
const PACED_READS: [(&str, &str); 3] = [
    (
        "acts",
        "SELECT id, act, detail FROM operational WHERE conversation = ?1 ORDER BY seq DESC LIMIT 50",
    ),
    (
        "links",
        "SELECT link_from, link_to FROM entry WHERE link_relation = 'participates-in'",
    ),
    ("scan", "SELECT count(*), sum(length(body)) FROM entry"),
];

/// Readers through the front's own reader (`read_scope`, its scope limit and all), each asking the
/// three [`PACED_READS`] in turn: (read, microseconds from asking for a scope to its last row, or
/// `None` when it ran out of its scope's time).
fn paced_readers(
    root: &Path,
    n: usize,
    stop: Arc<AtomicBool>,
) -> Vec<std::thread::JoinHandle<Vec<(usize, Option<u64>)>>> {
    let reader = Arc::new(Brain::open(root).unwrap());
    let conv = Arc::new(conversation_of(root));
    (0..n)
        .map(|t| {
            let (reader, stop, conv) = (Arc::clone(&reader), Arc::clone(&stop), Arc::clone(&conv));
            std::thread::spawn(move || {
                let mut took = Vec::new();
                let mut at = t;
                while !stop.load(Ordering::Relaxed) {
                    let which = at % PACED_READS.len();
                    at += 1;
                    let asked = Instant::now();
                    let Ok(mut scope) = reader.read_scope(ReadClass::Foreground) else {
                        continue;
                    };
                    let (_, sql) = PACED_READS[which];
                    let params: &[Param<'_>] = if which == 0 { &[Param::Text(&conv)] } else { &[] };
                    let got = scope.query(sql, params, &mut |_| Ok(Flow::Continue));
                    drop(scope);
                    let us = asked.elapsed().as_micros() as u64;
                    took.push((which, got.is_ok().then_some(us)));
                    std::thread::sleep(Duration::from_millis(20));
                }
                took
            })
        })
        .collect()
}

/// `M2_STRESS_ONLY=paced` (`M2_STRESS_POLICY` inline or writer): the load harness's shape, not the
/// writer's limit. One submitter writing a group every `M2_STRESS_PACE_MS` (default 100) while
/// `M2_STRESS_READERS` (default 6) readers ask light, index and whole-table reads: each read's
/// latency, and how many ran out of their scope's time, beside the checkpoints' counts.
fn paced() {
    let copy = copy("bench-paced");
    let secs = seconds();
    let pace = Duration::from_millis(
        std::env::var("M2_STRESS_PACE_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(100),
    );
    let n = std::env::var("M2_STRESS_READERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6);
    let (writer, task) = Writer::open(&copy.root, config()).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let rs = paced_readers(&copy.root, n, Arc::clone(&stop));
    let until = Instant::now() + Duration::from_secs_f64(secs);
    let (mut lat, mut k, mut wal_max) = (Vec::new(), 0u32, 0u64);
    while Instant::now() < until {
        let asked = Instant::now();
        if writer.run(move |tx| job(tx, Size::Group, 0x90, k)).is_ok() {
            lat.push(asked.elapsed().as_micros() as u64);
        }
        k += 1;
        wal_max = wal_max.max(wal_bytes(&copy.root));
        std::thread::sleep(pace.saturating_sub(asked.elapsed()));
    }
    stop.store(true, Ordering::Relaxed);
    let reads: Vec<(usize, Option<u64>)> = rs.into_iter().flat_map(|h| h.join().unwrap()).collect();
    let stats = writer.stats();
    drop(writer);
    task.join();
    let mut fields = Vec::new();
    for (which, (name, _)) in PACED_READS.iter().enumerate() {
        let done: Vec<u64> = reads
            .iter()
            .filter(|(w, _)| *w == which)
            .filter_map(|(_, us)| *us)
            .collect();
        let expired = reads
            .iter()
            .filter(|(w, us)| *w == which && us.is_none())
            .count();
        fields.push(format!("{}, \"{name}_expired\": {expired}", summary(name, done)));
    }
    emit(format!(
        "{{\"point\": \"paced\", \"policy\": \"{}\", \"pace_ms\": {}, \"readers\": {n}, \"commits\": {}, {}, {}, \"wal_mb_max\": {:.1}, {}}}",
        policy(),
        pace.as_millis(),
        lat.len(),
        summary("write_us", lat),
        fields.join(", "),
        wal_max as f64 / 1e6,
        checkpoint_fields(&stats),
    ));
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("child") {
        return child(&args[1..]);
    }
    if std::env::var("M2_STRESS_ONLY").as_deref() == Ok("paced") {
        return paced();
    }
    if std::env::var("M2_STRESS_ONLY").as_deref() == Ok("tail") {
        return tail();
    }
    // the points with the longest tails, to run again on another file system
    if std::env::var("M2_STRESS_ONLY").as_deref() == Ok("io") {
        for (n, size) in [
            (16, Size::Act),
            (64, Size::Group),
            (8, Size::Batch),
            (16, Size::Batch),
        ] {
            point(n, size);
        }
        return;
    }
    if std::env::var("M2_STRESS_ONLY").as_deref() == Ok("checkpoints") {
        baseline_readers();
        for size in [Size::Act, Size::Group, Size::Batch] {
            for submitters in [1, 4, 8, 16, 64] {
                point(submitters, size);
            }
        }
        long_reader();
        bursts();
        return;
    }
    if std::env::var("M2_STRESS_ONLY").as_deref() == Ok("bursts") {
        return bursts();
    }
    baseline_readers();
    for size in [Size::Act, Size::Group, Size::Batch] {
        for submitters in [1, 4, 8, 16, 64] {
            point(submitters, size);
        }
    }
    for (n, threads) in [(2, 4), (4, 4), (8, 2)] {
        processes(n, threads);
    }
    python_beside();
}
