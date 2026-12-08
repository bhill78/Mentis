//! External activity: what a machine's own lanes, job logs, CLI sessions and releases show,
//! outside Mentis Work (docs/external-activity.md).
//!
//! **How it is carried (2026-12-07):** a machine is given one external-activity root
//! (`mentis-server node --external-root <dir>`, or `MENTIS_EXTERNAL_ROOT` for the server's own
//! machine). [`collect_root`] reads the four fixed-name exports there (`lanes-v1.json`,
//! `jobs-v1.json`, `cli-v1.json`, `releases-v1.json`) through the bounded, no-follow,
//! size-capped readers below, within one [`Budget`], and makes one [`Report`], each source with its
//! export's own age. A node reads it in the background ([`bounded_read`]) and carries the latest
//! in the hello it already re-sends every `machine::REFRESH` over its existing link (no new
//! listener, method or credential); the server keeps it with the time it arrived and says how
//! old the data is (hello age plus export age: `fresh`/`stale`, or `unknown`). Nothing here writes: the exports are
//! written by their producer (`export.rs`, `mentis-server external-export`), a separate process.
//!
//! The rest of this module is the EC1 foundation (a separate `_mentis/external` frame with a
//! server-side [`Store`]); the hello carries the same validated [`Report`] instead, so the
//! store, outbox and frame reader are not wired.
//!
//! Integration contract: only an authenticated/admitted link calls `Store::link`; keep its
//! returned key private to that connection. Intercept exactly `METHOD` before ACP forwarding,
//! decode with `read_frame`, and pass validated params to `Store::receive`. Never derive node
//! identity from the payload. A new link clears old data; teardown calls `offline`, revocation
//! calls `revoke`. Browser reads copy `snapshot` behind the existing strong owner gate and
//! never invoke collection. No Work, placement, jobs or heartbeat code depends on this module.
//!
//! Collection must run separately from the link writer/heartbeat. `CycleSlot` prevents overlap
//! even after a caller times out: retain the permit inside blocking work until it finishes.
//! `Budget` is cooperative, not OS preemption. Adapters require their own bounded I/O and
//! subprocess confinement; no adapter is enabled by this foundation. Config admission requires
//! operator authority plus ownership/ACL checks in the lifecycle owner, not a browser path.
pub mod config;
pub mod export;
pub mod manifests;
pub mod paths;
pub mod process;
pub mod types;

use config::{Binding, Descriptor};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Write,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use types::*;

pub const METHOD: &str = "_mentis/external";
pub const STALE_AFTER: Duration = Duration::from_secs(300);
pub const CYCLE_INTERVAL: Duration = Duration::from_secs(60);
pub const CYCLE_DEADLINE: Duration = Duration::from_secs(10);
pub const SUBPROCESS_DEADLINE: Duration = Duration::from_secs(2);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Notification {
    jsonrpc: String,
    method: String,
    params: Report,
}

pub fn decode(frame: &[u8]) -> Result<Report, Error> {
    if frame.len() > MAX_FRAME {
        return Err(Error::Limit);
    }
    let n: Notification = serde_json::from_slice(frame).map_err(|_| Error::Malformed)?;
    if n.jsonrpc != "2.0" || n.method != METHOD {
        return Err(Error::Malformed);
    }
    n.params.validate()?;
    Ok(n.params)
}
struct Capped(Vec<u8>);
impl Write for Capped {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) >= MAX_FRAME {
            return Err(std::io::ErrorKind::OutOfMemory.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
pub fn encode(report: Report) -> Result<Vec<u8>, Error> {
    report.validate()?;
    let mut output = Capped(Vec::new());
    serde_json::to_writer(
        &mut output,
        &Notification {
            jsonrpc: "2.0".into(),
            method: METHOD.into(),
            params: report,
        },
    )
    .map_err(|_| Error::Limit)?;
    output.0.push(b'\n');
    Ok(output.0)
}

/// Streaming cap *before* extension/allocation. Oversize/unterminated frames close the link;
/// callers must not resume parsing a rejected frame as a new ACP message. For a multiplexed ACP
/// stream its owner needs a compatible bounded outer reader too; this helper is not installed there.
pub async fn read_frame<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<Option<Vec<u8>>, Error> {
    let mut frame = Vec::new();
    loop {
        let available = reader.fill_buf().await.map_err(|_| Error::Unavailable)?;
        if available.is_empty() {
            return if frame.is_empty() {
                Ok(None)
            } else {
                Err(Error::Malformed)
            };
        }
        let end = available.iter().position(|b| *b == b'\n').map(|i| i + 1);
        let count = end.unwrap_or(available.len());
        if frame.len().saturating_add(count) > MAX_FRAME {
            return Err(Error::Limit);
        }
        frame.extend_from_slice(&available[..count]);
        reader.consume(count);
        if end.is_some() {
            return Ok(Some(frame));
        }
    }
}

/// Separate queue of capacity one. Publishing never waits for ACP/heartbeat/job capacity.
/// The single existing link writer takes the latest frame only when it can send it.
pub struct Outbox {
    sender: tokio::sync::watch::Sender<Option<Arc<Vec<u8>>>>,
}
impl Outbox {
    pub fn new() -> (Self, tokio::sync::watch::Receiver<Option<Arc<Vec<u8>>>>) {
        let (sender, receiver) = tokio::sync::watch::channel(None);
        (Self { sender }, receiver)
    }
    pub fn publish(&self, report: Report) -> Result<(), Error> {
        self.sender.send_replace(Some(Arc::new(encode(report)?)));
        Ok(())
    }
    pub fn clear(&self) {
        self.sender.send_replace(None);
    }
}

#[derive(Clone, Debug)]
pub struct LinkKey {
    node: String,
    generation: u64,
}
struct Node {
    generation: u64,
    online: bool,
    sequence: u64,
    allowed: BTreeMap<String, Descriptor>,
    reports: BTreeMap<String, Held>,
}
struct Held {
    received: Instant,
    report: SourceReport,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    Fresh,
    Stale,
    Offline,
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub node_id: String,
    pub generation: u64,
    pub label: String,
    pub age: Duration,
    pub freshness: Freshness,
    pub report: SourceReport,
}
#[derive(Default)]
pub struct Store {
    nodes: BTreeMap<String, Node>,
    generation: u64,
}
impl Store {
    /// `node` and descriptors come from authenticated admission/operator config, never wire params.
    pub fn link(&mut self, node: &str, sources: Vec<Descriptor>) -> Result<LinkKey, Error> {
        if !safe_id(node) {
            return Err(Error::Identity);
        }
        if sources.len() > MAX_SOURCES
            || (!self.nodes.contains_key(node) && self.nodes.len() >= MAX_NODES)
        {
            return Err(Error::Limit);
        }
        let mut allowed = BTreeMap::new();
        for source in sources {
            source.validate()?;
            if allowed.insert(source.source_id.clone(), source).is_some() {
                return Err(Error::Malformed);
            }
        }
        self.generation = self.generation.checked_add(1).ok_or(Error::Limit)?;
        self.nodes.insert(
            node.into(),
            Node {
                generation: self.generation,
                online: true,
                sequence: 0,
                allowed,
                reports: BTreeMap::new(),
            },
        );
        Ok(LinkKey {
            node: node.into(),
            generation: self.generation,
        })
    }
    pub fn receive(&mut self, key: &LinkKey, report: Report, now: Instant) -> Result<(), Error> {
        report.validate()?;
        let node = self
            .nodes
            .get_mut(&key.node)
            .filter(|n| n.generation == key.generation && n.online)
            .ok_or(Error::Identity)?;
        if report.sequence <= node.sequence {
            return Err(Error::Replay);
        }
        for source in &report.sources {
            if !node
                .allowed
                .get(&source.source_id)
                .is_some_and(|a| a.adapter == source.adapter)
            {
                return Err(Error::UnknownSource);
            }
        }
        // Replace atomically only after the entire report is validated. Missing sources are removed.
        node.sequence = report.sequence;
        node.reports = report
            .sources
            .into_iter()
            .map(|report| {
                (
                    report.source_id.clone(),
                    Held {
                        received: now,
                        report,
                    },
                )
            })
            .collect();
        Ok(())
    }
    pub fn offline(&mut self, key: &LinkKey) {
        if let Some(node) = self
            .nodes
            .get_mut(&key.node)
            .filter(|n| n.generation == key.generation)
        {
            node.online = false;
        }
    }
    pub fn revoke(&mut self, node: &str) {
        self.nodes.remove(node);
    }
    pub fn snapshot(&self, now: Instant) -> Vec<Snapshot> {
        self.nodes
            .iter()
            .flat_map(|(id, n)| {
                n.reports.values().map(move |held| {
                    let age = now.saturating_duration_since(held.received);
                    Snapshot {
                        node_id: id.clone(),
                        generation: n.generation,
                        label: n.allowed[&held.report.source_id].label.clone(),
                        age,
                        freshness: if !n.online {
                            Freshness::Offline
                        } else if age >= STALE_AFTER {
                            Freshness::Stale
                        } else {
                            Freshness::Fresh
                        },
                        report: held.report.clone(),
                    }
                })
            })
            .collect()
    }
}

#[derive(Default)]
pub struct CycleSlot {
    busy: Arc<AtomicBool>,
    last: Option<Instant>,
    next_source: usize,
}
pub struct CyclePermit {
    busy: Arc<AtomicBool>,
    pub budget: Budget,
}
impl Drop for CyclePermit {
    fn drop(&mut self) {
        self.busy.store(false, Ordering::Release);
    }
}
impl CycleSlot {
    pub fn start(&mut self, now: Instant) -> Option<CyclePermit> {
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < CYCLE_INTERVAL)
            || self
                .busy
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return None;
        }
        self.last = Some(now);
        Some(CyclePermit {
            busy: self.busy.clone(),
            budget: Budget {
                deadline: now + CYCLE_DEADLINE,
                input: 0,
                rows: 0,
            },
        })
    }
    /// Rotate the first source each cycle so budget exhaustion cannot starve later sources.
    pub fn order(&mut self, count: usize) -> Result<Vec<usize>, Error> {
        if count > MAX_SOURCES {
            return Err(Error::Limit);
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        let first = self.next_source % count;
        self.next_source = (first + 1) % count;
        Ok((0..count).map(|offset| (first + offset) % count).collect())
    }
}
pub struct Budget {
    deadline: Instant,
    input: usize,
    rows: usize,
}
impl Budget {
    /// One cycle's allowance from `now`: [`CYCLE_DEADLINE`], [`MAX_INPUT`] bytes, [`MAX_ROWS`] rows.
    pub fn new(now: Instant) -> Self {
        Self {
            deadline: now + CYCLE_DEADLINE,
            input: 0,
            rows: 0,
        }
    }
    /// Charge before accepting input or extending output; failure consumes the cycle budget.
    pub fn charge(&mut self, bytes: usize, rows: usize, now: Instant) -> Result<(), Error> {
        self.input = self.input.saturating_add(bytes);
        self.rows = self.rows.saturating_add(rows);
        if now >= self.deadline {
            return Err(Error::Timeout);
        }
        if self.input > MAX_INPUT || self.rows > MAX_ROWS {
            return Err(Error::Limit);
        }
        Ok(())
    }
}

/// The four exports one external-activity root holds: source id, label, adapter. The labels are
/// this code's own words, never a file's.
pub const ROOT_SOURCES: [(&str, &str, Adapter); 4] = [
    ("lanes", "Lanes", Adapter::GitV1),
    ("jobs", "Job logs and scripts", Adapter::JobIndexV1),
    ("cli", "CLI sessions", Adapter::CliIndexV1),
    ("releases", "Releases", Adapter::ReleaseIndexV1),
];

/// The bindings of one machine's external-activity root.
pub fn root_bindings(root: &Path) -> Vec<Binding> {
    ROOT_SOURCES
        .iter()
        .map(|(id, label, adapter)| Binding {
            source_id: (*id).into(),
            label: (*label).into(),
            adapter: *adapter,
            root: root.to_path_buf(),
        })
        .collect()
}

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// The longest one collection is waited for before it is reported `{"rejected": "timeout"}`:
/// the cycle's cooperative deadline and a margin (a blocked filesystem call is not preemptible).
pub const READ_LIMIT: Duration = Duration::from_secs(12);

/// One bounded read off the async workers: `read`'s value, `{"rejected": "timeout"}` when it
/// takes longer than `limit`, or `{"rejected": "busy"}` while an earlier read that timed out is
/// still blocked (so a hung mount never piles up threads). Used by a node and by the server for
/// its own machine; neither waits on it for anything else.
pub async fn bounded_read<F>(
    in_flight: &Arc<AtomicBool>,
    limit: Duration,
    read: F,
) -> serde_json::Value
where
    F: FnOnce() -> serde_json::Value + Send + 'static,
{
    if in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return serde_json::json!({"rejected": "busy"});
    }
    let flag = in_flight.clone();
    let task = tokio::task::spawn_blocking(move || {
        let value = read();
        flag.store(false, Ordering::Release);
        value
    });
    match tokio::time::timeout(limit, task).await {
        Ok(Ok(value)) => value,
        Ok(Err(_)) => {
            in_flight.store(false, Ordering::Release);
            serde_json::json!({"rejected": "unavailable"})
        }
        Err(_) => serde_json::json!({"rejected": "timeout"}),
    }
}

/// One bounded, read-only collection of `root`'s four exports, as one validated report. The order
/// of the sources is fixed and the budget is shared: past it, later sources say `truncated` or
/// `timeout`, never an empty success. Blocking: call it off the async workers.
pub fn collect_root(root: &Path) -> Report {
    let mut budget = Budget::new(Instant::now());
    let observed_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let native = std::collections::BTreeSet::new();
    let sources = root_bindings(root)
        .iter()
        .map(|binding| manifests::collect(binding, &mut budget, observed_at, &native))
        .collect();
    Report {
        format: 1,
        sequence: SEQUENCE.fetch_add(1, Ordering::Relaxed) + 1,
        sources,
    }
}

/// `collect_root` as the JSON a hello carries; a report that does not validate (it always should)
/// is carried as `{"rejected": "malformed"}`, never as a partial one.
pub fn collect_root_value(root: &Path) -> serde_json::Value {
    let report = collect_root(root);
    match report.validate().map(|()| serde_json::to_value(&report)) {
        Ok(Ok(value)) => value,
        _ => serde_json::json!({"rejected": "malformed"}),
    }
}

/// What a server keeps of the `external` a node's hello carried: the report when it validates in
/// full and fits [`MAX_FRAME`], else `{"rejected": ...}` with no part of it. `null` (no root
/// configured) stays `null`; an absent key (a node of an earlier build) stays absent.
pub fn admit(carried: &serde_json::Value) -> serde_json::Value {
    if carried.is_null() {
        return serde_json::Value::Null;
    }
    let fits = serde_json::to_vec(carried).is_ok_and(|bytes| bytes.len() <= MAX_FRAME);
    if !fits {
        return serde_json::json!({"rejected": "limit"});
    }
    match serde_json::from_value::<Report>(carried.clone()) {
        Ok(report) if report.validate().is_ok() => {
            serde_json::to_value(&report).unwrap_or(serde_json::Value::Null)
        }
        _ => serde_json::json!({"rejected": "malformed"}),
    }
}
