//! MEASUREMENT ONLY: how far the kept current work falls behind the record while agents work, on a
//! COPY of a Brain (never a live one: it writes).
//!
//!     cargo run --release -p mentis-server --example current_work_lag -- --copy-ok [--scratch-root <dir>] <brain copy> [speed] < replay.json
//!
//! It refuses without `--copy-ok`, and writes only a Brain COPY inside the OS temporary directory,
//! or inside a scratch root named that is itself inside it (review round 3, R3-F4): every other
//! path is refused, whatever serves it. It also refuses one under an environment root (`Mentis-env`,
//! `%LOCALAPPDATA%\Mentis`) or one a server has said it serves (`.mentis.serve.json`).
//!
//! It opens no file by path of its own: the Brain only through the record's doors (`Brain::open`,
//! `Writer::open`), the replay from its standard input.
//!
//! The replay (standard input): rows a Brain recorded in a window (entries, acts, deliveries, in recorded order),
//! exported from a copy. They are written again through the record's one writer with fresh ids
//! (every id, execution and operation key the window made is renamed; what they name from before
//! the window -- participants, the owner, grants -- is kept), at the window's own pace divided by
//! `speed`, their times moved to now. Each run they start is held by the front's real run view
//! (`mars::runs::Runs`) the kept model observes, as the server's is: started and reported
//! performing at its start, an event at each act of its execution, let go at its end.
//!
//! The model is kept as the server keeps it (`CurrentWork::start`), with a reader asking it to be
//! current every second as an open board does. Said: the start-up build, then for every row
//! written how long until the model reflected it, the largest lag in record changes, every pass's
//! time and items projected, and finally whether what was kept equals a rebuild (`reconcile`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mentis_ops::current_work::CurrentWork;
use mentis_ops::overlay::ActiveExecution;
use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, DeliveryRecord, EntryRecord, Writer, WriterConfig};
use mentis_record::{Brain, BrainOpener, Position, ReadClass, RecordReader};
use mentis_server::mars::runs::{NativeRun, Runs};
use serde_json::{Value, json};

fn wall() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

/// Every string in `v` that the window made, renamed.
fn renamed(v: &Value, fresh: &HashMap<String, String>) -> Value {
    match v {
        Value::String(s) => Value::String(fresh.get(s).cloned().unwrap_or_else(|| s.clone())),
        Value::Array(a) => Value::Array(a.iter().map(|x| renamed(x, fresh)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (fresh.get(k).cloned().unwrap_or_else(|| k.clone()), renamed(x, fresh)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn text(row: &Value, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn py(row: &Value, key: &str) -> Option<Py> {
    row.get(key)
        .filter(|v| !v.is_null())
        .map(|v| pyjson::loads(&v.to_string()).expect("JSON reads as Python's"))
}

fn changes(p: Position) -> u64 {
    p.entry + p.operational + p.delivery
}

fn position(reader: &dyn RecordReader) -> Position {
    reader.read_scope(ReadClass::Foreground).unwrap().position()
}

/// Why `root` is not a Brain this may write: a live environment's, or one a server serves.
fn live(root: &std::path::Path) -> Option<String> {
    let full = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if full
        .components()
        .any(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case("Mentis-env"))
    {
        return Some(format!("{} is under an environment root (Mentis-env)", full.display()));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let mentis = std::path::Path::new(&local).join("Mentis");
        let mentis = std::fs::canonicalize(&mentis).unwrap_or(mentis);
        if full.starts_with(&mentis) {
            return Some(format!("{} is under {}", full.display(), mentis.display()));
        }
    }
    if root.join(".mentis.serve.json").exists() {
        return Some(format!("a server says it serves {} (.mentis.serve.json)", full.display()));
    }
    None
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().map(String::as_str) != Some("--copy-ok") {
        eprintln!("refused: this writes to the Brain it is given; pass --copy-ok <a Brain COPY>");
        std::process::exit(2);
    }
    args.next();
    let mut scratch = std::env::temp_dir();
    if args.peek().map(String::as_str) == Some("--scratch-root") {
        args.next();
        scratch = PathBuf::from(args.next().expect("a scratch root"));
        let temp = std::fs::canonicalize(std::env::temp_dir());
        let named = std::fs::canonicalize(&scratch);
        if !matches!((&temp, &named), (Ok(temp), Ok(named)) if named.starts_with(temp)) {
            eprintln!(
                "refused: the scratch root {} is not inside the OS temporary directory {}",
                scratch.display(),
                std::env::temp_dir().display()
            );
            std::process::exit(2);
        }
        if let Some(why) = live(&scratch) {
            eprintln!("refused: the scratch root: {why}");
            std::process::exit(2);
        }
    }
    let root = PathBuf::from(args.next().expect("a Brain COPY's directory"));
    // ONLY A COPY IN SCRATCH: inside the scratch root, never the root itself
    let inside = match (std::fs::canonicalize(&scratch), std::fs::canonicalize(&root)) {
        (Ok(scratch), Ok(full)) => full != scratch && full.starts_with(&scratch),
        _ => false,
    };
    if !inside {
        eprintln!(
            "refused: {} is not a Brain copy inside {} (the OS temporary directory, or --scratch-root)",
            root.display(),
            scratch.display()
        );
        std::process::exit(2);
    }
    if let Some(why) = live(&root) {
        eprintln!("refused: {why}; only a copy outside every environment is written");
        std::process::exit(2);
    }
    let speed: f64 = args.next().map_or(1.0, |s| s.parse().unwrap());
    let rows: Vec<Value> =
        serde_json::from_str(&std::io::read_to_string(std::io::stdin()).unwrap()).unwrap();

    // -- what the window made, renamed -------------------------------------------------------
    let tag = format!("{:x}", (wall() * 1000.0) as u64 % 0xffffff);
    let mut fresh: HashMap<String, String> = HashMap::new();
    for row in &rows {
        for key in ["id", "execution"] {
            if let Some(id) = text(row, key) {
                fresh.entry(id.clone()).or_insert_with(|| format!("{id}-r{tag}"));
            }
        }
        if let Some(key) = text(row, "caused_by").filter(|c| c.starts_with("opkey:")) {
            fresh.entry(key.clone()).or_insert_with(|| format!("{key}-r{tag}"));
        }
    }
    let first = rows.iter().map(|r| r["t"].as_f64().unwrap()).fold(f64::MAX, f64::min);

    // -- the record, the run view, the kept model, as the server holds them -----------------
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let reader: Arc<dyn RecordReader> = Arc::new(Brain::open(&root).unwrap());
    let runs = Arc::new(Runs::new());
    runs.native_drain(None, 0);
    let current = CurrentWork::new();
    let held = runs.clone();
    current.set_projector(mentis_server::work_items::KeptItems::observing(
        root.clone(),
        Arc::new(move || mentis_server::work_items::kept_front_observed(&held)),
    ));
    let began = Instant::now();
    current.refresh(reader.as_ref()).unwrap();
    let (items, moving) = current.with(|m| {
        let m = m.unwrap();
        (m.items.len(), m.items.moving().len())
    });
    println!(
        "built and warmed in {:?}: {items} items, {moving} with a run no end names",
        began.elapsed()
    );
    let base = current.stats();
    current.start(reader.clone());

    // a board open: asks the model to be current every second
    let done = Arc::new(AtomicBool::new(false));
    let asking = {
        let (current, reader, done) = (current.clone(), reader.clone(), done.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::Acquire) {
                let _ = current.current(reader.as_ref(), mentis_ops::current_work::WAIT, |m| m.cursor);
                std::thread::sleep(Duration::from_secs(1));
            }
        })
    };
    // every 100 ms: how far behind the model is, and which writes it now reflects
    let written: Arc<Mutex<Vec<(String, Position, Instant, Option<Duration>)>>> = Arc::default();
    let behind_most = Arc::new(Mutex::new(0u64));
    // each update seen between two samples: (the passes' time in that sample, items an update projected)
    let updates_seen: Arc<Mutex<Vec<(Duration, u64)>>> = Arc::default();
    let sampling = {
        let (current, reader, done, written, behind_most, updates_seen) = (
            current.clone(),
            reader.clone(),
            done.clone(),
            written.clone(),
            behind_most.clone(),
            updates_seen.clone(),
        );
        std::thread::spawn(move || {
            let mut last = current.stats();
            while !done.load(Ordering::Acquire) {
                let now = current.stats();
                if now.updates > last.updates {
                    updates_seen.lock().unwrap().push((
                        now.pass_time - last.pass_time,
                        (now.projected - last.projected) / (now.updates - last.updates),
                    ));
                }
                last = now;
                let record = position(reader.as_ref());
                if let Some(cursor) = current.with(|m| m.map(|m| m.cursor)) {
                    let mut most = behind_most.lock().unwrap();
                    *most = (*most).max(changes(record).saturating_sub(changes(cursor)));
                    for w in written.lock().unwrap().iter_mut() {
                        if w.3.is_none() && mentis_ops::current_work::tail::at_or_past(cursor, w.1) {
                            w.3 = Some(w.2.elapsed());
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    };

    // -- the window, written again ------------------------------------------------------------
    let start = Instant::now();
    let shift = wall() - first;
    let mut sessions: HashMap<String, (String, String)> = HashMap::new(); // execution -> (run, session)
    let mut event = 0u64;
    for row in &rows {
        let row = renamed(row, &fresh);
        let due = Duration::from_secs_f64((row["t"].as_f64().unwrap() - first) / speed);
        if let Some(wait) = due.checked_sub(start.elapsed()) {
            std::thread::sleep(wait);
        }
        let at = row["t"].as_f64().unwrap() + shift;
        let table = row["table"].as_str().unwrap();
        let label = match table {
            "operational" => format!("act {}", text(&row, "act").unwrap()),
            "entry" => format!(
                "entry {}",
                text(&row, "link_relation").or(text(&row, "def_name")).unwrap_or_default()
            ),
            _ => "delivery".to_owned(),
        };
        let appended = match table {
            "operational" => writer.append_act(ActRecord {
                id: text(&row, "id").unwrap(),
                at,
                actor: text(&row, "actor").unwrap(),
                act: text(&row, "act").unwrap(),
                conversation: text(&row, "conversation"),
                turn: text(&row, "turn"),
                execution: text(&row, "execution"),
                runtime: text(&row, "runtime"),
                because: text(&row, "because"),
                caused_by: text(&row, "caused_by"),
                about: py(&row, "about"),
                detail: py(&row, "detail"),
            }),
            "entry" => writer.create_entry(EntryRecord {
                id: text(&row, "id").unwrap(),
                family: text(&row, "family").unwrap(),
                def_name: text(&row, "def_name"),
                def_version: row["def_version"].as_i64(),
                body: py(&row, "body").unwrap_or(Py::None),
                attributed_to: text(&row, "attributed_to").unwrap(),
                written_by: text(&row, "written_by"),
                recorded_at: at,
                origin: text(&row, "origin"),
                link_from: text(&row, "link_from"),
                link_to: text(&row, "link_to"),
                link_relation: text(&row, "link_relation"),
                link_relation_version: row["link_relation_version"].as_i64(),
            }),
            _ => writer.record_delivery(DeliveryRecord {
                id: text(&row, "id").unwrap(),
                execution: text(&row, "execution").unwrap(),
                conversation: text(&row, "conversation"),
                participant: text(&row, "participant"),
                runtime: text(&row, "runtime"),
                mechanism: text(&row, "mechanism").unwrap(),
                at,
                material: py(&row, "material").unwrap_or(Py::None),
                behavioural_sources: py(&row, "behavioural_sources"),
                operation_ok: row["operation_ok"].as_i64().unwrap_or(0) != 0,
            }),
        }
        .unwrap();
        // the model reflects this row once its cursor is at or past the row in its table
        let mut wrote = Position::default();
        match table {
            "entry" => wrote.entry = appended.seq as u64,
            "operational" => wrote.operational = appended.seq as u64,
            _ => wrote.delivery = appended.seq as u64,
        }
        written.lock().unwrap().push((label.clone(), wrote, Instant::now(), None));

        // the run view, as MARS reports the runs
        if table == "operational" {
            let act = text(&row, "act").unwrap();
            let execution = text(&row, "execution");
            if act == "execution-started"
                && let Some(instance) = execution.clone()
            {
                let run = text(&row, "id").unwrap();
                runs.native_started(NativeRun {
                    run: run.clone(),
                    instance: instance.clone(),
                    opened_at: at,
                    active: ActiveExecution {
                        reference: instance.clone(),
                        participant: text(&row, "actor").unwrap(),
                        conversation: text(&row, "conversation"),
                        runtime: text(&row, "runtime"),
                        persona: None,
                        for_expectation: text(&row, "caused_by"),
                    },
                })
                .unwrap();
                runs.native_performing(&run, at).unwrap();
                runs.session_asked(&instance);
                let session = format!("sess-{run}");
                runs.session_opened(&instance, &session);
                sessions.insert(instance, (run, session));
            } else if matches!(act.as_str(), "result-returned" | "delivery-failed" | "result-recovered") {
                if let Some((run, session)) = execution.as_ref().and_then(|e| sessions.remove(e)) {
                    runs.session_closed(&session);
                    runs.native_ended(&run, at, None).unwrap();
                }
            } else if let Some((_, session)) = execution.as_ref().and_then(|e| sessions.get(e)) {
                event += 1;
                runs.update_at(
                    session,
                    &json!({"sessionUpdate": "tool_call", "toolCallId": format!("t{event}"),
                            "title": "Terminal", "status": "pending"}),
                    at,
                );
            }
        }
    }
    let wrote_in = start.elapsed();
    let end = position(reader.as_ref());
    let caught = Instant::now();
    while !current.with(|m| m.is_some_and(|m| mentis_ops::current_work::tail::at_or_past(m.cursor, end))) {
        if caught.elapsed() > Duration::from_secs(900) {
            println!("NOT CAUGHT UP within 15 minutes");
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(300));
    done.store(true, Ordering::Release);
    asking.join().unwrap();
    sampling.join().unwrap();
    println!(
        "wrote {} rows in {wrote_in:?}; the model caught up {:?} after the last",
        rows.len(),
        caught.elapsed()
    );

    // -- said -----------------------------------------------------------------------------------
    let written = written.lock().unwrap();
    let mut lags: Vec<Duration> = written.iter().filter_map(|w| w.3).collect();
    lags.sort();
    let pct = |p: f64| lags.get(((lags.len() as f64 - 1.0) * p).round() as usize).copied();
    println!(
        "reflected after writing: p50 {:?} p90 {:?} max {:?}; most changes behind {}",
        pct(0.5),
        pct(0.9),
        lags.last(),
        behind_most.lock().unwrap()
    );
    for (label, _, _, lag) in written.iter() {
        if label.contains("expectation-recorded")
            || label.contains("execution-started")
            || label.contains("result-returned")
            || label.contains("work-resumed")
            || label.contains("work-delegated")
        {
            println!("    {label:<32} reflected after {lag:?}");
        }
    }
    let s = current.stats();
    let updates = s.updates - base.updates;
    let projected = s.projected - base.projected;
    println!(
        "passes {} (updates {updates}), items projected by them {projected} ({:.1} an update), \
         pass time {:?} in all, longest {:?} ({}); builds {}",
        s.pass_count - base.pass_count,
        projected as f64 / updates.max(1) as f64,
        s.pass_time - base.pass_time,
        s.pass_time_max,
        s.longest_pass,
        s.builds - base.builds
    );
    drop(written);
    let mut seen = updates_seen.lock().unwrap().clone();
    if !seen.is_empty() {
        let n = seen.len();
        seen.sort_by_key(|u| u.0);
        let times: Vec<_> = [0.5, 0.9, 1.0].iter().map(|p| seen[((n - 1) as f64 * p) as usize].0).collect();
        seen.sort_by_key(|u| u.1);
        let items: Vec<_> = [0.5, 0.9, 1.0].iter().map(|p| seen[((n - 1) as f64 * p) as usize].1).collect();
        println!("updates sampled {n}: pass time p50/p90/max {times:?}; items projected p50/p90/max {items:?}");
    }

    let began = Instant::now();
    let differ = current.reconcile(reader.as_ref()).unwrap();
    println!(
        "reconcile (kept against a rebuild) in {:?}: {} differences {:?}",
        began.elapsed(),
        differ.len(),
        &differ[..differ.len().min(20)]
    );
    drop(writer);
    task.join();
}
