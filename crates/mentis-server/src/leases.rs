//! `claim_resource`, `release_resource` and `resources` as the agent door answers them:
//! `mentis.operational.leases` and the door around it (`worker._resource_operation`, `opkeys`,
//! `refusal.body`), byte for byte, on the M2 writer (M3).
//!
//! **The lease view is scoped, not a projection of the whole record.** A lease lives at most
//! `TTL_MAX` past its claim, so only lease acts recorded since `now - TTL_MAX` (less a day for clocks)
//! can hold or end one. The position where that window starts is found by bisecting `seq` (the rowid,
//! one indexed point read a step), and the window's lease acts are read by `idx_operational_act`
//! (schema 0003). Python's projection, rebuilt from every lease act ever, holds exactly the same
//! leases: one claimed before the window has expired, and an end that names it changes nothing.
//!
//! **A hand-started session's lease** holds while its session has not ended (the record's
//! `manual-session-ended`) and the server holds a grant for it ([`World::session_held`], the
//! front's current copy of Python's grant table). A session with no end and no grant known here is
//! Python's to judge: that copy can say a grant is held, never that none is.
//!
//! **What this can't be sure Python would say, it forwards before writing anything:** a Windows-form
//! path (Python resolves it with `realpath` on the server's own filesystem); such a session's lease;
//! words with a `repr` this can't spell; an argument spelled in a way `int()` or `str()` would read
//! and this doesn't.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::opkeys::{self, Call, Keyed};
use mentis_record::write::{ActRecord, Txn, WriteError};
use mentis_record::{Flow, Param};

pub const CLAIMED: &str = "resource-claimed";
pub const RELEASED: &str = "resource-released";
const STARTED: &str = "execution-started";
const KINDS: [&str; 4] = ["worktree", "path", "port", "service"];
const PATH_KINDS: [&str; 2] = ["worktree", "path"];
const TTL_DEFAULT: i64 = 1800;
const TTL_MAX: i64 = 14400;
/// How far before `now - TTL_MAX` the window starts, for acts whose clock ran behind their order.
const CLOCK_SLACK: f64 = 86_400.0;

const RECOVERY: [&str; 4] = [
    "wait until the holder's lease ends (its run ends, it releases, or the lease expires) and \
     claim again",
    "ask the holder (named above) to release it -- e.g. in the Conversation it works in",
    "use another worktree, path, port or service and claim that instead",
    "call `resources` to see every live lease",
];
const CLAIM_NOTE: &str = "a lease is a statement to other agents, not a lock: it ends when your \
     run ends, when you release it, or at its expiry. Claim again to renew it.";
const LISTING_NOTE: &str =
    "leases other agents hold; claim before using a worktree, path, port or service exclusively";

/// Python answers this one: nothing was written.
#[derive(Debug, PartialEq)]
pub struct Forward(pub &'static str);

/// What the door sends.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub status: u16,
    pub body: Py,
}

/// Who the grant acts as: the mirror's identity. Routing only; nothing here widens it.
#[derive(Clone, Debug)]
pub struct Holder {
    pub participant: String,
    pub execution: Option<String>,
    pub runtime: Option<String>,
    /// The execution node the holder's run is on; `None` is `local`. A path is meaningful only on
    /// its node, so leases on two nodes never overlap.
    pub node: Option<String>,
    /// A hand-started session's grant (`manual-session`): its lease names no run and says
    /// `session`.
    pub session: bool,
}

/// The execution node the front's own MARS is.
const LOCAL_NODE: &str = "local";

impl Holder {
    fn node(&self) -> &str {
        self.node.as_deref().unwrap_or(LOCAL_NODE)
    }
}

/// What the job needs from outside the record: the clock, and fresh act ids (`_new_id("opr")`).
pub struct World<'a> {
    pub now: f64,
    pub new_id: &'a mut dyn FnMut() -> String,
    /// Whether the server holds a hand-started session's grant naming this execution. `false`
    /// is "not known here" (`front::grants::State::session_held`), never "none".
    pub session_held: &'a dyn Fn(&str) -> bool,
}

// -- reading, through the job's transaction or a read scope -------------------------------------

/// A statement source: `Txn::query` inside a write job.
pub trait Reads {
    fn rows(
        &mut self,
        sql: &'static str,
        params: &[Param<'_>],
        each: &mut dyn FnMut(&dyn mentis_record::Row) -> Result<Flow, mentis_record::RecordError>,
    ) -> Result<(), WriteError>;
}

impl Reads for Txn<'_> {
    fn rows(
        &mut self,
        sql: &'static str,
        params: &[Param<'_>],
        each: &mut dyn FnMut(&dyn mentis_record::Row) -> Result<Flow, mentis_record::RecordError>,
    ) -> Result<(), WriteError> {
        self.query(sql, params, each)
    }
}

fn first_i64(
    r: &mut dyn Reads,
    sql: &'static str,
    params: &[Param<'_>],
) -> Result<Option<i64>, WriteError> {
    let mut got = None;
    r.rows(sql, params, &mut |row| {
        got = row.value(0)?.integer();
        Ok(Flow::Stop)
    })?;
    Ok(got)
}

/// The first `seq` whose act is at or after `since`: bisected over the rowid, one point read a step.
fn window_start(r: &mut dyn Reads, since: f64) -> Result<i64, WriteError> {
    const MAX: &str = "SELECT MAX(seq) FROM operational";
    const AT_FROM: &str = "SELECT at, seq FROM operational WHERE seq >= ?1 ORDER BY seq LIMIT 1";
    let Some(top) = first_i64(r, MAX, &[])? else {
        return Ok(0);
    };
    let (mut lo, mut hi) = (0i64, top + 1);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let mut at = None;
        let mut seq = None;
        r.rows(AT_FROM, &[Param::Integer(mid)], &mut |row| {
            at = match row.value(0)? {
                mentis_record::Value::Real(f) => Some(f),
                mentis_record::Value::Integer(n) => Some(n as f64),
                _ => None,
            };
            seq = row.value(1)?.integer();
            Ok(Flow::Stop)
        })?;
        match (at, seq) {
            (Some(at), Some(_)) if at < since => lo = mid + 1,
            _ => hi = mid,
        }
    }
    Ok(lo)
}

/// One lease as `_Projection._apply` keeps it.
#[derive(Clone, Debug)]
struct Lease {
    lease: String,
    kind: Option<String>,
    name: Option<String>,
    key: Option<String>,
    mode: Option<String>,
    purpose: Py,
    participant: String,
    execution: Option<String>,
    run: Option<String>,
    session: bool,
    since: f64,
    expires: f64,
    /// `detail.node`; absent is `local`.
    node: String,
}

fn text_of(v: Option<&Py>) -> Option<String> {
    v.and_then(Py::as_str).map(str::to_owned)
}

/// The leases not yet released, renewed or expired: the projection over the window, sorted as
/// `live` sorts them.
fn leases(r: &mut dyn Reads, now: f64) -> Result<Result<Vec<Lease>, Forward>, WriteError> {
    let mut held = match projection(r, now)? {
        Ok(held) => held,
        Err(f) => return Ok(Err(f)),
    };
    // Python's dict keeps the first claim's place; `sorted(..., key=since)` is stable on it.
    held.sort_by(|a, b| a.since.total_cmp(&b.since));
    Ok(Ok(held))
}

/// `_Projection.refresh().values()`: the leases not yet released, renewed or expired, in the
/// dict's order (each claim's place in the record).
fn projection(r: &mut dyn Reads, now: f64) -> Result<Result<Vec<Lease>, Forward>, WriteError> {
    const LEASE_ACTS: &str = "SELECT id, at, actor, act, execution, about, detail FROM operational \
         WHERE act IN ('resource-claimed', 'resource-released') AND seq >= ?1 ORDER BY seq";
    let start = window_start(r, now - TTL_MAX as f64 - CLOCK_SLACK)?;
    let mut held: Vec<Lease> = Vec::new();
    let mut odd = false;
    r.rows(LEASE_ACTS, &[Param::Integer(start)], &mut |row| {
        let text = |i| row.value(i).map(|v| v.text().map(str::to_owned));
        let (Some(id), Some(actor), Some(act)) = (text(0)?, text(2)?, text(3)?) else {
            odd = true;
            return Ok(Flow::Stop);
        };
        let at = match row.value(1)? {
            mentis_record::Value::Real(f) => f,
            mentis_record::Value::Integer(n) => n as f64,
            _ => {
                odd = true;
                return Ok(Flow::Stop);
            }
        };
        let about = text(5)?.and_then(|t| pyjson::loads(&t));
        let detail = text(6)?.and_then(|t| pyjson::loads(&t));
        let (Some(about), Some(detail)) = (about, detail) else {
            odd = true;
            return Ok(Flow::Stop);
        };
        if act == CLAIMED {
            if let Some(renews) = detail.get("renews").and_then(Py::as_list) {
                let gone: Vec<&str> = renews.iter().filter_map(Py::as_str).collect();
                held.retain(|l| !gone.contains(&l.lease.as_str()));
            }
            let ttl = match detail.get("ttl_s") {
                Some(Py::Int(d)) if d != "0" => d.parse::<f64>().unwrap_or(f64::NAN),
                Some(Py::Float(f)) if *f != 0.0 => *f,
                None | Some(Py::None) | Some(Py::Int(_)) | Some(Py::Float(_)) => TTL_DEFAULT as f64,
                _ => f64::NAN,
            };
            if ttl.is_nan() {
                odd = true;
                return Ok(Flow::Stop);
            }
            held.retain(|l| l.lease != id);
            held.push(Lease {
                lease: id,
                kind: text_of(detail.get("kind")),
                name: text_of(detail.get("name")),
                key: text_of(detail.get("key")),
                mode: text_of(detail.get("mode")),
                purpose: detail.get("purpose").cloned().unwrap_or(Py::None),
                participant: actor,
                execution: text(4)?,
                run: text_of(detail.get("run")),
                session: detail.get("session").is_some_and(Py::truthy),
                since: at,
                expires: at + ttl,
                node: text_of(detail.get("node")).unwrap_or_else(|| LOCAL_NODE.to_owned()),
            });
        } else if let Some(gone) = about.as_list() {
            let gone: Vec<&str> = gone.iter().filter_map(Py::as_str).collect();
            held.retain(|l| !gone.contains(&l.lease.as_str()));
        }
        Ok(Flow::Continue)
    })?;
    if odd {
        return Ok(Err(Forward("a lease act this can't read")));
    }
    held.retain(|l| l.expires > now);
    Ok(Ok(held))
}

/// `leases.end_session(cv, execution)`, inside the job that records the session's end: one
/// `resource-released` of every lease the session `execution` holds outside a run, or nothing.
/// The leases it ended. A lease act this can't read releases nothing, as Python's hook, which never
/// raises, releases nothing then; such a lease still stops holding, because the session's end is
/// recorded (`holds`).
pub fn end_session(
    tx: &mut Txn<'_>,
    execution: &str,
    now: f64,
    new_id: &mut dyn FnMut() -> String,
) -> Result<Vec<String>, WriteError> {
    if execution.is_empty() {
        return Ok(Vec::new());
    }
    let Ok(view) = projection(tx, now)? else {
        return Ok(Vec::new());
    };
    let mine: Vec<Lease> = view
        .into_iter()
        .filter(|l| {
            l.execution.as_deref() == Some(execution) && l.run.as_deref().is_none_or(str::is_empty)
        })
        .collect();
    let Some(first) = mine.first() else {
        return Ok(Vec::new());
    };
    let ids: Vec<String> = mine.iter().map(|l| l.lease.clone()).collect();
    let resources = mine
        .iter()
        .map(|l| {
            pyjson::dict([
                ("kind", Py::opt_str(l.kind.as_deref())),
                ("name", Py::opt_str(l.key.as_deref())),
            ])
        })
        .collect();
    tx.append_act(&ActRecord {
        id: new_id(),
        at: now,
        actor: first.participant.clone(),
        act: RELEASED.into(),
        conversation: None,
        turn: None,
        execution: Some(execution.to_owned()),
        runtime: None,
        because: Some("the holder's session ended".into()),
        caused_by: None,
        about: Some(Py::List(ids.iter().map(Py::str).collect())),
        detail: Some(pyjson::dict([
            ("reason", Py::str("session-ended")),
            ("resources", Py::List(resources)),
        ])),
    })?;
    Ok(ids)
}

/// A run's end, by the run it was caused by.
const RUN_ENDED: &str = "SELECT 1 FROM operational WHERE caused_by = ?1 \
     AND +act IN ('result-returned', 'delivery-failed', 'result-recovered') LIMIT 1";
/// A hand-started session's end, by its execution.
const SESSION_ENDED: &str = "SELECT 1 FROM operational WHERE execution = ?1 \
     AND +act = 'manual-session-ended' LIMIT 1";
/// An execution's newest run.
const NEWEST_START: &str = "SELECT id FROM operational WHERE execution = ?1 AND act = ?2 \
     ORDER BY seq DESC LIMIT 1";

/// The statements this module adds to the door's plan guard.
pub const STATEMENTS: [&str; 3] = [RUN_ENDED, SESSION_ENDED, NEWEST_START];

/// `_holds`: whether a lease still holds beyond its TTL and releases, or a forward where only
/// Python's grant table says.
fn holds(
    r: &mut dyn Reads,
    lease: &Lease,
    session_held: &dyn Fn(&str) -> bool,
) -> Result<Result<bool, Forward>, WriteError> {
    if let Some(run) = lease.run.as_deref().filter(|run| !run.is_empty()) {
        return Ok(Ok(first_i64(r, RUN_ENDED, &[Param::Text(run)])?.is_none()));
    }
    if !lease.session {
        return Ok(Ok(true));
    }
    if let Some(execution) = lease.execution.as_deref().filter(|e| !e.is_empty()) {
        if first_i64(r, SESSION_ENDED, &[Param::Text(execution)])?.is_some() {
            return Ok(Ok(false));
        }
        if session_held(execution) {
            return Ok(Ok(true));
        }
    }
    Ok(Err(Forward("a session's lease no grant is known for here")))
}

fn current_run(r: &mut dyn Reads, execution: Option<&str>) -> Result<Option<String>, WriteError> {
    let Some(execution) = execution.filter(|e| !e.is_empty()) else {
        return Ok(None);
    };
    let mut got = None;
    r.rows(
        NEWEST_START,
        &[Param::Text(execution), Param::Text(STARTED)],
        &mut |row| {
            got = row.value(0)?.text().map(str::to_owned);
            Ok(Flow::Stop)
        },
    )?;
    Ok(got)
}

// -- told to a run ------------------------------------------------------------------------------------

/// `leases.prompt_lines`: what a run is told of OTHER live work's leases inside its workspace on
/// its node, or "". A hand-started session's lease is told as held until the record holds its
/// session's end: no grant table is asked here (Python's `held=None`), and a claim on it answers
/// whether it still holds.
pub fn prompt_note(
    writer: &mentis_record::write::Writer,
    workspace: &str,
    node: &str,
    execution: &str,
    now: f64,
) -> Result<String, String> {
    let Ok(key) = normalize("path", Some(&Py::str(workspace))) else {
        return Ok(String::new());
    };
    let (node, execution) = (node.to_owned(), execution.to_owned());
    let held = writer
        .run(move |tx| {
            let Ok(view) = leases(tx, now)? else {
                return Ok(None);
            };
            let mut held = Vec::new();
            for lease in view {
                let inside = lease
                    .kind
                    .as_deref()
                    .is_some_and(|kind| matches!(kind, "worktree" | "path"))
                    && lease.node == node
                    && lease.execution.as_deref() != Some(&execution)
                    && overlaps("path", &key, lease.kind.as_deref(), lease.key.as_deref());
                if inside && holds(tx, &lease, &|_| true)?.unwrap_or(true) {
                    held.push(lease);
                }
            }
            Ok(Some(held))
        })
        .map_err(|error| format!("the leases a run is told of could not be read: {error}"))?;
    let Some(held) = held else {
        return Err("a lease act this can't read".into());
    };
    if held.is_empty() {
        return Ok(String::new());
    }
    let mut lines = Vec::new();
    for lease in held {
        let purpose = if lease.purpose.truthy() {
            lease
                .purpose
                .as_str()
                .ok_or("a lease's purpose that isn't text")?
        } else {
            "no purpose given"
        };
        lines.push(format!(
            "- {} {} -- {}, held by {} for \"{purpose}\", since {}, expires {}",
            lease.kind.as_deref().unwrap_or("None"),
            lease.key.as_deref().unwrap_or("None"),
            lease.mode.as_deref().unwrap_or("None"),
            holder_words(&lease),
            when(lease.since),
            when(lease.expires),
        ));
    }
    Ok(format!(
        "\n\n---\nShared resources: other live work holds leases inside this workspace \
         ({workspace}):\n{}\nDo not build, test or change files inside an exclusively held \
         resource. Before using a worktree, path, port or test server exclusively, claim it with \
         `claim_resource`; a conflicting claim is refused with its holder. Use another worktree or \
         port if one is held.",
        lines.join("\n")
    ))
}

// -- Python's words ---------------------------------------------------------------------------------

fn repr(text: &str) -> Result<String, Forward> {
    pyjson::repr(text).ok_or(Forward("a repr this can't spell"))
}

/// `time.strftime("%Y-%m-%d %H:%M:%S UTC", time.gmtime(at))`.
pub fn when(at: f64) -> String {
    let secs = at.floor() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn words(why: &str, recovery: &[String], who: Option<&str>) -> String {
    let mut out = vec![format!("{}.", why.trim_end_matches('.'))];
    if !recovery.is_empty() {
        out.push(format!("What you can do instead: {}.", recovery.join("; ")));
    }
    if let Some(who) = who.filter(|w| !w.is_empty()) {
        out.push(format!("Who can lift this: {}.", who.trim_end_matches('.')));
    }
    out.join(" ")
}

/// A plain `NotPermitted(words)`: `{error, kind}`.
pub(crate) fn plain_refusal(text: String) -> Answer {
    Answer {
        status: 403,
        body: pyjson::dict([
            ("error", Py::str(text)),
            ("kind", Py::str("PermissionError")),
        ]),
    }
}

/// `NotPermitted(op, boundary, why, recovery, who)` and `refusal.body`.
pub(crate) fn structured(
    op: &str,
    boundary: &str,
    why: String,
    recovery: Vec<String>,
    who: Option<String>,
) -> Answer {
    let text = words(&why, &recovery, who.as_deref());
    structured_with_message(op, boundary, why, recovery, who, text)
}

pub(crate) fn structured_with_message(
    op: &str,
    boundary: &str,
    why: String,
    recovery: Vec<String>,
    who: Option<String>,
    message: String,
) -> Answer {
    Answer {
        status: 403,
        body: pyjson::dict([
            ("error", Py::str(message)),
            ("kind", Py::str("PermissionError")),
            (
                "refusal",
                pyjson::dict([
                    ("op", Py::str(op)),
                    ("boundary", Py::str(boundary)),
                    ("why", Py::str(why)),
                    (
                        "recovery",
                        Py::List(recovery.into_iter().map(Py::str).collect()),
                    ),
                    ("who", who.map_or(Py::None, Py::str)),
                ]),
            ),
        ]),
    }
}

fn holder_words(l: &Lease) -> String {
    let exe: String = l
        .execution
        .as_deref()
        .unwrap_or("")
        .chars()
        .take(8)
        .collect();
    if exe.is_empty() {
        l.participant.clone()
    } else {
        format!("{} (execution {exe})", l.participant)
    }
}

fn purpose_words(p: &Py) -> Result<String, Forward> {
    match p {
        Py::Str(s) if !s.is_empty() => Ok(s.clone()),
        Py::Str(_) | Py::None => Ok("no purpose given".into()),
        _ => Err(Forward("a stored purpose that isn't text")),
    }
}

/// `_not_permitted(refusal_of(...))` with `why` and `recovery` as given.
fn lease_refusal(op: &str, l: &Lease, why: String, recovery: Vec<String>) -> Answer {
    structured(
        op,
        "resource",
        why,
        recovery,
        Some(format!(
            "the holder ({}), or the lease expiring",
            l.participant
        )),
    )
}

// -- arguments --------------------------------------------------------------------------------------

/// `LeaseError(words)`, which the door answers as a plain `NotPermitted`.
struct LeaseError(String);

enum Bad {
    Lease(LeaseError),
    Forward(Forward),
}

impl From<Forward> for Bad {
    fn from(f: Forward) -> Bad {
        Bad::Forward(f)
    }
}

fn lease_error(text: String) -> Bad {
    Bad::Lease(LeaseError(text))
}

pub(crate) fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str(v)` for what `normalize` takes, or forward.
fn str_of(v: Option<&Py>) -> Result<String, Forward> {
    match v {
        None | Some(Py::None) => Ok(String::new()),
        Some(Py::Str(s)) => Ok(s.clone()),
        Some(Py::Int(d)) => Ok(d.clone()),
        _ => Err(Forward("a name `str()` would spell")),
    }
}

/// `int(text)` of a stripped str: sign, digits, single underscores between digits. ASCII only.
fn py_int(text: &str) -> Option<i64> {
    let t = text.trim_matches(is_py_space);
    let (neg, body) = match t.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    if body.is_empty() || body.starts_with('_') || body.ends_with('_') || body.contains("__") {
        return None;
    }
    if !body.chars().all(|c| c.is_ascii_digit() || c == '_') {
        return None;
    }
    let digits: String = body.chars().filter(|c| *c != '_').collect();
    let n: i64 = digits.parse().ok()?;
    Some(if neg { -n } else { n })
}

/// `normalize(kind, name)`.
fn normalize(kind: &str, name: Option<&Py>) -> Result<String, Bad> {
    if !KINDS.contains(&kind) {
        return Err(lease_error(format!(
            "`kind` is one of ['worktree', 'path', 'port', 'service'], not {}",
            repr(kind)?
        )));
    }
    let raw = str_of(name)?;
    if !raw.is_ascii() {
        return Err(Forward("a name outside ASCII").into());
    }
    let text = raw.trim_matches(is_py_space).to_owned();
    if text.is_empty() {
        return Err(lease_error(format!("a {kind} lease needs a `name`")));
    }
    if kind == "port" {
        let Some(port) = py_int(&text) else {
            if text.chars().any(|c| c.is_ascii_digit()) && text.contains('.') {
                return Err(Forward("a port int() might read").into());
            }
            return Err(lease_error(format!(
                "a port is a number, not {}",
                repr(&text)?
            )));
        };
        if !(1..=65535).contains(&port) {
            return Err(lease_error(format!("a port is 1-65535, not {port}")));
        }
        return Ok(port.to_string());
    }
    if kind == "service" {
        return Ok(text
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "));
    }
    let b = text.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    let mut text = text;
    if cfg!(windows) {
        // `_MSYS`: Git Bash's `/c/...` is `C:\...`, on Windows only.
        let m = text.as_bytes();
        if m.len() >= 2 && m[0] == b'/' && m[1].is_ascii_alphabetic() && (m.len() == 2 || m[2] == b'/') {
            text = format!("{}:{BS}{}", (m[1] as char).to_ascii_uppercase(), &text[m.len().min(3)..]);
        }
    }
    if cfg!(windows) || drive || text.starts_with(UNC) || text.starts_with("//") {
        return windows_key(kind, &text);
    }
    if !text.starts_with('/') {
        return Err(lease_error(format!(
            "a {kind} is named by its absolute path, not {}",
            repr(&text)?
        )));
    }
    let key = posix_normpath(&text);
    let key = key.trim_end_matches('/');
    Ok(if key.is_empty() {
        "/".into()
    } else {
        key.to_owned()
    })
}

const BS: char = '\\';
const UNC: &str = "\\\\";

/// `_strip_verbatim`: `\\?\C:\x` and `\\.\C:\x` are `C:\x`; `\\?\UNC\h\s` is `\\h\s`.
fn strip_verbatim(text: &str) -> String {
    let low = text.to_ascii_lowercase();
    if low.starts_with("\\\\?\\unc\\") {
        return format!("{UNC}{}", &text[8..]);
    }
    if low.starts_with("\\\\?\\") || low.starts_with("\\\\.\\") {
        return text[4..].to_owned();
    }
    text.to_owned()
}

/// `ntpath.splitdrive`, for the two shapes `_windows_key` admits: `C:` and `\\server\share`.
fn split_drive(p: &str) -> Option<(String, String)> {
    let b = p.as_bytes();
    if b.len() >= 2 && b[1] == b':' {
        return Some((p[..2].to_owned(), p[2..].to_owned()));
    }
    if let Some(rest) = p.strip_prefix(UNC) {
        let server_end = rest.find(BS)?;
        let after = &rest[server_end + 1..];
        let share_end = after.find(BS).unwrap_or(after.len());
        if server_end == 0 || share_end == 0 {
            return None;
        }
        let cut = 2 + server_end + 1 + share_end;
        return Some((p[..cut].to_owned(), p[cut..].to_owned()));
    }
    Some((String::new(), p.to_owned()))
}

/// `ntpath.normpath`, for a path `split_drive` reads.
fn nt_normpath(p: &str) -> Option<String> {
    let p = p.replace('/', "\\");
    let (drive, rest) = split_drive(&p)?;
    let root = rest.starts_with(BS);
    let mut parts: Vec<&str> = Vec::new();
    for c in rest.split(BS) {
        match c {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !root {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let out = format!("{drive}{}{}", if root { "\\" } else { "" }, parts.join("\\"));
    Some(if out.is_empty() { ".".into() } else { out })
}

/// `_windows_key(kind, text)`, lexically, as Python computes it where `os.name != "nt"`. On a
/// Windows server Python also resolves the existing part with `realpath`; this forwards when that
/// would change anything but case (a junction, a `subst` drive, an 8.3 name).
fn windows_key(kind: &str, text: &str) -> Result<String, Bad> {
    let text = strip_verbatim(&text.replace('/', "\\"));
    let b = text.as_bytes();
    let drived = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
    if !(drived || text.starts_with(UNC)) {
        return Err(lease_error(format!(
            "a {kind} is named by its absolute path, not {}",
            repr(&text)?
        )));
    }
    let normal = nt_normpath(&text).ok_or(Forward("a UNC path ntpath reads its own way"))?;
    let (drive, rest) = split_drive(&normal).ok_or(Forward("a drive ntpath reads its own way"))?;
    let trimmed: Vec<&str> = rest.split(BS).map(|c| c.trim_end_matches([' ', '.'])).collect();
    let joined = format!("{drive}{}", trimmed.join("\\"));
    #[cfg(windows)]
    if !joined.starts_with(UNC) {
        resolves_the_same(&joined)?;
    }
    let key = nt_normpath(&joined)
        .ok_or(Forward("a path ntpath reads its own way"))?
        .to_lowercase();
    let key = key.trim_end_matches(BS);
    Ok(if key.is_empty() { "\\".into() } else { key.to_owned() })
}

/// On Windows: whether `realpath` of the part of `path` that exists is `path` but for case.
#[cfg(windows)]
fn resolves_the_same(path: &str) -> Result<(), Bad> {
    let mut probe = std::path::PathBuf::from(path);
    loop {
        if let Ok(real) = std::fs::canonicalize(&probe) {
            let real = strip_verbatim(&real.to_string_lossy()).to_lowercase();
            let asked = probe.to_string_lossy().to_lowercase();
            return if real.trim_end_matches(BS) == asked.trim_end_matches(BS) {
                Ok(())
            } else {
                Err(Forward("a path Windows resolves to another").into())
            };
        }
        if !probe.pop() {
            return Ok(());
        }
    }
}

/// `posixpath.normpath` of an absolute path that doesn't start `//`.
fn posix_normpath(text: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for p in text.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

fn contains(outer: &str, inner: &str) -> bool {
    if outer == inner {
        return true;
    }
    let sep = if outer.contains('\\') || (outer.len() >= 2 && outer.as_bytes()[1] == b':') {
        '\\'
    } else {
        '/'
    };
    if outer.ends_with(sep) {
        inner.starts_with(outer)
    } else {
        inner.starts_with(&format!("{outer}{sep}"))
    }
}

/// `overlaps(a_kind, a_key, b_kind, b_key)`.
fn overlaps(ak: &str, akey: &str, bk: Option<&str>, bkey: Option<&str>) -> bool {
    let (Some(bk), Some(bkey)) = (bk, bkey) else {
        return false;
    };
    if PATH_KINDS.contains(&ak) && PATH_KINDS.contains(&bk) {
        return contains(akey, bkey) || contains(bkey, akey);
    }
    ak == bk && akey == bkey
}

fn ttl_of(v: Option<&Py>) -> Result<i64, Bad> {
    let ttl = match v {
        None | Some(Py::None) => return Ok(TTL_DEFAULT),
        Some(Py::Str(s)) if s.is_empty() => return Ok(TTL_DEFAULT),
        Some(Py::Int(d)) => d.parse::<i64>().map_err(|_| Forward("a ttl past i64"))?,
        Some(Py::Float(f)) if f.is_finite() && f.abs() < 1e15 => f.trunc() as i64,
        Some(Py::Str(s)) if s.is_ascii() => match py_int(s) {
            Some(n) => n,
            None => {
                return Err(lease_error(format!(
                    "`ttl_s` is a number of seconds, not {}",
                    repr(s)?
                )));
            }
        },
        _ => return Err(Forward("a ttl `int()` reads its own way").into()),
    };
    if ttl < 1 {
        return Err(lease_error("`ttl_s` is at least 1 second".into()));
    }
    Ok(ttl.min(TTL_MAX))
}

fn bad_answer(b: Bad) -> Result<Answer, Forward> {
    match b {
        Bad::Lease(LeaseError(text)) => Ok(plain_refusal(text)),
        Bad::Forward(f) => Err(f),
    }
}

fn kind_arg(args: &Py) -> Result<Option<String>, Forward> {
    match args.get("kind") {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(s)) => Ok(Some(s.clone())),
        _ => Err(Forward("a kind that isn't text")),
    }
}

// -- the operations ---------------------------------------------------------------------------------

/// `leases.claim`, inside the job's transaction. Answers what the door sends.
fn claim(
    tx: &mut Txn<'_>,
    who: &Holder,
    args: &Py,
    world: &mut World<'_>,
) -> Result<Result<Answer, Forward>, WriteError> {
    let kind = match kind_arg(args) {
        Ok(k) => k.unwrap_or_default(),
        Err(f) => return Ok(Err(f)),
    };
    // `kind=None` is `normalize(None, ...)`, which `repr`s None.
    if args.get("kind").is_none_or(|k| *k == Py::None) {
        return Ok(Ok(plain_refusal(
            "`kind` is one of ['worktree', 'path', 'port', 'service'], not None".into(),
        )));
    }
    let key = match normalize(&kind, args.get("name")) {
        Ok(k) => k,
        Err(b) => return Ok(bad_answer(b)),
    };
    let mode = match args.get("mode") {
        Some(v) if v.truthy() => match v.as_str() {
            Some(m @ ("exclusive" | "shared")) => m.to_owned(),
            Some(m) => match repr(m) {
                Ok(r) => {
                    return Ok(Ok(plain_refusal(format!(
                        "`mode` is one of ['exclusive', 'shared'], not {r}"
                    ))));
                }
                Err(f) => return Ok(Err(f)),
            },
            None => return Ok(Err(Forward("a mode that isn't text"))),
        },
        _ => "exclusive".to_owned(),
    };
    let ttl = match ttl_of(args.get("ttl_s")) {
        Ok(t) => t,
        Err(b) => return Ok(bad_answer(b)),
    };
    let purpose = match args.get("purpose") {
        None | Some(Py::None) => None,
        Some(Py::Str(s)) => {
            let t = s.trim_matches(is_py_space);
            (!t.is_empty()).then(|| t.to_owned())
        }
        _ => return Ok(Err(Forward("a purpose `str()` would spell"))),
    };
    let name_text = match str_of(args.get("name")) {
        Ok(n) => n.trim_matches(is_py_space).to_owned(),
        Err(f) => return Ok(Err(f)),
    };
    let run = if who.session {
        None
    } else {
        current_run(tx, who.execution.as_deref())?
    };
    let view = match leases(tx, world.now)? {
        Ok(v) => v,
        Err(f) => return Ok(Err(f)),
    };
    let mut renews: Vec<String> = Vec::new();
    let mut superseded: Vec<&Lease> = Vec::new();
    for lease in &view {
        if lease.node != who.node()
            || !overlaps(&kind, &key, lease.kind.as_deref(), lease.key.as_deref())
        {
            continue;
        }
        let mine = lease.participant == who.participant && lease.execution == who.execution;
        let holding = match holds(tx, lease, world.session_held)? {
            Ok(holding) => holding,
            Err(f) => return Ok(Err(f)),
        };
        if !holding {
            // A SESSION LEASE THAT STOPPED COUNTING would hold again if its session came back as
            // the same execution, beside this claim: a conflicting claim ends it by record.
            if lease.session
                && !mine
                && (mode == "exclusive" || lease.mode.as_deref() == Some("exclusive"))
            {
                superseded.push(lease);
            }
            continue;
        }
        if mine {
            if lease.kind.as_deref() == Some(kind.as_str())
                && lease.key.as_deref() == Some(key.as_str())
            {
                renews.push(lease.lease.clone());
            }
            continue;
        }
        if mode == "exclusive" || lease.mode.as_deref() == Some("exclusive") {
            let (Ok(name_r), Ok(their_r), Ok(purpose)) = (
                repr(&key),
                repr(lease.name.as_deref().unwrap_or("")),
                purpose_words(&lease.purpose),
            ) else {
                return Ok(Err(Forward("a refusal's words this can't spell")));
            };
            let why = format!(
                "{kind} {name_r} ({mode}) overlaps {} {their_r}, held {} by {} for \"{purpose}\", \
                 since {}, expiring {}",
                lease.kind.as_deref().unwrap_or(""),
                lease.mode.as_deref().unwrap_or(""),
                holder_words(lease),
                when(lease.since),
                when(lease.expires)
            );
            let recovery = RECOVERY.iter().map(|s| (*s).to_owned()).collect();
            return Ok(Ok(lease_refusal("claim_resource", lease, why, recovery)));
        }
    }
    let lid = (world.new_id)();
    let mut detail = pyjson::dict([
        ("kind", Py::str(&kind)),
        ("name", Py::str(&name_text)),
        ("key", Py::str(&key)),
        ("mode", Py::str(&mode)),
        ("ttl_s", Py::int(ttl)),
        ("purpose", purpose.clone().map_or(Py::None, Py::str)),
        ("run", run.clone().map_or(Py::None, Py::str)),
    ]);
    if who.session {
        detail.set("session", Py::Bool(true));
    }
    if !renews.is_empty() {
        detail.set("renews", Py::List(renews.iter().map(Py::str).collect()));
    }
    if who.node() != LOCAL_NODE {
        detail.set("node", Py::str(who.node()));
    }
    tx.append_act(&ActRecord {
        id: lid.clone(),
        at: world.now,
        actor: who.participant.clone(),
        act: CLAIMED.into(),
        execution: who.execution.clone(),
        runtime: who.runtime.clone(),
        because: Some(
            purpose
                .clone()
                .unwrap_or_else(|| format!("claimed {kind} {key}")),
        ),
        detail: Some(detail),
        ..ActRecord::default()
    })?;
    if !superseded.is_empty() {
        let opt = |v: &Option<String>| v.clone().map_or(Py::None, Py::str);
        let holders = superseded
            .iter()
            .map(|l| {
                pyjson::dict([
                    ("participant", Py::str(&l.participant)),
                    ("execution", opt(&l.execution)),
                ])
            })
            .collect();
        let resources = superseded
            .iter()
            .map(|l| pyjson::dict([("kind", opt(&l.kind)), ("name", opt(&l.key))]))
            .collect();
        let ended = superseded.iter().map(|l| Py::str(&l.lease)).collect();
        tx.append_act(&ActRecord {
            id: (world.new_id)(),
            at: world.now,
            actor: who.participant.clone(),
            act: RELEASED.into(),
            execution: who.execution.clone(),
            runtime: who.runtime.clone(),
            about: Some(Py::List(ended)),
            because: Some("superseded by a claim while its holder was not live".into()),
            detail: Some(pyjson::dict([
                ("reason", Py::str("superseded-not-live")),
                ("superseded_by", Py::str(&lid)),
                ("holders", Py::List(holders)),
                ("resources", Py::List(resources)),
            ])),
            ..ActRecord::default()
        })?;
    }
    let expires = world.now + ttl as f64;
    Ok(Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("lease", Py::str(lid)),
            ("kind", Py::str(&kind)),
            ("name", Py::str(&key)),
            ("mode", Py::str(&mode)),
            ("ttl_s", Py::int(ttl)),
            ("expires", Py::Float(expires)),
            ("expires_at", Py::str(when(expires))),
            (
                "renewed",
                Py::List(renews.into_iter().map(Py::str).collect()),
            ),
            ("note", Py::str(CLAIM_NOTE)),
        ]),
    }))
}

/// `live(cv, held)`: the view, each lease that still holds, or a forward where one can't be judged.
fn live(
    r: &mut dyn Reads,
    now: f64,
    session_held: &dyn Fn(&str) -> bool,
) -> Result<Result<Vec<Lease>, Forward>, WriteError> {
    let view = match leases(r, now)? {
        Ok(v) => v,
        Err(f) => return Ok(Err(f)),
    };
    let mut out = Vec::new();
    for l in view {
        match holds(r, &l, session_held)? {
            Ok(true) => out.push(l),
            Ok(false) => {}
            Err(f) => return Ok(Err(f)),
        }
    }
    Ok(Ok(out))
}

/// `leases.release`.
fn release(
    tx: &mut Txn<'_>,
    who: &Holder,
    args: &Py,
    world: &mut World<'_>,
) -> Result<Result<Answer, Forward>, WriteError> {
    let lease_arg = match args.get("lease") {
        None | Some(Py::None) => None,
        Some(Py::Str(s)) if s.is_empty() => None,
        Some(Py::Str(s)) => Some(s.clone()),
        _ => return Ok(Err(Forward("a lease id that isn't text"))),
    };
    let named =
        args.get("kind").is_some_and(Py::truthy) || args.get("name").is_some_and(Py::truthy);
    let key = if named && lease_arg.is_none() {
        let kind = match kind_arg(args) {
            Ok(Some(k)) => k,
            Ok(None) => {
                return Ok(Ok(plain_refusal(
                    "`kind` is one of ['worktree', 'path', 'port', 'service'], not None".into(),
                )));
            }
            Err(f) => return Ok(Err(f)),
        };
        match normalize(&kind, args.get("name")) {
            Ok(k) => Some((kind, k)),
            Err(b) => return Ok(bad_answer(b)),
        }
    } else {
        None
    };
    let because = match args.get("because") {
        None | Some(Py::None) => None,
        Some(Py::Str(s)) if s.is_empty() => None,
        Some(Py::Str(s)) => Some(s.clone()),
        _ => return Ok(Err(Forward("a because that isn't text"))),
    };
    let current = match live(tx, world.now, world.session_held)? {
        Ok(v) => v,
        Err(f) => return Ok(Err(f)),
    };
    let got: Vec<&Lease> = if let Some(id) = &lease_arg {
        let got: Vec<&Lease> = current.iter().filter(|l| &l.lease == id).collect();
        if got.is_empty() {
            return Ok(match repr(id) {
                Ok(r) => Ok(plain_refusal(format!(
                    "{r} is not a live lease: it was released, it expired, or its run or session \
                     ended"
                ))),
                Err(f) => Err(f),
            });
        }
        got
    } else {
        let Some((kind, key)) = &key else {
            return Ok(Ok(plain_refusal(
                "name the lease (`lease`) or the resource (`kind` and `name`) to release".into(),
            )));
        };
        current
            .iter()
            .filter(|l| l.kind.as_deref() == Some(kind) && l.key.as_deref() == Some(key))
            .collect()
    };
    let mine: Vec<&Lease> = got
        .iter()
        .copied()
        .filter(|l| l.participant == who.participant && l.execution == who.execution)
        .collect();
    if mine.is_empty() {
        if let Some(other) = got.first() {
            let exe: String = who
                .execution
                .as_deref()
                .unwrap_or("")
                .chars()
                .take(8)
                .collect();
            let why = format!(
                "that lease is held by {}, another execution than yours ({exe}), even if it is the \
                 same participant; only its holder releases it. It ends by itself when that run or \
                 session ends, or at {}",
                holder_words(other),
                when(other.expires)
            );
            let recovery = vec![
                "leave it: it ends when its holder's run or session ends, or when it expires"
                    .into(),
                "ask the holder to release it".into(),
                "use another worktree, path, port or service".into(),
            ];
            return Ok(Ok(lease_refusal("release_resource", other, why, recovery)));
        }
        return Ok(Ok(Answer {
            status: 200,
            body: pyjson::dict([
                ("ok", Py::Bool(true)),
                ("released", Py::List(Vec::new())),
                (
                    "note",
                    Py::str("you hold no live lease on that resource; nothing was recorded"),
                ),
            ]),
        }));
    }
    let ids: Vec<Py> = mine.iter().map(|l| Py::str(&l.lease)).collect();
    let resources = Py::List(
        mine.iter()
            .map(|l| {
                pyjson::dict([
                    ("kind", l.kind.clone().map_or(Py::None, Py::str)),
                    ("name", l.key.clone().map_or(Py::None, Py::str)),
                ])
            })
            .collect(),
    );
    let act = (world.new_id)();
    tx.append_act(&ActRecord {
        id: act.clone(),
        at: world.now,
        actor: who.participant.clone(),
        act: RELEASED.into(),
        execution: who.execution.clone(),
        runtime: who.runtime.clone(),
        because: Some(because.unwrap_or_else(|| "released by holder".into())),
        about: Some(Py::List(ids.clone())),
        detail: Some(pyjson::dict([
            ("reason", Py::str("released")),
            ("resources", resources),
        ])),
        ..ActRecord::default()
    })?;
    Ok(Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("released", Py::List(ids)),
            ("act", Py::str(act)),
        ]),
    }))
}

/// `leases.listing`.
fn listing(
    r: &mut dyn Reads,
    who: &Holder,
    args: &Py,
    now: f64,
    session_held: &dyn Fn(&str) -> bool,
) -> Result<Result<Answer, Forward>, WriteError> {
    let held = match live(r, now, session_held)? {
        Ok(v) => v,
        Err(f) => return Ok(Err(f)),
    };
    let named =
        args.get("kind").is_some_and(Py::truthy) || args.get("name").is_some_and(Py::truthy);
    let held: Vec<Lease> = if named {
        let kind = match kind_arg(args) {
            Ok(Some(k)) => k,
            Ok(None) => {
                return Ok(Ok(plain_refusal(
                    "`kind` is one of ['worktree', 'path', 'port', 'service'], not None".into(),
                )));
            }
            Err(f) => return Ok(Err(f)),
        };
        let key = match normalize(&kind, args.get("name")) {
            Ok(k) => k,
            Err(b) => return Ok(bad_answer(b)),
        };
        held.into_iter()
            .filter(|l| overlaps(&kind, &key, l.kind.as_deref(), l.key.as_deref()))
            .collect()
    } else {
        held
    };
    let opt = |v: &Option<String>| v.clone().map_or(Py::None, Py::str);
    let rows = held
        .iter()
        .map(|l| {
            let mut row = pyjson::dict([
                ("lease", Py::str(&l.lease)),
                ("kind", opt(&l.kind)),
                ("name", opt(&l.key)),
                ("mode", opt(&l.mode)),
                ("purpose", l.purpose.clone()),
                (
                    "holder",
                    pyjson::dict([
                        ("participant", Py::str(&l.participant)),
                        ("execution", opt(&l.execution)),
                        ("run", opt(&l.run)),
                    ]),
                ),
                (
                    "yours",
                    Py::Bool(l.participant == who.participant && l.execution == who.execution),
                ),
                ("since", Py::str(when(l.since))),
                ("expires", Py::str(when(l.expires))),
                ("expires_in_s", Py::int((l.expires - now).trunc() as i64)),
            ]);
            if l.node != LOCAL_NODE {
                row.set("node", Py::str(&l.node));
            }
            row
        })
        .collect();
    Ok(Ok(Answer {
        status: 200,
        body: pyjson::dict([("leases", Py::List(rows)), ("note", Py::str(LISTING_NOTE))]),
    }))
}

/// The ops this answers.
pub const MOVED: [&str; 3] = ["claim_resource", "release_resource", "resources"];

/// One lease op as the door answers it, inside one writer job: the op key's look, the op, and the
/// key's act are one transaction (`opkeys::keyed`), so a resend is answered with the first answer
/// and nothing waits on a lock. A forward leaves nothing written.
fn decide(
    tx: &mut Txn<'_>,
    op: &str,
    who: &Holder,
    args: &Py,
    world: &mut World<'_>,
) -> Result<Result<Answer, Forward>, WriteError> {
    if !args.is_dict() {
        return Ok(Err(Forward("arguments that aren't an object")));
    }
    let now = world.now;
    if op == "resources" {
        let plain = match args {
            Py::Dict(items) => Py::Dict(
                items
                    .iter()
                    .filter(|(k, _)| k != "op_key")
                    .cloned()
                    .collect(),
            ),
            other => other.clone(),
        };
        return listing(tx, who, &plain, now, world.session_held);
    }
    let ids = std::cell::RefCell::new(&mut *world.new_id);
    let mut forwarded: Option<Forward> = None;
    let mut status = 200;
    let call = Call {
        owner: &who.participant,
        op,
        args,
        execution: who.execution.as_deref(),
        runtime: who.runtime.as_deref(),
        at: now,
        extra: None,
    };
    let session_held = world.session_held;
    let got = opkeys::keyed(tx, &call, &mut || (ids.borrow_mut())(), |tx, plain| {
        let mut next = || (ids.borrow_mut())();
        let mut inner = World {
            now,
            new_id: &mut next,
            session_held,
        };
        let ran = if op == "claim_resource" {
            claim(tx, who, plain, &mut inner)?
        } else {
            release(tx, who, plain, &mut inner)?
        };
        match ran {
            Err(f) => {
                forwarded = Some(f);
                // Rolls the job back: nothing of it is written.
                Err(WriteError::Refused {
                    detail: "forwarded to Python".into(),
                })
            }
            Ok(a) if a.status == 200 => Ok(Ok(a.body)),
            Ok(a) => {
                status = a.status;
                Ok(Err(a.body))
            }
        }
    });
    if let Some(f) = forwarded {
        return Ok(Err(f));
    }
    match got? {
        Keyed::Ran(body) | Keyed::Replayed(body) => Ok(Ok(Answer { status: 200, body })),
        Keyed::OpRefused(body) => Ok(Ok(Answer { status, body })),
        Keyed::Refused(r) => Ok(Ok(structured(
            r.op.as_deref().unwrap_or(op),
            "validation",
            r.why,
            r.recovery,
            None,
        ))),
    }
}

/// One lease op as the door answers it: the writer job (see [`decide`]). A forward is the job's
/// error ([`rolled_back`]), so nothing of it is committed.
pub fn answer(
    tx: &mut Txn<'_>,
    op: &str,
    who: &Holder,
    args: &Py,
    world: &mut World<'_>,
) -> Result<Answer, WriteError> {
    rolled_back(decide(tx, op, who, args, world))
}

/// What a forwarded job's error says first: [`forwarded`] reads it back.
const FORWARDED: &str = "forwarded to Python: ";

/// **Every door write job ends here.** The writer commits a job that returns `Ok` and rolls back
/// one that returns `Err`, so a forward -- found before the first append or after the last -- is
/// returned as the job's error, and Python, which answers it whole, never finds half of it
/// written. A door job never returns a forward as `Ok`.
pub fn rolled_back(
    decided: Result<Result<Answer, Forward>, WriteError>,
) -> Result<Answer, WriteError> {
    match decided? {
        Ok(answer) => Ok(answer),
        Err(Forward(why)) => Err(WriteError::Refused {
            detail: format!("{FORWARDED}{why}"),
        }),
    }
}

/// What a job's error says first where its op refused after it had written
/// ([`refused_unwritten`]): [`unwritten`] reads the answer back.
const UNWRITTEN: &str = "refused with nothing written: ";

/// An op's refusal found after its writes (a claim's approval, bound after the Turn it is asked
/// on): the job's error, so nothing of it is committed, carrying the refusal it answers.
pub(crate) fn refused_unwritten(answer: &Answer) -> WriteError {
    WriteError::Refused {
        detail: format!("{UNWRITTEN}{} {}", answer.status, answer.body.dumps()),
    }
}

/// The refusal a rolled-back job answers ([`refused_unwritten`]), or `None` for any other error.
pub fn unwritten(e: &WriteError) -> Option<Answer> {
    let WriteError::Refused { detail } = e else {
        return None;
    };
    let (status, body) = detail.strip_prefix(UNWRITTEN)?.split_once(' ')?;
    Some(Answer {
        status: status.parse().ok()?,
        body: mentis_record::pyjson::loads(body)?,
    })
}

/// Why a door job forwarded (it was rolled back), or `None` for any other error.
pub fn forwarded(e: &WriteError) -> Option<&str> {
    match e {
        WriteError::Refused { detail } => detail.strip_prefix(FORWARDED),
        _ => None,
    }
}
