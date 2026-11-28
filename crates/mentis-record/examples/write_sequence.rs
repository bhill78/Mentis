//! M2's parity driver: applies a sequence of write transactions to a Brain COPY through the Rust
//! writer, one JSON line per transaction, the same file `tests/m2/parity.py` gives Python's
//! `Store`. Never point it at a real Brain: it writes.
//!
//! ```text
//! write_sequence write <brain copy> <ops.jsonl> [--readers N]   one answer line per transaction
//! write_sequence verify <brain copy>                            the Rust chain verifier's report
//! ```
//!
//! A line is `{"tx": [op, ...]}`; an op is one of `{"entry": {...}}`, `{"entries": [{...}, ...]}`,
//! `{"act": {...}}`, `{"delivery": {...}}`, `{"erase": {"deletion": {...}, "targets": [[table,
//! id], ...]}}`, with the flattened columns `Store` stores. Values are read by `pyjson::loads`, so a
//! body's numbers reach the encoder as Python's `json.loads` would hand them over.
//!
//! `--readers N` runs N read-only scopes in a loop while the writes go on, each checking in one
//! snapshot that every atomic group (`ent-/opr-/dlv-` ids sharing `ffff0000` + 4 hex) is whole and that
//! the last rows of each chain link up; it prints what they saw at the end.

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{
    ActRecord, DeliveryRecord, EntryRecord, Table, Txn, WriteError, Writer, WriterConfig,
};
use mentis_record::{Brain, BrainOpener, ChainVerifier, Chains, Flow, ReadClass, RecordReader};

fn s(v: &Py, k: &str) -> Option<String> {
    v.get(k).and_then(Py::as_str).map(str::to_owned)
}

fn req(v: &Py, k: &str) -> String {
    s(v, k).unwrap_or_else(|| panic!("{k} is a string"))
}

fn f(v: &Py, k: &str) -> f64 {
    match v.get(k) {
        Some(Py::Float(n)) => *n,
        Some(Py::Int(d)) => d.parse().expect("a number"),
        _ => panic!("{k} is a number"),
    }
}

fn i(v: &Py, k: &str) -> Option<i64> {
    match v.get(k) {
        Some(Py::Int(d)) => Some(d.parse().expect("an integer")),
        _ => None,
    }
}

fn entry(v: &Py) -> EntryRecord {
    EntryRecord {
        id: req(v, "id"),
        family: req(v, "family"),
        def_name: s(v, "def_name"),
        def_version: i(v, "def_version"),
        body: v.get("body").cloned().unwrap_or(Py::Dict(Vec::new())),
        attributed_to: req(v, "attributed_to"),
        written_by: s(v, "written_by"),
        recorded_at: f(v, "recorded_at"),
        origin: s(v, "origin"),
        link_from: s(v, "link_from"),
        link_to: s(v, "link_to"),
        link_relation: s(v, "link_relation"),
        link_relation_version: i(v, "link_relation_version"),
    }
}

fn act(v: &Py) -> ActRecord {
    ActRecord {
        id: req(v, "id"),
        at: f(v, "at"),
        actor: req(v, "actor"),
        act: req(v, "act"),
        conversation: s(v, "conversation"),
        turn: s(v, "turn"),
        execution: s(v, "execution"),
        runtime: s(v, "runtime"),
        because: s(v, "because"),
        caused_by: s(v, "caused_by"),
        about: v.get("about").cloned(),
        detail: v.get("detail").cloned(),
    }
}

fn delivery(v: &Py) -> DeliveryRecord {
    DeliveryRecord {
        id: req(v, "id"),
        execution: req(v, "execution"),
        conversation: s(v, "conversation"),
        participant: s(v, "participant"),
        runtime: s(v, "runtime"),
        mechanism: req(v, "mechanism"),
        at: f(v, "at"),
        material: v.get("material").cloned().unwrap_or(Py::None),
        behavioural_sources: v.get("behavioural_sources").cloned(),
        operation_ok: v.get("operation_ok").is_some_and(Py::truthy),
    }
}

fn table(name: &str) -> Table {
    match name {
        "entry" => Table::Entry,
        "operational" => Table::Operational,
        "delivery" => Table::Delivery,
        other => panic!("no table {other}"),
    }
}

/// One transaction; answers the ids written, or the refusal's code.
fn apply(tx: &mut Txn<'_>, ops: &[Py]) -> Result<Vec<String>, WriteError> {
    let mut ids = Vec::new();
    for op in ops {
        if let Some(v) = op.get("entry") {
            ids.push(tx.append_entry(&entry(v))?.id);
        } else if let Some(Py::List(vs)) = op.get("entries") {
            let recs: Vec<EntryRecord> = vs.iter().map(entry).collect();
            ids.extend(tx.append_entries(&recs)?.into_iter().map(|a| a.id));
        } else if let Some(v) = op.get("act") {
            ids.push(tx.append_act(&act(v))?.id);
        } else if let Some(v) = op.get("delivery") {
            ids.push(tx.append_delivery(&delivery(v))?.id);
        } else if let Some(v) = op.get("erase") {
            let targets: Vec<(Table, String)> = v
                .get("targets")
                .and_then(Py::as_list)
                .unwrap_or(&[])
                .iter()
                .map(|t| {
                    let pair = t.as_list().expect("a target is [table, id]");
                    (
                        table(pair[0].as_str().unwrap()),
                        pair[1].as_str().unwrap().to_owned(),
                    )
                })
                .collect();
            let done = tx.erase(&act(v.get("deletion").expect("a deletion act")), &targets)?;
            ids.push(format!("{}:{}:{}", done.act.id, done.rows, done.digest));
        } else {
            panic!("no such op: {}", op.dumps());
        }
    }
    Ok(ids)
}

fn code(error: &WriteError) -> String {
    match error {
        WriteError::NotWritable { code, .. } => (*code).to_owned(),
        WriteError::Unsure { .. } => "unsure".into(),
        WriteError::Erasure { .. } => "erasure".into(),
        WriteError::Sqlite { detail, .. } => format!("sqlite: {detail}"),
        other => format!("{other}"),
    }
}

const GROUPS: &str = "SELECT \
    (SELECT COUNT(*) FROM entry WHERE id GLOB 'ent-ffff0000[0-9a-f]*'), \
    (SELECT COUNT(*) FROM operational WHERE id GLOB 'opr-ffff0000[0-9a-f]*'), \
    (SELECT COUNT(*) FROM delivery WHERE id GLOB 'dlv-ffff0000[0-9a-f]*')";
const TAILS: [&str; 3] = [
    "SELECT prev_hash, hash FROM (SELECT seq, prev_hash, hash FROM entry ORDER BY seq DESC LIMIT 64) ORDER BY seq",
    "SELECT prev_hash, hash FROM (SELECT seq, prev_hash, hash FROM operational ORDER BY seq DESC LIMIT 64) ORDER BY seq",
    "SELECT prev_hash, hash FROM (SELECT seq, prev_hash, hash FROM delivery ORDER BY seq DESC LIMIT 64) ORDER BY seq",
];

#[derive(Default)]
struct Seen {
    snapshots: AtomicU64,
    torn_groups: AtomicU64,
    broken_tails: AtomicU64,
    busy: AtomicU64,
    distinct_positions: AtomicU64,
}

fn read_loop(reader: Arc<mentis_record::Reader>, stop: Arc<AtomicBool>, seen: Arc<Seen>) {
    let mut last = None;
    while !stop.load(Ordering::Relaxed) {
        let mut scope = match reader.read_scope(ReadClass::Foreground) {
            Ok(scope) => scope,
            Err(_) => {
                seen.busy.fetch_add(1, Ordering::Relaxed);
                std::thread::yield_now();
                continue;
            }
        };
        let position = scope.position();
        if last != Some(position) {
            seen.distinct_positions.fetch_add(1, Ordering::Relaxed);
            last = Some(position);
        }
        let mut counts = (0, 0, 0);
        let ok = scope.query(GROUPS, &[], &mut |row| {
            counts = (
                row.value(0)?.integer().unwrap_or(-1),
                row.value(1)?.integer().unwrap_or(-1),
                row.value(2)?.integer().unwrap_or(-1),
            );
            Ok(Flow::Stop)
        });
        if ok.is_err() {
            seen.busy.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if counts.0 != counts.1 || counts.1 != counts.2 {
            seen.torn_groups.fetch_add(1, Ordering::Relaxed);
        }
        for tail in TAILS {
            let mut prev: Option<String> = None;
            let mut broken = false;
            let _ = scope.query(tail, &[], &mut |row| {
                let p = row.value(0)?.text().map(str::to_owned);
                let h = row.value(1)?.text().map(str::to_owned);
                if let Some(before) = &prev
                    && p.as_deref() != Some(before.as_str())
                {
                    broken = true;
                }
                prev = h;
                Ok(Flow::Continue)
            });
            if broken {
                seen.broken_tails.fetch_add(1, Ordering::Relaxed);
            }
        }
        seen.snapshots.fetch_add(1, Ordering::Relaxed);
    }
}

fn write(root: &Path, ops: &Path, readers: usize) -> ExitCode {
    let text = std::fs::read_to_string(ops).expect("the ops file");
    let (writer, task) = match Writer::open(root, WriterConfig::default()) {
        Ok(opened) => opened,
        Err(why) => {
            eprintln!("write_sequence: {why}");
            return ExitCode::FAILURE;
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Seen::default());
    let mut threads = Vec::new();
    if readers > 0 {
        let reader = Arc::new(Brain::open(root).expect("a reader beside the writer"));
        for _ in 0..readers {
            let (r, st, se) = (Arc::clone(&reader), Arc::clone(&stop), Arc::clone(&seen));
            threads.push(std::thread::spawn(move || read_loop(r, st, se)));
        }
    }
    let started = std::time::Instant::now();
    let mut count = 0u64;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let cmd = pyjson::loads(line).expect("a line is JSON");
        let ops = cmd
            .get("tx")
            .and_then(Py::as_list)
            .expect("tx is a list")
            .to_vec();
        let got = writer.run(move |tx| apply(tx, &ops));
        let answer = match got {
            Ok(ids) => Py::Dict(vec![(
                "ok".into(),
                Py::List(ids.into_iter().map(Py::Str).collect()),
            )]),
            Err(error) => Py::Dict(vec![("refused".into(), Py::Str(code(&error)))]),
        };
        println!("{}", answer.dumps());
        count += 1;
    }
    let took = started.elapsed();
    stop.store(true, Ordering::Relaxed);
    for t in threads {
        let _ = t.join();
    }
    drop(writer);
    task.join();
    eprintln!(
        "{{\"transactions\": {count}, \"seconds\": {:.3}, \"readers\": {readers}, \
         \"snapshots\": {}, \"distinct_positions\": {}, \"torn_groups\": {}, \
         \"broken_tails\": {}, \"busy\": {}}}",
        took.as_secs_f64(),
        seen.snapshots.load(Ordering::Relaxed),
        seen.distinct_positions.load(Ordering::Relaxed),
        seen.torn_groups.load(Ordering::Relaxed),
        seen.broken_tails.load(Ordering::Relaxed),
        seen.busy.load(Ordering::Relaxed),
    );
    ExitCode::SUCCESS
}

fn verify(root: &Path) -> ExitCode {
    let reader = Brain::open(root).expect("the Brain opens");
    let report = Chains.verify_report(&reader).expect("the verifier runs");
    let tables: Vec<String> = report.tables.iter().map(|t| format!("{:?}", t)).collect();
    println!(
        "{{\"intact\": {}, \"tables\": {:?}}}",
        report.intact(),
        tables
    );
    if report.intact() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, root, ops] if cmd == "write" => write(Path::new(root), Path::new(ops), 0),
        [cmd, root, ops, flag, n] if cmd == "write" && flag == "--readers" => {
            write(Path::new(root), Path::new(ops), n.parse().expect("a count"))
        }
        [cmd, root] if cmd == "verify" => verify(Path::new(root)),
        _ => {
            eprintln!(
                "usage: write_sequence write <brain copy> <ops.jsonl> [--readers N] | verify <brain copy>"
            );
            ExitCode::from(2)
        }
    }
}
