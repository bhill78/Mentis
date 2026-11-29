//! The one write door (M2, `docs/rust/contracts/write-door.md`): while write families still live
//! in Python, Python's `Store` sends each of its transactions here, and the front's one
//! [`Writer`] commits it. On only with `MENTIS_WRITE_DOOR=rust`; removed at M7, when Python no
//! longer writes.
//!
//! `POST /private/write`, from loopback with the boot secret, like `/private/grants`.
//! `{"ready": true}` answers whether the door is open. `{"begin": {"wait_ms": n}}` asks for a
//! transaction: it is queued as one writer job, which takes the writer lock and `BEGIN IMMEDIATE`
//! as any job does. Once it has begun, the answer is `200 {"began": true}` and the connection
//! carries the transaction, as frames each way (4 bytes of big-endian length, then JSON): the
//! reads `Store` makes inside its transaction, its appends (rows as `Store` builds them; the
//! writer reads the chain head and hashes, byte for byte as `Store` would), an erasure, an index
//! catch-up, then `commit` or `rollback`. The transaction is tied to the connection: if it ends
//! first, the job rolls back. The commit's answer is the writer's own: committed, or not.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{
    ActRecord, Appended, DeliveryRecord, EntryRecord, Table, Txn, WriteError, Writer, WriterConfig,
    WriterTask,
};
use mentis_record::{Flow, Param, Value};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use super::answers::{self, Written};
use super::head::Head;

pub const WRITE_PATH: &str = "/private/write";
pub const DOOR_ENV: &str = "MENTIS_WRITE_DOOR";
/// A transaction whose caller sends nothing for this long is rolled back.
const IDLE: Duration = Duration::from_secs(300);
/// The largest begin body, and the largest frame (a Sources sweep's batch of entries).
const BEGIN_MOST: u64 = 64 * 1024;
const FRAME_MOST: usize = 256 * 1024 * 1024;

/// The front's one writer, when the door is on.
pub struct WriteDoor {
    writer: Writer,
    task: Mutex<Option<WriterTask>>,
}

impl WriteDoor {
    /// `Some` when `MENTIS_WRITE_DOOR=rust`; then a Brain that can't be opened for writing
    /// refuses the front's start, so there is never a second writer to fall back to.
    pub fn from_env(brain: &Path) -> Result<Option<WriteDoor>, String> {
        match std::env::var(DOOR_ENV).as_deref() {
            Ok("rust") => {}
            Ok("") | Ok("python") | Err(_) => return Ok(None),
            Ok(other) => return Err(format!("{DOOR_ENV}={other:?}: it is rust or python")),
        }
        let (writer, task) = Writer::open(brain, WriterConfig::default())
            .map_err(|why| format!("the write door can't open the Brain: {why}"))?;
        Ok(Some(WriteDoor {
            writer,
            task: Mutex::new(Some(task)),
        }))
    }

    /// Stops taking jobs once the handles are gone; the front's stop calls this last.
    pub fn close(&self) {
        if let Some(task) = self.task.lock().ok().and_then(|mut t| t.take()) {
            drop(task);
        }
    }

    pub fn writer(&self) -> &Writer {
        &self.writer
    }
}

fn dict(fields: Vec<(&str, Py)>) -> Py {
    Py::Dict(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

/// An error as Python's door client reads it, to raise what `Store` raises today.
fn error(e: &WriteError) -> Py {
    let (kind, code) = match e {
        WriteError::Sqlite { code, .. } => {
            // SQLITE_CONSTRAINT is sqlite3's IntegrityError; busy and locked, OperationalError
            let kind = match code & 0xff {
                19 => "integrity",
                5 | 6 => "busy",
                _ => "operational",
            };
            (kind, *code)
        }
        WriteError::NotWritable { .. } => ("not_writable", 0),
        WriteError::DeletionsNotHeld { .. } => ("deletions", 0),
        WriteError::WriterLockBusy | WriteError::QueueFull => ("busy", 0),
        WriteError::Unsure { .. } => ("unsure", 0),
        WriteError::Erasure { .. } => ("erasure", 0),
        WriteError::Cancelled => ("cancelled", 0),
        WriteError::Closed => ("closed", 0),
        WriteError::Panicked => ("panicked", 0),
        _ => ("refused", 0),
    };
    let message = match e {
        WriteError::Sqlite { detail, .. } => detail.clone(),
        other => other.to_string(),
    };
    let mut fields = vec![
        ("kind", Py::str(kind)),
        ("message", Py::Str(message)),
        ("code", Py::int(code)),
    ];
    if let WriteError::NotWritable {
        code,
        conversation,
        refused,
        error,
    } = e
    {
        fields.push((
            "refusal",
            dict(vec![
                ("error", Py::str(*error)),
                ("code", Py::str(*code)),
                ("conversation", Py::str(conversation.clone())),
                ("refused", Py::str(refused.clone())),
            ]),
        ));
    }
    dict(vec![("error", dict(fields))])
}

fn bad(detail: impl Into<String>) -> WriteError {
    WriteError::Refused {
        detail: detail.into(),
    }
}

fn text(v: &Py, k: &str) -> Option<String> {
    v.get(k).and_then(Py::as_str).map(str::to_owned)
}

fn need(v: &Py, k: &str) -> Result<String, WriteError> {
    text(v, k).ok_or_else(|| bad(format!("{k} is text")))
}

fn int(v: &Py, k: &str) -> Result<Option<i64>, WriteError> {
    match v.get(k) {
        None | Some(Py::None) => Ok(None),
        Some(Py::Int(d)) => d
            .parse()
            .map(Some)
            .map_err(|_| bad(format!("{k} is an integer"))),
        Some(Py::Bool(b)) => Ok(Some(i64::from(*b))),
        _ => Err(bad(format!("{k} is an integer"))),
    }
}

fn real(v: &Py, k: &str) -> Result<f64, WriteError> {
    match v.get(k) {
        Some(Py::Float(n)) => Ok(*n),
        Some(Py::Int(d)) => d.parse().map_err(|_| bad(format!("{k} is a number"))),
        _ => Err(bad(format!("{k} is a number"))),
    }
}

/// A JSON column as `Store` stored it, read back to the value the writer encodes again: the
/// writer stores only what comes back out byte for byte.
fn column(v: &Py, k: &str) -> Result<Py, WriteError> {
    let stored = need(v, k)?;
    let value = pyjson::loads(&stored).ok_or_else(|| WriteError::Unsure {
        detail: format!("{k} is JSON this writer can't read back as Python does"),
    })?;
    if pyjson::dump(&value) != stored {
        return Err(WriteError::Unsure {
            detail: format!("{k} would not be stored byte for byte as Store has it"),
        });
    }
    Ok(value)
}

fn entry_of(f: &Py) -> Result<EntryRecord, WriteError> {
    Ok(EntryRecord {
        id: need(f, "id")?,
        family: need(f, "family")?,
        def_name: text(f, "def_name"),
        def_version: int(f, "def_version")?,
        body: column(f, "body")?,
        attributed_to: need(f, "attributed_to")?,
        written_by: text(f, "written_by"),
        recorded_at: real(f, "recorded_at")?,
        origin: text(f, "origin"),
        link_from: text(f, "link_from"),
        link_to: text(f, "link_to"),
        link_relation: text(f, "link_relation"),
        link_relation_version: int(f, "link_relation_version")?,
    })
}

/// `append_operational`'s row: `about` and `detail` already `_dump`ed by `Store`.
fn act_of(r: &Py) -> Result<ActRecord, WriteError> {
    Ok(ActRecord {
        id: need(r, "id")?,
        at: real(r, "at")?,
        actor: need(r, "actor")?,
        act: need(r, "act")?,
        conversation: text(r, "conversation"),
        turn: text(r, "turn"),
        execution: text(r, "execution"),
        runtime: text(r, "runtime"),
        because: text(r, "because"),
        caused_by: text(r, "caused_by"),
        about: Some(column(r, "about")?),
        detail: Some(column(r, "detail")?),
    })
}

/// A deletion record as `Store.erase` is handed it: values, not stored text.
fn deletion_of(r: &Py) -> Result<ActRecord, WriteError> {
    Ok(ActRecord {
        id: need(r, "id")?,
        at: real(r, "at")?,
        actor: need(r, "actor")?,
        act: need(r, "act")?,
        conversation: text(r, "conversation"),
        turn: text(r, "turn"),
        execution: text(r, "execution"),
        runtime: text(r, "runtime"),
        because: text(r, "because"),
        caused_by: text(r, "caused_by"),
        about: r.get("about").cloned(),
        detail: r.get("detail").cloned(),
    })
}

fn delivery_of(r: &Py) -> Result<DeliveryRecord, WriteError> {
    Ok(DeliveryRecord {
        id: need(r, "id")?,
        execution: need(r, "execution")?,
        conversation: text(r, "conversation"),
        participant: text(r, "participant"),
        runtime: text(r, "runtime"),
        mechanism: need(r, "mechanism")?,
        at: real(r, "at")?,
        material: column(r, "material")?,
        behavioural_sources: Some(column(r, "behavioural_sources")?),
        operation_ok: int(r, "operation_ok")?.unwrap_or(0) != 0,
    })
}

fn appended(a: &Appended) -> Py {
    dict(vec![
        ("id", Py::str(a.id.clone())),
        ("seq", Py::int(a.seq)),
        ("prev_hash", Py::str(a.prev_hash.clone())),
        ("hash", Py::str(a.hash.clone())),
    ])
}

fn table_of(name: &str) -> Result<Table, WriteError> {
    match name {
        "entry" => Ok(Table::Entry),
        "operational" => Ok(Table::Operational),
        "delivery" => Ok(Table::Delivery),
        other => Err(bad(format!("no table {other}"))),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// One op inside the transaction.
fn run_op(tx: &mut Txn<'_>, op: &Py) -> Result<Py, WriteError> {
    let ok = |fields: Vec<(&str, Py)>| Ok(dict(fields));
    // `"guard": true`: the caller's write guard is the Conversations' own `Guard`, which the
    // writer asks for it (the same rules, `write/guard.rs`); otherwise the caller asked its own
    tx.set_erasing(!matches!(op.get("guard"), Some(Py::Bool(true))));
    match op.get("op").and_then(Py::as_str) {
        Some("query") => {
            let sql = need(op, "sql")?;
            let given = op
                .get("params")
                .and_then(Py::as_list)
                .unwrap_or(&[])
                .to_vec();
            let mut texts = Vec::new();
            for p in &given {
                if let Py::Str(t) = p {
                    texts.push(t.clone());
                }
            }
            let mut at_text = 0;
            let mut params = Vec::with_capacity(given.len());
            for p in &given {
                params.push(match p {
                    Py::None => Param::Null,
                    Py::Bool(b) => Param::Integer(i64::from(*b)),
                    Py::Int(d) => Param::Integer(
                        d.parse()
                            .map_err(|_| bad("an integer parameter past 64 bits"))?,
                    ),
                    Py::Float(n) => Param::Real(*n),
                    Py::Str(_) => {
                        at_text += 1;
                        Param::Text(&texts[at_text - 1])
                    }
                    _ => return Err(bad("a parameter this door doesn't carry")),
                });
            }
            let mut rows = Vec::new();
            let mut broken = None;
            let columns = tx.query_text(&sql, &params, &mut |row| {
                let mut out = Vec::with_capacity(row.column_count());
                for at in 0..row.column_count() {
                    out.push(match row.value(at)? {
                        Value::Null => Py::None,
                        Value::Integer(n) => Py::int(n),
                        Value::Real(n) => Py::Float(n),
                        Value::Text(t) => match std::str::from_utf8(t) {
                            Ok(t) => Py::str(t),
                            Err(_) => {
                                broken = Some("a text column that isn't UTF-8");
                                Py::None
                            }
                        },
                        Value::Blob(b) => dict(vec![("$blob", Py::Str(hex(b)))]),
                    });
                }
                rows.push(Py::List(out));
                Ok(Flow::Continue)
            })?;
            if let Some(why) = broken {
                return Err(WriteError::Unsure { detail: why.into() });
            }
            ok(vec![
                (
                    "columns",
                    Py::List(columns.into_iter().map(Py::Str).collect()),
                ),
                ("rows", Py::List(rows)),
            ])
        }
        Some("entries") => {
            let rows = op
                .get("rows")
                .and_then(Py::as_list)
                .ok_or_else(|| bad("rows"))?;
            let recs = rows.iter().map(entry_of).collect::<Result<Vec<_>, _>>()?;
            let done = tx.append_entries(&recs)?;
            ok(vec![(
                "appended",
                Py::List(done.iter().map(appended).collect()),
            )])
        }
        Some("act") => {
            let done = tx.append_act(&act_of(op.get("row").ok_or_else(|| bad("row"))?)?)?;
            ok(vec![("appended", Py::List(vec![appended(&done)]))])
        }
        Some("delivery") => {
            let done =
                tx.append_delivery(&delivery_of(op.get("row").ok_or_else(|| bad("row"))?)?)?;
            ok(vec![("appended", Py::List(vec![appended(&done)]))])
        }
        Some("erase") => {
            let deletion = deletion_of(op.get("deletion").ok_or_else(|| bad("deletion"))?)?;
            let mut targets = Vec::new();
            for t in op.get("targets").and_then(Py::as_list).unwrap_or(&[]) {
                let pair = t
                    .as_list()
                    .filter(|p| p.len() == 2)
                    .ok_or_else(|| bad("a target"))?;
                let (Some(table), Some(id)) = (pair[0].as_str(), pair[1].as_str()) else {
                    return Err(bad("a target is [table, id]"));
                };
                targets.push((table_of(table)?, id.to_owned()));
            }
            let done = tx.erase(&deletion, &targets)?;
            let planned = done
                .planned
                .iter()
                .map(|(t, id, h, r)| {
                    Py::List(vec![
                        Py::str(t.name()),
                        Py::str(id.clone()),
                        Py::str(h.clone()),
                        Py::str(r.clone()),
                    ])
                })
                .collect();
            ok(vec![
                ("act", appended(&done.act)),
                ("rows", Py::int(done.rows)),
                ("digest", Py::Str(done.digest)),
                ("planned", Py::List(planned)),
            ])
        }
        Some("catch_up") => ok(vec![("rows", Py::int(tx.catch_up_index()?))]),
        Some("rebuild_index") => ok(vec![("rows", Py::int(tx.rebuild_index()?))]),
        other => Err(bad(format!("no op {other:?}"))),
    }
}

fn frame(value: &Py) -> Vec<u8> {
    let body = value.dumps();
    let mut out = (body.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(body.as_bytes());
    out
}

fn json_answer(value: &Py, closes: bool) -> Written {
    answers::send_json(200, &value.dumps(), false, closes)
}

/// `POST /private/write`, past the loopback and secret checks.
pub(super) async fn serve(
    client: &mut TcpStream,
    head: &Head,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    door: &WriteDoor,
) -> Written {
    let declared = head.content_length_if_framed();
    if declared == 0 && !head.has_value("Transfer-Encoding") {
        // the launcher's probe: an empty POST asks only whether the door is open
        return json_answer(&dict(vec![("ready", Py::Bool(true))]), true);
    }
    if head.has_value("Transfer-Encoding") || declared > BEGIN_MOST {
        return answers::send_json(400, "{\"error\": \"a malformed write\"}", false, true);
    }
    let length = declared as usize;
    if !super::door::read_body(client, buffer, length).await {
        return answers::send_json(400, "{\"error\": \"a malformed write\"}", false, true);
    }
    let body: Vec<u8> = buffer.drain(..length).collect();
    *still_unread = false;
    let Some(asked) = std::str::from_utf8(&body).ok().and_then(pyjson::loads) else {
        return answers::send_json(400, "{\"error\": \"a malformed write\"}", false, true);
    };
    if asked.get("ready").is_some() {
        return json_answer(&dict(vec![("ready", Py::Bool(true))]), true);
    }
    if let Some(backup) = asked.get("backup") {
        return backup_through_writer(door, backup).await;
    }
    let Some(begin) = asked.get("begin") else {
        return answers::send_json(400, "{\"error\": \"a malformed write\"}", false, true);
    };
    // a transaction for another Brain is never written into this one
    if begin.get("corpus_id").and_then(Py::as_str) != Some(door.writer.corpus_id()) {
        let answer = dict(vec![(
            "error",
            dict(vec![
                ("kind", Py::str("wrong_brain")),
                (
                    "message",
                    Py::str("this front's writer serves another Brain"),
                ),
                ("code", Py::int(0)),
            ]),
        )]);
        return json_answer(&answer, true);
    }
    let wait = match begin.get("wait_ms") {
        Some(Py::Int(d)) => Duration::from_millis(d.parse().unwrap_or(5000)),
        Some(Py::Float(n)) if *n >= 0.0 => Duration::from_secs_f64(*n / 1000.0),
        _ => Duration::from_millis(5000),
    };
    lease(client, buffer, door, wait).await
}

/// A frame read straight off the socket by the writer task: `None` at the end of the
/// connection, a broken frame, or the transaction's idle limit.
fn read_frame_blocking(sock: &mut std::net::TcpStream, buffer: &mut Vec<u8>) -> Option<Py> {
    use std::io::Read;
    let mut chunk = [0u8; 64 * 1024];
    while buffer.len() < 4 {
        match sock.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
        }
    }
    let length = u32::from_be_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;
    if length > FRAME_MOST {
        return None;
    }
    while buffer.len() < 4 + length {
        match sock.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
        }
    }
    let body: Vec<u8> = buffer.drain(..4 + length).skip(4).collect();
    pyjson::loads(std::str::from_utf8(&body).ok()?)
}

/// The connection's socket, for the writer task to read and answer directly while the
/// transaction lasts: one hop per op rather than three. The front's own task waits for the job
/// and doesn't touch the socket meanwhile.
fn borrowed_socket(client: &TcpStream) -> std::io::Result<std::net::TcpStream> {
    #[cfg(unix)]
    let owned = {
        use std::os::fd::AsFd;
        std::net::TcpStream::from(client.as_fd().try_clone_to_owned()?)
    };
    #[cfg(windows)]
    let owned = {
        use std::os::windows::io::AsSocket;
        std::net::TcpStream::from(client.as_socket().try_clone_to_owned()?)
    };
    Ok(owned)
}

/// How a transaction's job ended, as the front's task reads it.
enum Ended {
    Commit,
    Rollback,
    /// The connection ended, or broke, first.
    Gone,
}

/// `{"backup": {"path": ..., "corpus_id": ...}}`: `Writer::backup_to`, in steps between jobs.
async fn backup_through_writer(door: &WriteDoor, asked: &Py) -> Written {
    if asked.get("corpus_id").and_then(Py::as_str) != Some(door.writer.corpus_id()) {
        let answer = dict(vec![(
            "error",
            dict(vec![
                ("kind", Py::str("wrong_brain")),
                (
                    "message",
                    Py::str("this front's writer serves another Brain"),
                ),
                ("code", Py::int(0)),
            ]),
        )]);
        return json_answer(&answer, true);
    }
    let Some(path) = asked
        .get("path")
        .and_then(Py::as_str)
        .map(std::path::PathBuf::from)
    else {
        return answers::send_json(400, "{\"error\": \"a malformed write\"}", false, true);
    };
    let writer = door.writer.clone();
    let done = tokio::task::spawn_blocking(move || writer.backup_to(&path)).await;
    let answer = match done {
        Ok(Ok(done)) => dict(vec![(
            "backup",
            dict(vec![
                ("pages", Py::int(done.pages)),
                ("steps", Py::int(done.steps)),
                ("millis", Py::int(done.millis)),
            ]),
        )]),
        Ok(Err(e)) => error(&e),
        Err(_) => error(&WriteError::Panicked),
    };
    json_answer(&answer, true)
}

async fn lease(
    client: &mut TcpStream,
    buffer: &mut Vec<u8>,
    door: &WriteDoor,
    wait: Duration,
) -> Written {
    let gone = || Written {
        bytes: Vec::new(),
        closes: true,
    };
    let Ok(mut sock) = borrowed_socket(client) else {
        return json_answer(&error(&WriteError::Closed), true);
    };
    let carried = std::mem::take(buffer);
    // who moves first: the job, saying it began, or this task, giving up on it
    let turn: std::sync::Arc<Mutex<Option<bool>>> = std::sync::Arc::new(Mutex::new(None));
    let job_turn = std::sync::Arc::clone(&turn);
    let pending = door.writer.submit(move |tx| {
        {
            let mut t = job_turn.lock().unwrap_or_else(|p| p.into_inner());
            if *t == Some(false) {
                return Err(WriteError::Cancelled);
            }
            *t = Some(true);
        }
        let mut leftover = carried;
        let ended = (|| {
            use std::io::Write;
            if sock.set_nonblocking(false).is_err() || sock.set_read_timeout(Some(IDLE)).is_err() {
                return Ended::Gone;
            }
            let began = json_answer(&dict(vec![("began", Py::Bool(true))]), false);
            if sock.write_all(&began.bytes).is_err() {
                return Ended::Gone;
            }
            loop {
                let Some(op) = read_frame_blocking(&mut sock, &mut leftover) else {
                    return Ended::Gone;
                };
                match op.get("op").and_then(Py::as_str) {
                    Some("commit") => return Ended::Commit,
                    Some("rollback") => return Ended::Rollback,
                    _ => {
                        let answer = run_op(tx, &op).unwrap_or_else(|e| error(&e));
                        if sock.write_all(&frame(&answer)).is_err() {
                            return Ended::Gone;
                        }
                    }
                }
            }
        })();
        let _ = sock.set_read_timeout(None);
        let _ = sock.set_nonblocking(true);
        match ended {
            Ended::Commit => Ok((Ended::Commit, leftover)),
            Ended::Rollback => Err(WriteError::Refused {
                detail: "rolled back by its caller".into(),
            }),
            Ended::Gone => Err(WriteError::Refused {
                detail: "the transaction's caller went away".into(),
            }),
        }
    });
    let pending = match pending {
        Ok(pending) => pending,
        Err(e) => return json_answer(&error(&e), true),
    };
    // Wait for the job, giving up on it if it hasn't begun within `wait`.
    let waiting = tokio::task::spawn_blocking(move || pending.wait());
    tokio::pin!(waiting);
    let ended = tokio::select! {
        done = &mut waiting => done,
        () = tokio::time::sleep(wait) => {
            let gave_up = {
                let mut t = turn.lock().unwrap_or_else(|p| p.into_inner());
                if t.is_none() {
                    *t = Some(false);
                    true
                } else {
                    false
                }
            };
            if gave_up {
                // not begun: the job will skip itself, as "database is locked" would
                return json_answer(&error(&WriteError::WriterLockBusy), true);
            }
            waiting.await
        }
    };
    let begun = turn.lock().map(|t| *t == Some(true)).unwrap_or(false);
    let ended = match ended {
        Ok(got) => got,
        Err(_) => Err(WriteError::Panicked),
    };
    if !begun {
        // the job ended before it began: the ledger, the lock, a closed writer
        let e = ended.err().unwrap_or(WriteError::Closed);
        return json_answer(&error(&e), true);
    }
    let answer = match ended {
        Ok((_, leftover)) => {
            *buffer = leftover;
            dict(vec![("committed", Py::Bool(true))])
        }
        Err(WriteError::Refused { detail }) if detail == "rolled back by its caller" => {
            dict(vec![("rolled_back", Py::Bool(true))])
        }
        Err(WriteError::Refused { detail }) if detail == "the transaction's caller went away" => {
            return gone();
        }
        Err(e) => error(&e),
    };
    // tests only: the commit's answer lost on its way back (`tests/test_m2_write_door.py`)
    #[cfg(feature = "write-door-probe")]
    if answer.get("committed").is_some()
        && std::env::var_os("MENTIS_WRITE_DOOR_PROBE_LOSE_COMMIT").is_some()
    {
        return gone();
    }
    // the socket back in the mode the front's task needs, whatever the job left it in
    if let Ok(s) = borrowed_socket(client) {
        let _ = s.set_nonblocking(true);
    }
    // the connection stays, for this caller's next transaction
    let written = client.write_all(&frame(&answer)).await.is_ok();
    Written {
        bytes: Vec::new(),
        closes: !written,
    }
}
