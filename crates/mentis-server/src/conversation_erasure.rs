//! The owner's permanent deletion of a Conversation, natively: `POST /fluid/api/conversations/<id>/
//! delete` and `/cleanup` (`fluid.commands.delete_conversation`, `cleanup_conversation`, and
//! `conversation/erasure.py`'s `delete`, `cleanup` and `retry_pending`), rule for rule.
//!
//! What it erases is read by `mentis_ops::erasure` (the same inventory and token the impact read
//! shows), inside the deletion's own transaction. The erasure itself is the one sanctioned writer,
//! [`Txn::erase`], which also merges the search indexes; the ledger is `mentis_record::ledger`.
//! Nothing else here writes the record but ordinary appends: the files' purge acts and links, and
//! the cleanup's own act.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use mentis_ops::erasure::{self as reads, Inventory};
use mentis_record::ledger::{self, Holding};
use mentis_record::pyjson::{Py, dict};
use mentis_record::write::{ActRecord, Table, Txn, WriteError, Writer};
use mentis_record::{Flow, Param, ReadScope, erasure_digest};
use serde_json::Value as Json;

use crate::artifacts::{R, Rec, Stop, text_col};
use crate::turns::{act_at, link_at, owner};

pub const DELETE: &str = "delete";
pub const CLEANUP: &str = "cleanup";
const PURGE: &str = "artifact-purged";
const PURGE_WHY: &str = "its conversation was permanently deleted";
const EXTRACTIONS: [&str; 2] = ["derived", "extractions"];
/// `Store.checkpoint`'s defaults.
const CHECKPOINT_TRIES: u32 = 20;
const CHECKPOINT_WAIT: Duration = Duration::from_millis(50);

const LIVE_HELD: &str = "SELECT id, json_extract(body, '$.locator') FROM entry WHERE family = 'admission' AND json_extract(body, '$.content') = 'held'";
const PURGED: &str = "SELECT 1 FROM entry WHERE link_relation = 'purged' AND link_to = ? LIMIT 1";
const ERASURE_ROWS: &str =
    "SELECT tbl, row_id, row_hash, residual FROM erasure WHERE deletion = ? ORDER BY seq";
const ALREADY_ERASED: &str = "SELECT 1 FROM erasure WHERE tbl = ? AND row_id = ?";

/// This module's own statements, for the door's query-plan guard.
pub const STATEMENTS: [&str; 4] = [LIVE_HELD, PURGED, ERASURE_ROWS, ALREADY_ERASED];

/// Which command a path names, and its Conversation (as sent).
pub fn parse_path(path: &str) -> Option<(&'static str, String)> {
    let rest = path.strip_prefix("/fluid/api/conversations/")?;
    let (cid, verb) = rest.split_once('/')?;
    if cid.is_empty() || verb.contains('/') {
        return None;
    }
    match verb {
        DELETE => Some((DELETE, cid.to_owned())),
        CLEANUP => Some((CLEANUP, cid.to_owned())),
        _ => None,
    }
}

/// What a command decided.
#[derive(Clone, Debug)]
pub enum Outcome {
    /// Its status and answer (the cursor is the door's to add on a 200).
    Answer(u16, Py),
    /// A case Python answers in words this doesn't hold.
    Unowned(&'static str),
}

fn refused(status: u16, mut body: Py) -> Outcome {
    body.set("refused", Py::Bool(true));
    Outcome::Answer(status, body)
}

fn op(error: mentis_ops::OpError) -> Stop {
    match error {
        mentis_ops::OpError::NotOwned { .. } => Stop::Forward("a reading Python has to make"),
        other => Stop::Write(WriteError::Refused {
            detail: other.to_string(),
        }),
    }
}

/// A job's read, its forward kept as an answer rather than a write error.
fn ran<T>(got: R<T>) -> Result<Result<T, &'static str>, WriteError> {
    match got {
        Ok(v) => Ok(Ok(v)),
        Err(Stop::Forward(why)) => Ok(Err(why)),
        Err(Stop::Write(e)) => Err(e),
    }
}

/// `fluid.commands._author(st, body)`, as the other Conversation commands ask it
/// (`conversation_commands::author`).
fn author(rec: &mut Rec<'_, '_>, body: &Json) -> R<Result<String, Outcome>> {
    use crate::fluid_commands::Decision;
    Ok(match crate::conversation_commands::author(rec, body)? {
        Ok(by) => Ok(by),
        Err(Decision::Refused { status, body } | Decision::Audited { status, body }) => {
            Err(Outcome::Answer(status, body))
        }
        Err(_) => Err(Outcome::Unowned("an author check Python has to answer")),
    })
}

// -- physical cleanup (`erasure.cleanup`) ---------------------------------------------------------

/// `held.remove` and what is left: the digests a live, unpurged Admission still holds.
fn live_digests(scope: &mut dyn ReadScope, wanted: &BTreeSet<String>) -> R<BTreeSet<String>> {
    let mut held = Vec::new();
    scope
        .query(LIVE_HELD, &[], &mut |r| {
            held.push((text_col(r, 0)?.unwrap_or_default(), text_col(r, 1)?));
            Ok(Flow::Continue)
        })
        .map_err(|e| {
            Stop::Write(WriteError::Refused {
                detail: e.to_string(),
            })
        })?;
    let mut live = BTreeSet::new();
    for (aid, locator) in held {
        let Some(d) = reads::digest_of(locator.map(Py::str).as_ref()) else {
            continue;
        };
        if !wanted.contains(&d) {
            continue;
        }
        let mut purged = false;
        scope
            .query(PURGED, &[Param::Text(&aid)], &mut |_| {
                purged = true;
                Ok(Flow::Stop)
            })
            .map_err(|e| {
                Stop::Write(WriteError::Refused {
                    detail: e.to_string(),
                })
            })?;
        if !purged {
            live.insert(d);
        }
    }
    Ok(live)
}

fn os_error(e: &std::io::Error) -> String {
    format!("OSError: {e}")
}

/// `_clean_files`: unlink each removed file's bytes where no live Admission holds the digest (the
/// holder check and the unlink one step under the write lock), then verify the path is absent and
/// the derived extractions gone. Unlink only: a blob may be a hardlink another Brain shares.
fn clean_files(writer: &Writer, root: &Path, files: &[Py]) -> Py {
    let digests: BTreeSet<String> = files
        .iter()
        .filter_map(|f| f.get("digest").filter(|d| d.truthy()).and_then(Py::as_str))
        .map(str::to_owned)
        .collect();
    let job_root = root.to_path_buf();
    let wanted = digests.clone();
    let under_lock = writer.run(move |tx| {
        let mut rec = Rec::new(tx, &job_root);
        let live = match live_digests(&mut rec.scope(), &wanted) {
            Ok(live) => live,
            Err(Stop::Write(e)) => return Err(e),
            Err(Stop::Forward(why)) => return Err(WriteError::Refused { detail: why.into() }),
        };
        let (mut removed, mut remaining, mut kept) = (Vec::new(), Vec::new(), Vec::new());
        let mut gone_now: Vec<(String, bool)> = Vec::new();
        for d in &wanted {
            if live.contains(d) {
                kept.push(d.clone());
                continue;
            }
            let path = reads::held_path(&job_root, d);
            match std::fs::remove_file(&path) {
                Ok(()) => removed.push(d.clone()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    remaining.push(dict([
                        ("digest", Py::str(d)),
                        ("what", Py::str("bytes")),
                        ("why", Py::str(os_error(&e))),
                    ]));
                    continue;
                }
            }
            gone_now.push((d.clone(), !path.exists()));
        }
        Ok((live, removed, remaining, kept, gone_now))
    });
    let (live, removed, mut remaining, kept, gone_now) = match under_lock {
        Ok(got) => got,
        Err(e) => {
            return dict([
                ("removed", Py::List(Vec::new())),
                ("absent", Py::List(Vec::new())),
                (
                    "remaining",
                    Py::List(vec![dict([
                        ("what", Py::str("files")),
                        ("why", Py::str(format!("RuntimeError: {e}"))),
                    ])]),
                ),
                ("verified", Py::Bool(false)),
            ]);
        }
    };
    let gone_now: HashMap<String, bool> = gone_now.into_iter().collect();
    let mut absent = Vec::new();
    for d in &digests {
        let Some(&gone) = gone_now.get(d) else {
            continue;
        };
        // `_forget_extractions`: extractions go with the last possession of their bytes
        let ext = root.join(EXTRACTIONS[0]).join(EXTRACTIONS[1]).join(d);
        if !live.contains(d) && ext.exists() {
            forget(&ext);
        }
        let ext_gone = !ext.exists();
        if gone && ext_gone {
            absent.push(d.clone());
        } else {
            remaining.push(dict([
                ("digest", Py::str(d)),
                ("what", Py::str(if gone { "extractions" } else { "bytes" })),
                ("why", Py::str("still on disk after removal")),
            ]));
        }
    }
    let verified = remaining.is_empty() && absent.len() + kept.len() == digests.len();
    let list = |v: Vec<String>| Py::List(v.into_iter().map(Py::str).collect());
    dict([
        ("removed", list(removed)),
        ("absent", list(absent)),
        ("remaining", Py::List(remaining)),
        ("kept_held_elsewhere", list(kept)),
        ("verified", Py::Bool(verified)),
    ])
}

/// `store.forget`'s `_rmtree`: the directory whole, tried again briefly while something still
/// holds a part of it; never fails.
fn forget(dir: &Path) {
    for attempt in 0..10_u64 {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => std::thread::sleep(Duration::from_millis(20 * (attempt + 1))),
        }
    }
}

/// `_clean_database`: the log checkpointed with TRUNCATE and verified empty.
fn clean_database(writer: &Writer, root: &Path) -> Py {
    let _ = root;
    let (result, why, size) = match writer.checkpoint_truncate(CHECKPOINT_TRIES, CHECKPOINT_WAIT) {
        Ok(ck) if ck.truncated => (ck.result, None, ck.wal_bytes),
        Ok(ck) => (
            ck.result,
            Some(
                "readers kept a snapshot open; the WAL still holds pages until the next checkpoint",
            ),
            ck.wal_bytes,
        ),
        Err(e) => {
            return dict([
                ("verified", Py::Bool(false)),
                ("why", Py::str(format!("RuntimeError: {e}"))),
            ]);
        }
    };
    let ok = result.len() == 3 && result[0] == 0 && result[1] == result[2] && size == 0;
    let mut out = dict([
        (
            "checkpoint",
            Py::List(result.into_iter().map(Py::int).collect()),
        ),
        ("wal_bytes", Py::int(size)),
        ("verified", Py::Bool(ok)),
    ]);
    if !ok {
        out.set(
            "why",
            Py::str(why.unwrap_or(
                "the write-ahead log still holds frames: another reader kept a snapshot open",
            )),
        );
    }
    out
}

/// `time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(at))`.
pub fn iso_utc(at: f64) -> String {
    let secs = at.floor() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// One deletion as `erasure.deleted` holds it.
#[derive(Clone, Debug)]
pub struct Deletion {
    pub at: Py,
    pub by: Py,
    pub act: String,
    pub detail: Py,
}

/// `_ledger_repaired`: the deletion's ledger line and erase set, present and whole, or written
/// again from the record (its act and erasure rows) when lost.
fn ledger_repaired(writer: &Writer, root: &Path, cid: &str, d: &Deletion) -> Py {
    let path = Py::str(mentis_record::ledger_path(root).display().to_string());
    let holding = ledger::ledger_holds(root, writer.corpus_id(), &d.act);
    let append = match holding {
        Ok(Holding::Whole) => return dict([("written", Py::Bool(true)), ("path", path)]),
        Ok(Holding::LineOnly) => false,
        Ok(Holding::Absent) => true,
        Err(why) => {
            return dict([
                ("written", Py::Bool(false)),
                ("path", path),
                (
                    "why",
                    Py::str(format!("the deletion ledger could not be written: {why}")),
                ),
            ]);
        }
    };
    let act = d.act.clone();
    let rows = writer.run(move |tx| {
        let mut out = Vec::new();
        tx.query(ERASURE_ROWS, &[Param::Text(&act)], &mut |r| {
            out.push((
                text_col(r, 0)?.unwrap_or_default(),
                text_col(r, 1)?.unwrap_or_default(),
                text_col(r, 2)?.unwrap_or_default(),
                text_col(r, 3)?.unwrap_or_default(),
            ));
            Ok(Flow::Continue)
        })?;
        Ok(out)
    });
    let rows = match rows {
        Ok(rows) => rows,
        Err(e) => {
            return dict([
                ("written", Py::Bool(false)),
                ("path", path),
                (
                    "why",
                    Py::str(format!("the deletion ledger could not be written: {e}")),
                ),
            ]);
        }
    };
    let digest = erasure_digest(
        rows.iter()
            .map(|(t, i, h, r)| (t.as_str(), i.as_str(), h.as_str(), r.as_str())),
    );
    let at = if d.at.truthy() {
        mentis_ops::window::reads::as_f64(&d.at)
    } else {
        0.0
    };
    let entry = dict([
        ("corpus_id", Py::str(writer.corpus_id())),
        ("conversation", Py::str(cid)),
        ("deletion", Py::str(&d.act)),
        ("digest", Py::str(digest)),
        ("rows", Py::int(rows.len())),
        ("at", d.at.clone()),
        ("at_iso", Py::str(iso_utc(at))),
        ("by", d.by.clone()),
        ("repaired", Py::Bool(true)),
    ]);
    let pairs: Vec<(String, String)> = rows.into_iter().map(|(t, i, _, _)| (t, i)).collect();
    let files = erased_files(&d.detail);
    match ledger::ledger_record(root, &entry, &pairs, &files, append) {
        Ok(_) => dict([
            ("written", Py::Bool(true)),
            ("path", path),
            ("repaired", Py::Bool(true)),
        ]),
        Err(e) => dict([
            ("written", Py::Bool(false)),
            ("path", path),
            (
                "why",
                Py::str(format!("the deletion ledger could not be written: {e}")),
            ),
        ]),
    }
}

/// The files a deletion act names (`detail.files`), as its erase set holds them.
fn erased_files(detail: &Py) -> Vec<ledger::ErasedFile> {
    detail
        .get("files")
        .and_then(Py::as_list)
        .unwrap_or(&[])
        .iter()
        .filter_map(|f| {
            Some((
                f.get("admission")?.as_str()?.to_owned(),
                f.get("digest").and_then(Py::as_str).map(str::to_owned),
            ))
        })
        .collect()
}

/// Fresh ids: `<prefix>-<12 hex>`.
pub type NewId = Box<dyn FnMut(&str) -> String + Send>;

/// The clock and fresh ids a command writes with.
#[derive(Clone)]
pub struct Clock {
    pub now: std::sync::Arc<dyn Fn() -> f64 + Send + Sync>,
    pub new_id: std::sync::Arc<std::sync::Mutex<NewId>>,
}

impl Clock {
    pub fn new(
        now: impl Fn() -> f64 + Send + Sync + 'static,
        new_id: impl FnMut(&str) -> String + Send + 'static,
    ) -> Clock {
        Clock {
            now: std::sync::Arc::new(now),
            new_id: std::sync::Arc::new(std::sync::Mutex::new(Box::new(new_id))),
        }
    }

    pub fn id(&self, prefix: &str) -> String {
        (self
            .new_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))(prefix)
    }
}

/// A Conversation's state, its deletion (`erasure.deleted(cv).get(cid)` with its act's detail)
/// and the owner, as one snapshot holds them.
struct Standing {
    state: &'static str,
    deletion: Option<Deletion>,
    owner: Option<String>,
}

fn standing(writer: &Writer, root: &Path, cid: &str) -> Result<Standing, WriteError> {
    let (root, cid) = (root.to_path_buf(), cid.to_owned());
    writer.run(move |tx| {
        let mut rec = Rec::new(tx, &root);
        let got = (|| -> R<Standing> {
            let state = reads::conversation_state(&mut rec.scope(), &cid).map_err(op)?;
            let found = reads::deletion_of(&mut rec.scope(), &cid).map_err(op)?;
            let d = match found {
                Some((at, by, act)) => {
                    let detail = reads::act_detail(&mut rec.scope(), &act).map_err(op)?;
                    Some(Deletion {
                        at,
                        by,
                        act,
                        detail,
                    })
                }
                None => None,
            };
            Ok(Standing {
                state,
                deletion: d,
                owner: owner(&mut rec)?,
            })
        })();
        match got {
            Ok(v) => Ok(v),
            Err(Stop::Write(e)) => Err(e),
            Err(Stop::Forward(why)) => Err(WriteError::Refused { detail: why.into() }),
        }
    })
}

/// `erasure.cleanup(cv, cid, by=by)`: ONE physical cleanup attempt, verified and recorded
/// (`conversation-erasure-cleanup`). `Ok(None)`: the Conversation was never deleted.
pub fn cleanup(
    writer: &Writer,
    root: &Path,
    cid: &str,
    by: Option<&str>,
    clock: &mut Clock,
) -> Result<Option<Py>, WriteError> {
    let Standing {
        deletion,
        owner: owner_id,
        ..
    } = standing(writer, root, cid)?;
    let Some(d) = deletion else {
        return Ok(None);
    };
    let files: Vec<Py> = d
        .detail
        .get("files")
        .and_then(Py::as_list)
        .unwrap_or(&[])
        .to_vec();
    let fs = clean_files(writer, root, &files);
    let db = clean_database(writer, root);
    let ledger_said = ledger_repaired(writer, root, cid, &d);
    let yes = |v: &Py, k: &str| v.get(k).is_some_and(Py::truthy);
    let done = yes(&fs, "verified") && yes(&db, "verified") && yes(&ledger_said, "written");
    let mut reasons: Vec<String> = Vec::new();
    if !yes(&fs, "verified") {
        let n = fs
            .get("remaining")
            .and_then(Py::as_list)
            .map_or(0, <[Py]>::len);
        reasons.push(format!("{n} file(s) still on disk"));
    }
    if !yes(&db, "verified")
        && let Some(why) = db.get("why").and_then(Py::as_str).filter(|w| !w.is_empty())
    {
        reasons.push(why.to_owned());
    }
    if !yes(&ledger_said, "written")
        && let Some(why) = ledger_said
            .get("why")
            .and_then(Py::as_str)
            .filter(|w| !w.is_empty())
    {
        reasons.push(why.to_owned());
    }
    let status = dict([
        ("status", Py::str(if done { "completed" } else { "failed" })),
        ("database", db),
        ("files", fs),
        ("ledger", ledger_said),
        (
            "reason",
            if done {
                Py::None
            } else {
                Py::str(reasons.join("; "))
            },
        ),
    ]);
    let actor = by
        .filter(|b| !b.is_empty())
        .map(str::to_owned)
        .or(owner_id)
        .unwrap_or_else(|| "mentis".to_owned());
    let now = (clock.now)();
    let id = clock.id("opr");
    let (job_cid, job_act, job_status) = (cid.to_owned(), d.act.clone(), status.clone());
    writer
        .run(move |tx| {
            tx.append_act(&ActRecord {
                id: id.clone(),
                at: now,
                actor,
                act: reads::CLEANUP_ACT.into(),
                conversation: Some(job_cid.clone()),
                turn: None,
                execution: None,
                runtime: None,
                because: None,
                caused_by: None,
                about: Some(Py::List(vec![Py::str(&job_cid), Py::str(&job_act)])),
                detail: Some(job_status),
            })?;
            Ok(id)
        })
        .map(|aid| {
            let mut out = status;
            out.set("act", Py::str(aid));
            out.set("at", Py::Float((clock.now)()));
            Some(out)
        })
}

/// `erasure.retry_pending(cv, by=by, besides=...)`: cleanup again for every deleted Conversation
/// whose latest attempt is not `completed` -- asked only by an explicit act, never on a timer.
pub fn retry_pending(
    writer: &Writer,
    root: &Path,
    by: Option<&str>,
    besides: &[&str],
    clock: &mut Clock,
) -> Vec<Py> {
    let job_root = root.to_path_buf();
    let pending = writer.run(move |tx| {
        let mut rec = Rec::new(tx, &job_root);
        let mut scope = rec.scope();
        let all = reads::deleted_all(&mut scope).map_err(|e| WriteError::Refused {
            detail: e.to_string(),
        })?;
        let mut out = Vec::new();
        for cid in all {
            let st = reads::cleanup_status(&mut scope, &cid).map_err(|e| WriteError::Refused {
                detail: e.to_string(),
            })?;
            if st.get("status").and_then(Py::as_str) != Some("completed") {
                out.push(cid);
            }
        }
        Ok(out)
    });
    let mut out = Vec::new();
    for cid in pending.unwrap_or_default() {
        if besides.contains(&cid.as_str()) {
            continue;
        }
        match cleanup(writer, root, &cid, by, clock) {
            Ok(Some(got)) => out.push(dict([
                ("conversation", Py::str(&cid)),
                ("status", got.get("status").cloned().unwrap_or(Py::None)),
            ])),
            Ok(None) => {}
            Err(e) => out.push(dict([
                ("conversation", Py::str(&cid)),
                ("status", Py::str("failed")),
                ("reason", Py::str(format!("RuntimeError: {e}"))),
            ])),
        }
    }
    out
}

/// `POST /fluid/api/conversations/<id>/cleanup` {author}: the owner's Finish cleanup. Owner only;
/// 409 `not-deleted` for a Conversation that is not deleted.
pub fn cleanup_command(
    writer: &Writer,
    root: &Path,
    cid: &str,
    body: &Json,
    clock: &mut Clock,
) -> Result<Outcome, WriteError> {
    let (job_root, job_cid, job_body) = (root.to_path_buf(), cid.to_owned(), body.clone());
    let checked = writer.run(move |tx| {
        let mut rec = Rec::new(tx, &job_root);
        ran((|| -> R<Result<String, Outcome>> {
            let by = match author(&mut rec, &job_body)? {
                Ok(by) => by,
                Err(answer) => return Ok(Err(answer)),
            };
            if owner(&mut rec)?.as_deref() != Some(by.as_str()) {
                return Ok(Err(refused(
                    403,
                    dict([
                        (
                            "error",
                            Py::str("only the owner can finish a deletion's cleanup"),
                        ),
                        ("code", Py::str("owner-only")),
                        ("conversation", Py::str(&job_cid)),
                    ]),
                )));
            }
            let state = reads::conversation_state(&mut rec.scope(), &job_cid).map_err(op)?;
            if state != "deleted" {
                return Ok(Err(refused(
                    409,
                    dict([
                        (
                            "error",
                            Py::str("this conversation has not been permanently deleted"),
                        ),
                        ("code", Py::str("not-deleted")),
                        ("conversation", Py::str(&job_cid)),
                    ]),
                )));
            }
            Ok(Ok(by))
        })())
    })?;
    let by = match checked {
        Err(why) => return Ok(Outcome::Unowned(why)),
        Ok(Err(answer)) => return Ok(answer),
        Ok(Ok(by)) => by,
    };
    let Some(got) = cleanup(writer, root, cid, Some(&by), clock)? else {
        return Ok(Outcome::Unowned(
            "a deletion that went while it was cleaned",
        ));
    };
    Ok(Outcome::Answer(
        200,
        dict([
            ("conversation", Py::str(cid)),
            ("deleted", Py::Bool(true)),
            ("physical_cleanup", got),
        ]),
    ))
}

// -- the deletion (`erasure.delete`) --------------------------------------------------------------

/// What only the door observes of the work in the Conversation (`in_flight`, `dispatching_now`):
/// the same as the Conversation state commands' Trash ([`crate::conversation_commands::Here`]).
pub use crate::conversation_commands::Here;

/// Why the deletion's transaction did not write.
enum Inside {
    Refused(Py),
    Unowned(&'static str),
}

/// What the deletion committed.
struct Committed {
    aid: String,
    rows: usize,
    digest: String,
    inv: Inventory,
    imp: Py,
    counts: Py,
    purged: Vec<String>,
    held_ms: f64,
}

/// THE DELETIONS THIS PROCESS IS COMMITTING, per ledger: how many were ever begun, and how many are
/// open now. Between a deletion's ledger line (written first) and its commit, the ledger lists a
/// deletion the Brain does not hold yet and every read is refused. That is the one refusal the
/// pulse answers around ([`CommitMark::overlapped`]); a ledger that lists a deletion nobody here
/// is committing (a Brain restored from before it, a deletion whose ledger could not be put back)
/// has no open commit, and stays refused.
static COMMITS: Mutex<BTreeMap<PathBuf, (u64, u32)>> = Mutex::new(BTreeMap::new());
/// Told each time one of them is over.
static COMMITTED: Condvar = Condvar::new();

fn commits(ledger: &Path, change: impl FnOnce(&mut (u64, u32))) -> (u64, u32) {
    let mut all = COMMITS.lock().unwrap_or_else(PoisonError::into_inner);
    let entry = all.entry(ledger.to_path_buf()).or_default();
    change(entry);
    *entry
}

/// One deletion, from before its ledger line until it committed or its line was taken back out.
#[must_use = "the commit is over when this is dropped"]
pub struct Committing(PathBuf);

impl Committing {
    pub fn begin(root: &Path) -> Self {
        let ledger = mentis_record::ledger_path(root);
        commits(&ledger, |(begun, open)| {
            *begun += 1;
            *open += 1;
        });
        Self(ledger)
    }
}

impl Drop for Committing {
    fn drop(&mut self) {
        commits(&self.0, |(_, open)| *open -= 1);
        COMMITTED.notify_all();
    }
}

/// Taken before a read, asked after the ledger gate refused it.
pub struct CommitMark {
    ledger: PathBuf,
    begun: u64,
    open: u32,
}

impl CommitMark {
    pub fn take(root: &Path) -> Self {
        let ledger = mentis_record::ledger_path(root);
        let (begun, open) = commits(&ledger, |_| {});
        Self {
            ledger,
            begun,
            open,
        }
    }

    /// Whether a deletion was being committed at any moment since the mark: one open then, one
    /// open now, or one begun in between (it may already be over by now).
    pub fn overlapped(&self) -> bool {
        let (begun, open) = commits(&self.ledger, |_| {});
        self.open > 0 || open > 0 || begun != self.begun
    }

    /// Wait until no deletion is being committed, at most `wait`: whether none is.
    pub fn over(&self, wait: Duration) -> bool {
        let all = COMMITS.lock().unwrap_or_else(PoisonError::into_inner);
        let (all, _) = COMMITTED
            .wait_timeout_while(all, wait, |all| {
                all.get(&self.ledger).is_some_and(|(_, open)| *open > 0)
            })
            .unwrap_or_else(PoisonError::into_inner);
        all.get(&self.ledger).is_none_or(|(_, open)| *open == 0)
    }
}

fn ms(since: Instant) -> f64 {
    (since.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0
}

/// `_perform`'s ledger half, inside the transaction: the ledger as it was (to take this deletion
/// back out if the commit does not happen), then its erase set and line, fsynced.
struct LedgerUndo {
    root: PathBuf,
    previous: Option<Vec<u8>>,
    sidecar: PathBuf,
    armed: bool,
    /// Held as long as this is: past the commit, or past the undo.
    committing: Option<Committing>,
}

impl LedgerUndo {
    /// `_undo_ledger`: the deletion did not happen. Where the ledger can't be put back, it lists
    /// a deletion the Brain does not hold, and the gate refuses every read and write until a
    /// reapply or repair; `touched` makes this process look at once, as Python's does.
    fn undo(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        // the erase set first: without it no intent of this deletion stays
        let removed = match std::fs::remove_file(&self.sidecar) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
        let restored = removed.and_then(|()| {
            if ledger::ledger_snapshot(&self.root)? != self.previous {
                ledger::ledger_restore(&self.root, self.previous.as_deref())?;
            }
            Ok(())
        });
        if let Err(why) = restored {
            eprintln!(
                "mentis: a deletion did not commit and the deletion ledger could not be put back \
                 ({why}); this Brain is not served until the owner reapplies the deletion"
            );
        }
        mentis_record::ledger_touched();
    }
}

/// `_delete_now` and `_perform`: one transaction.
#[allow(clippy::too_many_arguments)]
fn delete_now(
    tx: &mut Txn<'_>,
    root: &Path,
    corpus_id: &str,
    cid: &str,
    by: &str,
    token: &str,
    here: &Here,
    now: f64,
    clock: &Clock,
    undo: &mut LedgerUndo,
) -> Result<Result<Committed, Inside>, WriteError> {
    let t0 = Instant::now();
    let mut ids = clock
        .new_id
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let new_id: &mut dyn FnMut(&str) -> String = &mut **ids;
    let mut rec = Rec::new(tx, root);
    let inside = (|| -> R<Result<(), Inside>> {
        let state = reads::conversation_state(&mut rec.scope(), cid).map_err(op)?;
        if state != "trashed" {
            return Ok(Err(Inside::Refused(reads::not_in_trash(cid, state).0)));
        }
        // Trash's work check (`Conversations._flight`), read INSIDE this write: Python reads it
        // before the write and re-checks `_flight_unchanged` inside, retrying when the record
        // moved; read under the write lock nothing can move, so the answer is the one Python
        // gives when nothing did.
        let flight =
            crate::conversation_commands::work_in_flight(&mut rec, cid, &here.dispatching, now)?;
        let running = flight.running.max(here.running);
        let (waiting, pending) = (flight.waiting, flight.pending);
        if running > 0 || waiting > 0 || pending > 0 {
            return Ok(Err(Inside::Refused(dict([
                (
                    "error",
                    Py::str(crate::conversation_commands::trash_refusal_words(
                        running, waiting, pending,
                    )),
                ),
                ("code", Py::str("work-in-flight")),
                ("conversation", Py::str(cid)),
                ("running", Py::int(running as i64)),
                ("waiting", Py::int(waiting as i64)),
                ("pending", Py::int(pending as i64)),
            ]))));
        }
        if let Some(refusal) = reads::index_refusal(&mut rec.scope(), root, cid).map_err(op)? {
            return Ok(Err(Inside::Refused(refusal)));
        }
        Ok(Ok(()))
    })();
    match inside {
        Ok(Ok(_)) => {}
        Ok(Err(why)) => return Ok(Err(why)),
        Err(Stop::Forward(why)) => return Ok(Err(Inside::Unowned(why))),
        Err(Stop::Write(e)) => return Err(e),
    }
    rec.tx.catch_up_index()?;
    let (inv, imp) = {
        let mut scope = rec.scope();
        let inv = match reads::inventory(&mut scope, root, cid) {
            Ok(inv) => inv,
            Err(mentis_ops::OpError::NotOwned { .. }) => {
                return Ok(Err(Inside::Unowned("an inventory Python has to read")));
            }
            Err(e) => {
                return Err(WriteError::Refused {
                    detail: e.to_string(),
                });
            }
        };
        let imp = match reads::impact_of(&mut scope, &inv) {
            Ok(imp) => imp,
            Err(mentis_ops::OpError::NotOwned { .. }) => {
                return Ok(Err(Inside::Unowned("an impact Python has to read")));
            }
            Err(e) => {
                return Err(WriteError::Refused {
                    detail: e.to_string(),
                });
            }
        };
        (inv, imp)
    };
    if imp.get("token").and_then(Py::as_str) != Some(token) {
        return Ok(Err(Inside::Refused(dict([
            (
                "error",
                Py::str("what this deletion would do has changed since it was shown; look again"),
            ),
            ("code", Py::str("impact-changed")),
            ("conversation", Py::str(cid)),
            ("impact", imp),
        ]))));
    }
    let mut counts = imp.get("counts").cloned().unwrap_or_else(|| dict([]));
    counts.set("files_removed", Py::int(inv.files_removed.len()));
    counts.set("files_kept", Py::int(inv.files_kept.len()));
    counts.set("surviving_records", Py::int(inv.surviving.len()));
    // the files' purge records
    let mut purged = Vec::new();
    for f in &inv.files_removed {
        let digest = f.digest.as_deref().map_or(Py::None, Py::str);
        let aid = match act_at(
            &mut rec,
            now,
            new_id,
            by,
            PURGE,
            None,
            None,
            None,
            Py::str(PURGE_WHY),
            None,
            vec![Py::str(&f.id)],
            dict([("digest", digest), ("shared_with", Py::List(Vec::new()))]),
        ) {
            Ok(aid) => aid,
            Err(Stop::Forward(why)) => return Ok(Err(Inside::Unowned(why))),
            Err(Stop::Write(e)) => return Err(e),
        };
        match link_at(
            &mut rec, now, new_id, &aid, &f.id, "purged", PURGE_WHY, by, &None,
        ) {
            Ok(_) => {}
            Err(Stop::Forward(why)) => return Ok(Err(Inside::Unowned(why))),
            Err(Stop::Write(e)) => return Err(e),
        }
        purged.push(aid);
    }
    // the deletion act's own id (`uuid4`), drawn after the purge records' as Python draws it
    let deletion_id = new_id("opr");
    let deletion_id = deletion_id.as_str();
    undo.sidecar = mentis_record::erase_set_dir(root).join(format!("{deletion_id}.json"));
    // rows already erased are not erased twice
    let mut targets: Vec<(Table, String)> = Vec::new();
    for (t, r) in inv.targets() {
        let mut done = false;
        rec.tx.query(
            ALREADY_ERASED,
            &[Param::Text(t), Param::Text(&r)],
            &mut |_| {
                done = true;
                Ok(Flow::Stop)
            },
        )?;
        if !done {
            let table = match t {
                "entry" => Table::Entry,
                "operational" => Table::Operational,
                _ => Table::Delivery,
            };
            targets.push((table, r));
        }
    }
    let files: Vec<Py> = inv
        .files_removed
        .iter()
        .map(|f| {
            dict([
                ("admission", Py::str(&f.id)),
                ("digest", f.digest.as_deref().map_or(Py::None, Py::str)),
            ])
        })
        .collect();
    let record = ActRecord {
        id: deletion_id.to_owned(),
        at: now,
        actor: by.to_owned(),
        act: reads::DELETED.into(),
        conversation: Some(cid.to_owned()),
        turn: None,
        execution: None,
        runtime: None,
        because: None,
        caused_by: None,
        about: Some(Py::List(vec![Py::str(cid)])),
        detail: Some(dict([
            (
                "authorized",
                dict([
                    ("by", Py::str(by)),
                    ("route", Py::str("fluid")),
                    ("impact_token", Py::str(token)),
                ]),
            ),
            ("impact", counts.clone()),
            ("files", Py::List(files.clone())),
        ])),
    };
    rec.tx.set_erasing(true);
    let erased = rec.tx.erase(&record, &targets);
    rec.tx.set_erasing(false);
    let erased = erased?;
    // THE LEDGER BEFORE IT CHANGES, so a deletion that does not commit can be taken back out
    undo.previous = ledger::ledger_snapshot(root).map_err(|e| WriteError::Refused {
        detail: e.to_string(),
    })?;
    undo.armed = true;
    undo.committing = Some(Committing::begin(root));
    let at = now;
    let entry = dict([
        ("corpus_id", Py::str(corpus_id)),
        ("conversation", Py::str(cid)),
        ("deletion", Py::str(deletion_id)),
        ("digest", Py::str(&erased.digest)),
        ("rows", Py::int(erased.rows)),
        ("at", Py::Float(at)),
        ("at_iso", Py::str(iso_utc(at))),
        ("by", Py::str(by)),
    ]);
    let pairs: Vec<(String, String)> = erased
        .planned
        .iter()
        .map(|(t, r, _, _)| (t.name().to_owned(), r.clone()))
        .collect();
    if let Err(exc) = ledger::ledger_record(
        root,
        &entry,
        &pairs,
        &erased_files(&dict([("files", Py::List(files))])),
        true,
    ) {
        undo.undo();
        return Ok(Err(Inside::Refused(dict([
            (
                "error",
                Py::str(format!(
                    "the deletion ledger could not be written, so nothing was deleted: {exc}. Make {} writable and try again",
                    mentis_record::ledger_path(root).display()
                )),
            ),
            ("code", Py::str("ledger-unwritable")),
            ("conversation", Py::str(cid)),
        ]))));
    }
    Ok(Ok(Committed {
        aid: deletion_id.to_owned(),
        rows: erased.rows,
        digest: erased.digest,
        inv,
        imp,
        counts,
        purged,
        held_ms: ms(t0),
    }))
}

/// `fluid.commands.delete_conversation` {author, token}: PERMANENT DELETION, the owner only, from
/// Trash, Trash's work check passing, `token` the impact read now. A retry of a deletion already
/// done with the same token answers what it did. After the commit the answer says `pending`, and
/// one cleanup attempt (then the retry of earlier ones) runs once, after it (`after`).
pub fn delete_command(
    writer: &Writer,
    root: &Path,
    cid: &str,
    body: &Json,
    here: &Here,
    clock: &mut Clock,
) -> Result<(Outcome, bool), WriteError> {
    let started = Instant::now();
    let (job_root, job_cid, job_body) = (root.to_path_buf(), cid.to_owned(), body.clone());
    // the author, the token, and a replay of a deletion already done
    let first = writer.run(move |tx| {
        let mut rec = Rec::new(tx, &job_root);
        ran((|| -> R<Result<(String, String), Outcome>> {
            let by = match author(&mut rec, &job_body)? {
                Ok(by) => by,
                Err(answer) => return Ok(Err(answer)),
            };
            let token = match job_body.get("token") {
                Some(Json::String(t)) if !t.is_empty() => t.clone(),
                _ => {
                    return Ok(Err(Outcome::Answer(
                        400,
                        dict([
                            (
                                "error",
                                Py::str("\"token\" is the impact token from deletion-impact"),
                            ),
                            ("kind", Py::str("BadRequest")),
                        ]),
                    )));
                }
            };
            Ok(Ok((by, token)))
        })())
    })?;
    let (by, token) = match first {
        Err(why) => return Ok((Outcome::Unowned(why), false)),
        Ok(Err(answer)) => return Ok((answer, false)),
        Ok(Ok(got)) => got,
    };
    let Standing {
        state,
        deletion,
        owner: owner_id,
    } = standing(writer, root, cid)?;
    if state == "deleted" {
        let Some(d) = deletion else {
            return Ok((Outcome::Unowned("a deleted Conversation with no deletion act"), false));
        };
        let same = d
            .detail
            .get("authorized")
            .and_then(|a| a.get("impact_token"))
            .and_then(Py::as_str)
            == Some(token.as_str());
        if same {
            // A REPLAY FINISHES WHAT IS NOT FINISHED
            let status = replay_status(writer, root, cid)?;
            let physical = if status.get("status").and_then(Py::as_str) == Some("completed") {
                status
            } else {
                cleanup(writer, root, cid, Some(&by), clock)?.unwrap_or(status)
            };
            let tomb = tombstone_now(writer, root, cid)?;
            return Ok((
                Outcome::Answer(
                    200,
                    dict([
                        ("conversation", Py::str(cid)),
                        ("deleted", Py::Bool(true)),
                        ("replayed", Py::Bool(true)),
                        ("physical_cleanup", physical),
                        ("tombstone", tomb),
                    ]),
                ),
                false,
            ));
        }
        return Ok((
            refused(
                409,
                dict([
                    (
                        "error",
                        Py::str("This conversation was already permanently deleted."),
                    ),
                    ("code", Py::str("conversation-deleted")),
                    ("conversation", Py::str(cid)),
                ]),
            ),
            false,
        ));
    }
    // `erasure.delete`: the owner only
    if owner_id.as_deref() != Some(by.as_str()) {
        return Ok((
            refused(
                403,
                dict([
                    (
                        "error",
                        Py::str("only the owner can permanently delete a conversation"),
                    ),
                    ("code", Py::str("owner-only")),
                    ("conversation", Py::str(cid)),
                ]),
            ),
            false,
        ));
    }
    let (job_root, job_cid, job_by, job_token, corpus_id, job_clock, job_here) = (
        root.to_path_buf(),
        job_cid.clone(),
        by.clone(),
        token.clone(),
        writer.corpus_id().to_owned(),
        clock.clone(),
        here.clone(),
    );
    let mut undo = LedgerUndo {
        root: root.to_path_buf(),
        previous: None,
        sidecar: PathBuf::new(),
        armed: false,
        committing: None,
    };
    let undo_cell = std::sync::Arc::new(std::sync::Mutex::new(None::<LedgerUndo>));
    let undo_back = undo_cell.clone();
    let decided = std::sync::Arc::new(std::sync::Mutex::new(None::<Inside>));
    let decided_back = decided.clone();
    let ran = writer.run(move |tx| {
        // the deletion's moment, taken under the writer lock, as Python takes it
        let now = (job_clock.now)();
        let got = delete_now(
            tx, &job_root, &corpus_id, &job_cid, &job_by, &job_token, &job_here, now, &job_clock,
            &mut undo,
        );
        *undo_back
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(undo);
        match got {
            Ok(Ok(done)) => Ok(done),
            Ok(Err(inside)) => {
                *decided_back
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(inside);
                Err(WriteError::Refused {
                    detail: "the deletion was refused".into(),
                })
            }
            Err(e) => Err(e),
        }
    });
    let mut undo = undo_cell
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let done = match ran {
        Ok(done) => done,
        Err(e) => {
            // the commit did not happen: the ledger is put back as it was
            if let Some(u) = undo.as_mut() {
                u.undo();
            }
            match decided
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                Some(Inside::Unowned(why)) => return Ok((Outcome::Unowned(why), false)),
                Some(Inside::Refused(refusal)) => {
                    let code = refusal
                        .get("code")
                        .and_then(Py::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let status = match code.as_str() {
                        "impact-changed" | "not-in-trash" => 409,
                        "owner-only" => 403,
                        _ => 422,
                    };
                    return Ok((refused(status, refusal), false));
                }
                None => return Err(e),
            }
        }
    };
    // COMMITTED: from here nothing undoes the ledger
    let body = dict([
        ("conversation", Py::str(cid)),
        ("deleted", Py::Bool(true)),
        ("act", Py::str(&done.aid)),
        ("erased_rows", Py::int(done.rows)),
        ("digest", Py::str(&done.digest)),
        ("counts", done.counts.clone()),
        (
            "purged",
            Py::List(done.purged.iter().map(Py::str).collect()),
        ),
        (
            "files_kept",
            done.imp
                .get("files_kept")
                .cloned()
                .unwrap_or(Py::List(Vec::new())),
        ),
        ("surviving_records", Py::List(done.inv.surviving.clone())),
        (
            "physical_cleanup",
            dict([
                ("status", Py::str("pending")),
                ("act", Py::None),
                ("at", Py::None),
                ("reason", Py::str("cleanup runs after this answer, once")),
            ]),
        ),
        ("earlier_cleanups_retried", Py::List(Vec::new())),
        (
            "ledger",
            Py::str(mentis_record::ledger_path(root).display().to_string()),
        ),
        ("writer_held_ms", Py::Float(done.held_ms)),
        ("total_ms", Py::Float(ms(started))),
        ("cannot_erase", reads::cannot_erase()),
    ]);
    Ok((Outcome::Answer(200, body), true))
}

/// After a deletion's answer: one cleanup attempt, then the retry of earlier ones (`_cleanup_soon`,
/// run once by the request that deleted, never by a timer).
pub fn after(writer: &Writer, root: &Path, cid: &str, by: &str, clock: &mut Clock) {
    let _ = cleanup(writer, root, cid, Some(by), clock);
    let _ = retry_pending(writer, root, Some(by), &[cid], clock);
}

fn replay_status(writer: &Writer, root: &Path, cid: &str) -> Result<Py, WriteError> {
    let (root, cid) = (root.to_path_buf(), cid.to_owned());
    writer.run(move |tx| {
        let mut rec = Rec::new(tx, &root);
        reads::cleanup_status(&mut rec.scope(), &cid).map_err(|e| WriteError::Refused {
            detail: e.to_string(),
        })
    })
}

fn tombstone_now(writer: &Writer, root: &Path, cid: &str) -> Result<Py, WriteError> {
    let (root, cid) = (root.to_path_buf(), cid.to_owned());
    writer.run(move |tx| {
        let mut rec = Rec::new(tx, &root);
        reads::tombstone(&mut rec.scope(), &cid)
            .map(|t| t.unwrap_or(Py::None))
            .map_err(|e| WriteError::Refused {
                detail: e.to_string(),
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mentis_record::write::WriterConfig;
    use mentis_record::{BrainOpener, ReadClass, RecordReader};

    /// A deletion that did not commit, whose ledger can't be put back, gates the open writer and
    /// reader at their very next job and scope.
    #[test]
    fn a_ledger_that_cannot_be_put_back_gates_the_running_brain_at_once() {
        let dir = std::env::temp_dir().join(format!("mentis-erasure-undo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.join("brain");
        mentis_record::Brain::create(&root).unwrap();
        let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
        let reader = mentis_record::Brain::open(&root).unwrap();
        let line = format!(
            "{{\"corpus_id\": \"{}\", \"conversation\": \"ent-000000000001\", \
             \"deletion\": \"opr-000000000001\", \"erase_set\": \"opr-000000000001.json\"}}\n",
            writer.corpus_id()
        );
        // the ledger can't be written: where it would be written beside is taken by a folder
        let mut beside = mentis_record::ledger_path(&root).into_os_string();
        beside.push(".partial");
        std::fs::create_dir_all(&beside).unwrap();
        // both look just now, with no ledger; then a deletion's line is there, which this process
        // would not look at again for the watch's interval
        writer.run(|_| Ok(())).unwrap();
        drop(reader.read_scope(ReadClass::Agent).unwrap());
        std::fs::write(mentis_record::ledger_path(&root), line).unwrap();
        let mut undo = LedgerUndo {
            root: root.clone(),
            previous: Some(Vec::new()),
            sidecar: mentis_record::erase_set_dir(&root).join("opr-000000000001.json"),
            armed: true,
            committing: None,
        };
        undo.undo();
        assert!(matches!(
            writer.run(|_| Ok(())),
            Err(WriteError::DeletionsNotHeld { .. })
        ));
        assert!(matches!(
            reader.read_scope(ReadClass::Agent).map(drop),
            Err(mentis_record::RecordError::DeletionsNotHeld { .. })
        ));
        drop((writer, reader, task));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
