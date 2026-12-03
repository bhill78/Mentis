//! Transactional durable holds and release claims for native drain.
//!
//! Admission is in [`super::drain`]. This module makes the record the queue: a held dispatch is
//! committed only while its caller's transaction-local check still permits the hold, and a release
//! claim is committed only while the hold is still standing. The actual start happens after a claim
//! and goes through the ordinary native start policy again; no loop, timer or retry lives here.

use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, Appended, Txn, WriteError, Writer};
use mentis_record::{Flow, Param};
use std::path::Path;

use super::drain::{DrainSnapshot, Phase};

pub const HELD: &str = "dispatch-held";
pub const RELEASED: &str = "dispatch-released";
pub const HOLD_ENDED: &str = "dispatch-hold-ended";
pub const WINDOW_SECONDS: u64 = 86_400;
pub const RELEASE_LIMIT: usize = 50;
pub const RELEASE_ATTEMPTS: i64 = 2;

pub type HoldCheck =
    Box<dyn for<'a> FnOnce(&mut Txn<'a>) -> Result<(), WriteError> + Send + 'static>;

pub struct DurableHold {
    pub writer: Writer,
    /// The exact in-memory drain decision this durable record claims.
    pub drain: DrainSnapshot,
    pub record: ActRecord,
    pub check: HoldCheck,
}

pub struct ReleaseClaim {
    pub writer: Writer,
    pub hold: String,
    pub record: ActRecord,
    /// One server process claims a hold once, however many bounded passes it runs.
    pub process: String,
    /// Withdrawal, owner stop, satisfaction and any other release policy, read in this transaction.
    pub check: HoldCheck,
}

pub struct EndHold {
    pub writer: Writer,
    pub hold: String,
    pub record: ActRecord,
    /// Withdrawal, owner stop, satisfaction, limit or another closure reason, checked atomically.
    pub check: HoldCheck,
}

#[derive(Clone, Debug)]
pub struct Claimed {
    pub appended: Appended,
    /// The hold this claim releases.
    pub hold: String,
    pub expectation: String,
    pub dispatch: Py,
    pub attempt: i64,
}

#[derive(Clone, Debug)]
pub struct PendingHold {
    pub hold: String,
    pub at: f64,
    pub expectation: String,
    pub dispatch: Py,
    pub started: bool,
    pub newer: bool,
    pub claims: i64,
    pub claimed_by_process: bool,
    pub conversation: Option<String>,
    pub turn: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ReleasePassItem {
    pub hold: String,
    pub expectation: String,
    pub act: String,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ReleasePass {
    pub released: Vec<ReleasePassItem>,
    pub not_released: Vec<ReleasePassItem>,
    pub errors: Vec<String>,
}

#[derive(Clone, Debug)]
struct StoredHold {
    seq: i64,
    at: f64,
    conversation: Option<String>,
    turn: Option<String>,
    expectation: String,
    dispatch: Py,
}

#[derive(Clone, Copy, Debug)]
struct Standing {
    started: bool,
    newer: bool,
    ended: bool,
    claims: i64,
    mine: i64,
}

impl Claimed {
    /// What the released dispatch says: the held one's own words, and why it starts now
    /// (`release_held`).
    pub fn said(&self) -> super::handoff::CallerSaid {
        let held = |name: &str| {
            self.dispatch
                .get(name)
                .and_then(Py::as_str)
                .filter(|words| !words.is_empty())
                .map(str::to_owned)
        };
        let released = format!(
            "released by {}: held for a deployment in {}",
            self.appended.id, self.hold
        );
        super::handoff::CallerSaid {
            because: Some(match held("because") {
                Some(because) => format!("{because}; {released}"),
                None => released,
            }),
            work: held("work"),
            question: held("question"),
            // `_held_dispatch` kept `deadline_s` as said, and the release dispatches with it.
            deadline_s: self
                .dispatch
                .get("deadline_s")
                .filter(|said| **said != Py::None)
                .cloned(),
        }
    }
}

impl DurableHold {
    pub fn commit(self) -> Result<Appended, String> {
        validate_hold(&self.record, &self.drain)?;
        let record = self.record;
        let expectation = record.caused_by.clone().expect("validated");
        let conversation = record.conversation.clone().expect("validated");
        let turn = record.turn.clone().expect("validated");
        self.writer
            .run(move |tx| {
                exact_request(tx, &expectation, &conversation, &turn)?;
                (self.check)(tx)?;
                tx.append_act(&record)
            })
            .map_err(|error| format!("dispatch-held was not committed: {error}"))
    }
}

impl ReleaseClaim {
    pub fn commit(self) -> Result<Claimed, String> {
        if self.hold.is_empty() || self.process.is_empty() {
            return Err("a release claim needs its hold and process identity".into());
        }
        let claim = self.record;
        let hold_id = self.hold;
        let process = self.process;
        self.writer
            .run(move |tx| {
                let hold = stored_hold(tx, &hold_id)?
                    .ok_or_else(|| refused("the named dispatch hold does not exist"))?;
                let attempt = standing_attempt(tx, &hold_id, &hold, &process)?;
                validate_claim(&claim, &hold_id, &hold, &process, attempt)?;
                (self.check)(tx)?;
                let appended = tx.append_act(&claim)?;
                Ok(Claimed {
                    appended,
                    hold: hold_id,
                    expectation: hold.expectation,
                    dispatch: hold.dispatch,
                    attempt,
                })
            })
            .map_err(|error| format!("dispatch-released was not committed: {error}"))
    }
}

impl EndHold {
    pub fn commit(self) -> Result<Appended, String> {
        if self.hold.is_empty() {
            return Err("an ended hold needs its hold identity".into());
        }
        let record = self.record;
        let hold_id = self.hold;
        self.writer
            .run(move |tx| {
                let hold = stored_hold(tx, &hold_id)?
                    .ok_or_else(|| refused("the named dispatch hold does not exist"))?;
                if standing(tx, &hold_id, &hold, "")?.ended {
                    return Err(refused("the dispatch hold was already ended"));
                }
                validate_end(&record, &hold_id, &hold)?;
                (self.check)(tx)?;
                tx.append_act(&record)
            })
            .map_err(|error| format!("dispatch-hold-ended was not committed: {error}"))
    }
}

/// Holds in the checked 24-hour recovery window which no pass has ended, oldest first. This is a
/// bounded-pass input, not a watcher; callers invoke it once at startup or when a drain ends.
pub fn pending(writer: &Writer, now: f64, process: &str) -> Result<Vec<PendingHold>, String> {
    if !now.is_finite() || process.is_empty() {
        return Err("a hold scan needs a finite clock and process identity".into());
    }
    let process = process.to_owned();
    writer
        .run(move |tx| {
            const SQL: &str = "SELECT id FROM operational WHERE act = 'dispatch-held' AND at >= ?1 \
                 ORDER BY seq";
            let mut ids = Vec::new();
            tx.query(
                SQL,
                &[Param::Real(now - WINDOW_SECONDS as f64)],
                &mut |row| {
                    if let Some(id) = row.value(0)?.text() {
                        ids.push(id.to_owned());
                    }
                    Ok(Flow::Continue)
                },
            )?;
            let mut out = Vec::new();
            for id in ids {
                let Some(hold) = stored_hold(tx, &id)? else {
                    continue;
                };
                let state = standing(tx, &id, &hold, &process)?;
                if !state.ended {
                    out.push(PendingHold {
                        hold: id,
                        at: hold.at,
                        expectation: hold.expectation,
                        dispatch: hold.dispatch,
                        started: state.started,
                        newer: state.newer,
                        claims: state.claims,
                        claimed_by_process: state.mine > 0,
                        conversation: hold.conversation,
                        turn: hold.turn,
                    });
                }
            }
            Ok(out)
        })
        .map_err(|error| format!("pending dispatch holds could not be read: {error}"))
}

/// One explicit bounded release pass. It is called only by startup or by the request that observes
/// a drain ending; it creates no watcher, timer or retry loop.
#[allow(clippy::too_many_arguments)]
pub fn run_pass(
    writer: &Writer,
    root: &Path,
    now: f64,
    pass: &str,
    process: &str,
    why: &str,
    new_id: &mut dyn FnMut(&str) -> String,
    start: &mut dyn FnMut(Claimed) -> Result<(), String>,
) -> Result<ReleasePass, String> {
    if pass.is_empty() || process.is_empty() {
        return Err("a held-dispatch release pass needs pass and process identities".into());
    }
    let waiting = pending(writer, now, process)?;
    let mut result = ReleasePass::default();
    let mut started = 0usize;
    for item in waiting {
        if item.claimed_by_process {
            continue;
        }
        let reason = if item.started {
            Some("started")
        } else if item.newer {
            Some("superseded")
        } else if item.claims >= RELEASE_ATTEMPTS {
            Some("attempts")
        } else {
            let policy = super::policy::NativeReleasePolicy::new(root, &item.expectation)?;
            writer.run(move |tx| policy.status(tx)).map_err(|error| {
                format!("held-dispatch release policy could not be read: {error}")
            })?
        };
        let reason = reason.or((started >= RELEASE_LIMIT).then_some("limit"));
        if let Some(reason) = reason {
            let record = end_record(&item, new_id("opr"), now, pass, why, reason);
            let check = end_check(root, &item, reason);
            match (EndHold {
                writer: writer.clone(),
                hold: item.hold.clone(),
                record,
                check,
            })
            .commit()
            {
                Ok(appended) => result.not_released.push(ReleasePassItem {
                    hold: item.hold,
                    expectation: item.expectation,
                    act: appended.id,
                    reason: Some(reason.into()),
                }),
                Err(error) => result.errors.push(error),
            }
            continue;
        }
        let record = release_record(
            &item,
            new_id("opr"),
            now,
            pass,
            process,
            why,
            item.claims + 1,
        );
        let check = super::policy::NativeReleasePolicy::new(root, &item.expectation)?.claim_check();
        match (ReleaseClaim {
            writer: writer.clone(),
            hold: item.hold.clone(),
            record,
            process: process.into(),
            check,
        })
        .commit()
        {
            Ok(claimed) => {
                started += 1;
                let evidence = ReleasePassItem {
                    hold: item.hold,
                    expectation: item.expectation,
                    act: claimed.appended.id.clone(),
                    reason: None,
                };
                result.released.push(evidence);
                if let Err(error) = start(claimed) {
                    result.errors.push(error);
                }
            }
            Err(error) => result.errors.push(error),
        }
    }
    Ok(result)
}

fn release_record(
    item: &PendingHold,
    id: String,
    at: f64,
    pass: &str,
    process: &str,
    why: &str,
    attempt: i64,
) -> ActRecord {
    ActRecord {
        id,
        at,
        actor: "mentis".into(),
        act: RELEASED.into(),
        conversation: item.conversation.clone(),
        turn: item.turn.clone(),
        caused_by: Some(item.expectation.clone()),
        about: Some(Py::List(vec![
            Py::str(&item.expectation),
            Py::str(&item.hold),
        ])),
        because: Some(format!(
            "held for a deployment; started now, as it was asked ({why})"
        )),
        detail: Some(mentis_record::pyjson::dict([
            ("hold", Py::str(&item.hold)),
            ("attempt", Py::int(attempt)),
            ("pass", Py::str(pass)),
            ("process", Py::str(process)),
            ("why", Py::str(why)),
        ])),
        ..ActRecord::default()
    }
}

fn end_record(
    item: &PendingHold,
    id: String,
    at: f64,
    pass: &str,
    why: &str,
    reason: &str,
) -> ActRecord {
    let words = match reason {
        "withdrawn" => "the request was withdrawn",
        "met" => "the request is already recorded met",
        "owner-stopped-work" => "the owner stopped this work",
        "started" => "a run of it was started since it was held",
        "superseded" => "a later hold of the same request replaces it",
        "attempts" => "it was released twice and no run was recorded starting",
        "limit" => "more than 50 starts were held at once",
        _ => "what it would have started could not be read",
    };
    ActRecord {
        id,
        at,
        actor: "mentis".into(),
        act: HOLD_ENDED.into(),
        conversation: item.conversation.clone(),
        turn: item.turn.clone(),
        caused_by: Some(item.expectation.clone()),
        about: Some(Py::List(vec![
            Py::str(&item.expectation),
            Py::str(&item.hold),
        ])),
        because: Some(format!(
            "held for a deployment and not started when it was released: {words}{}",
            if matches!(reason, "started" | "superseded") {
                ""
            } else {
                "; continuing it is somebody's act"
            }
        )),
        detail: Some(mentis_record::pyjson::dict([
            ("hold", Py::str(&item.hold)),
            ("reason", Py::str(reason)),
            ("pass", Py::str(pass)),
            ("why", Py::str(why)),
        ])),
        ..ActRecord::default()
    }
}

fn end_check(root: &Path, item: &PendingHold, expected: &'static str) -> HoldCheck {
    let root = root.to_path_buf();
    let hold_id = item.hold.clone();
    let expectation = item.expectation.clone();
    Box::new(move |tx| {
        let hold = stored_hold(tx, &hold_id)?
            .ok_or_else(|| refused("the named dispatch hold does not exist"))?;
        let state = standing(tx, &hold_id, &hold, "")?;
        let standing_reason = if state.started {
            Some("started")
        } else if state.newer {
            Some("superseded")
        } else if state.claims >= RELEASE_ATTEMPTS {
            Some("attempts")
        } else {
            None
        };
        if matches!(expected, "started" | "superseded" | "attempts") {
            return (standing_reason == Some(expected))
                .then_some(())
                .ok_or_else(|| {
                    refused(format!("the held dispatch closure changed from {expected}"))
                });
        }
        if expected == "limit" {
            if standing_reason.is_some() {
                return Err(refused("the limited hold acquired another closure"));
            }
            return super::policy::NativeReleasePolicy::new(&root, expectation)
                .map_err(refused)?
                .claim_check()(tx);
        }
        super::policy::NativeReleasePolicy::new(&root, expectation)
            .map_err(refused)?
            .end_check(expected)(tx)
    })
}

fn exact_request(
    tx: &mut Txn<'_>,
    expectation: &str,
    conversation: &str,
    turn: &str,
) -> Result<(), WriteError> {
    const SQL: &str = "SELECT 1 FROM operational WHERE id = ?1 AND act = 'expectation-recorded' \
         AND conversation = ?2 AND turn = ?3 LIMIT 1";
    if exists(
        tx,
        SQL,
        &[
            Param::Text(expectation),
            Param::Text(conversation),
            Param::Text(turn),
        ],
    )? {
        Ok(())
    } else {
        Err(refused(
            "dispatch-held does not name an exact recorded request",
        ))
    }
}

fn stored_hold(tx: &mut Txn<'_>, id: &str) -> Result<Option<StoredHold>, WriteError> {
    const SQL: &str = "SELECT seq, at, conversation, turn, caused_by, detail FROM operational \
         WHERE id = ?1 AND act = 'dispatch-held' LIMIT 1";
    let mut out = None;
    let mut odd = false;
    tx.query(SQL, &[Param::Text(id)], &mut |row| {
        let seq = row.value(0)?.integer();
        let at = match row.value(1)? {
            mentis_record::Value::Real(value) => Some(value),
            mentis_record::Value::Integer(value) => Some(value as f64),
            _ => None,
        };
        let conversation = row.value(2)?.text().map(str::to_owned);
        let turn = row.value(3)?.text().map(str::to_owned);
        let expectation = row.value(4)?.text().map(str::to_owned);
        let detail = row.value(5)?.text().and_then(mentis_record::pyjson::loads);
        match (seq, at, expectation, detail) {
            (Some(seq), Some(at), Some(expectation), Some(detail)) => {
                let dispatch = detail.get("dispatch").cloned();
                if let Some(dispatch @ Py::Dict(_)) = dispatch {
                    out = Some(StoredHold {
                        seq,
                        at,
                        conversation,
                        turn,
                        expectation,
                        dispatch,
                    });
                } else {
                    odd = true;
                }
            }
            _ => odd = true,
        }
        Ok(Flow::Stop)
    })?;
    if odd {
        Err(refused("the named dispatch hold is unreadable"))
    } else {
        Ok(out)
    }
}

fn standing_attempt(
    tx: &mut Txn<'_>,
    hold_id: &str,
    hold: &StoredHold,
    process: &str,
) -> Result<i64, WriteError> {
    let state = standing(tx, hold_id, hold, process)?;
    if state.started {
        return Err(refused("the held request already started or failed"));
    }
    if state.newer {
        return Err(refused("a newer hold supersedes this one"));
    }
    if state.ended {
        return Err(refused("the dispatch hold was already ended"));
    }
    if state.mine > 0 {
        return Err(refused("this server process already claimed the hold"));
    }
    if state.claims >= RELEASE_ATTEMPTS {
        return Err(refused("the dispatch hold exhausted its release attempts"));
    }
    Ok(state.claims + 1)
}

fn standing(
    tx: &mut Txn<'_>,
    hold_id: &str,
    hold: &StoredHold,
    process: &str,
) -> Result<Standing, WriteError> {
    const STARTED: &str = "SELECT 1 FROM operational WHERE caused_by = ?1 AND seq > ?2 \
         AND act IN ('execution-started', 'delivery-failed') LIMIT 1";
    const NEWER: &str = "SELECT 1 FROM operational WHERE caused_by = ?1 AND seq > ?2 \
         AND act = 'dispatch-held' LIMIT 1";
    const ENDED: &str = "SELECT 1 FROM operational, json_each(operational.about) a \
         WHERE operational.act = 'dispatch-hold-ended' AND a.value = ?1 LIMIT 1";
    const CLAIMS: &str = "SELECT COUNT(*), COALESCE(SUM(CASE WHEN json_extract(detail, \
         '$.process') = ?2 THEN 1 ELSE 0 END), 0) FROM operational, json_each(operational.about) a \
         WHERE operational.act = 'dispatch-released' AND a.value = ?1";
    let base = [Param::Text(&hold.expectation), Param::Integer(hold.seq)];
    let started = exists(tx, STARTED, &base)?;
    let newer = exists(tx, NEWER, &base)?;
    let ended = exists(tx, ENDED, &[Param::Text(hold_id)])?;
    let mut claims = 0;
    let mut mine = 0;
    tx.query(
        CLAIMS,
        &[Param::Text(hold_id), Param::Text(process)],
        &mut |row| {
            claims = row.value(0)?.integer().unwrap_or(0);
            mine = row.value(1)?.integer().unwrap_or(0);
            Ok(Flow::Stop)
        },
    )?;
    Ok(Standing {
        started,
        newer,
        ended,
        claims,
        mine,
    })
}

fn validate_hold(record: &ActRecord, decided: &DrainSnapshot) -> Result<(), String> {
    if record.id.is_empty()
        || record.act != HELD
        || record.actor != "mentis"
        || record.conversation.as_deref().is_none_or(str::is_empty)
        || record.turn.as_deref().is_none_or(str::is_empty)
        || record.caused_by.as_deref().is_none_or(str::is_empty)
    {
        return Err("dispatch-held needs its id, request identity and mentis actor".into());
    }
    let expectation = record.caused_by.as_deref().expect("checked");
    if !contains(record.about.as_ref(), expectation) {
        return Err("dispatch-held must be about its request".into());
    }
    let detail = object(record.detail.as_ref(), "dispatch-held detail")?;
    for field in ["stage", "participant", "drain", "dispatch"] {
        if get(detail, field).is_none() {
            return Err(format!("dispatch-held is missing {field}"));
        }
    }
    let drain = object(get(detail, "drain"), "dispatch-held drain")?;
    for field in ["since", "by", "reason", "phase"] {
        if get(drain, field).is_none() {
            return Err(format!("dispatch-held drain is missing {field}"));
        }
    }
    let phase = match decided.phase {
        Phase::Draining => "draining",
        Phase::Stopping => "stopping",
    };
    if get(detail, "stage").and_then(Py::as_str) != Some("server-draining")
        || get(drain, "since").and_then(py_f64) != Some(decided.since)
        || get(drain, "by").and_then(Py::as_str) != Some(decided.by.as_str())
        || get(drain, "reason").and_then(Py::as_str) != Some(decided.reason.as_str())
        || get(drain, "phase").and_then(Py::as_str) != Some(phase)
    {
        return Err("dispatch-held does not preserve the drain decision it met".into());
    }
    object(get(detail, "dispatch"), "dispatch-held dispatch")?;
    Ok(())
}

fn validate_claim(
    record: &ActRecord,
    hold_id: &str,
    hold: &StoredHold,
    process: &str,
    attempt: i64,
) -> Result<(), WriteError> {
    if record.id.is_empty()
        || record.act != RELEASED
        || record.actor != "mentis"
        || record.conversation != hold.conversation
        || record.turn != hold.turn
        || record.caused_by.as_deref() != Some(hold.expectation.as_str())
        || !contains(record.about.as_ref(), &hold.expectation)
        || !contains(record.about.as_ref(), hold_id)
    {
        return Err(refused(
            "dispatch-released does not exactly name its standing hold and request",
        ));
    }
    let detail = object(record.detail.as_ref(), "dispatch-released detail").map_err(refused)?;
    if get(detail, "hold").and_then(Py::as_str) != Some(hold_id)
        || get(detail, "process").and_then(Py::as_str) != Some(process)
        || get(detail, "attempt").and_then(py_i64) != Some(attempt)
        || get(detail, "pass")
            .and_then(Py::as_str)
            .is_none_or(str::is_empty)
        || get(detail, "why").and_then(Py::as_str).is_none()
    {
        return Err(refused(
            "dispatch-released detail does not name its hold, attempt, pass, process and reason",
        ));
    }
    Ok(())
}

fn validate_end(record: &ActRecord, hold_id: &str, hold: &StoredHold) -> Result<(), WriteError> {
    if record.id.is_empty()
        || record.act != HOLD_ENDED
        || record.actor != "mentis"
        || record.conversation != hold.conversation
        || record.turn != hold.turn
        || record.caused_by.as_deref() != Some(hold.expectation.as_str())
        || !contains(record.about.as_ref(), &hold.expectation)
        || !contains(record.about.as_ref(), hold_id)
    {
        return Err(refused(
            "dispatch-hold-ended does not exactly name its hold and request",
        ));
    }
    let detail = object(record.detail.as_ref(), "dispatch-hold-ended detail").map_err(refused)?;
    if get(detail, "hold").and_then(Py::as_str) != Some(hold_id)
        || get(detail, "reason")
            .and_then(Py::as_str)
            .is_none_or(str::is_empty)
        || get(detail, "pass")
            .and_then(Py::as_str)
            .is_none_or(str::is_empty)
        || get(detail, "why").and_then(Py::as_str).is_none()
    {
        return Err(refused(
            "dispatch-hold-ended detail does not name its hold, reason, pass and explanation",
        ));
    }
    Ok(())
}

fn exists(tx: &mut Txn<'_>, sql: &'static str, params: &[Param<'_>]) -> Result<bool, WriteError> {
    let mut found = false;
    tx.query(sql, params, &mut |_| {
        found = true;
        Ok(Flow::Stop)
    })?;
    Ok(found)
}

fn contains(value: Option<&Py>, wanted: &str) -> bool {
    value
        .and_then(Py::as_list)
        .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(wanted)))
}

fn object<'a>(value: Option<&'a Py>, name: &str) -> Result<&'a [(String, Py)], String> {
    match value {
        Some(Py::Dict(fields)) => Ok(fields),
        _ => Err(format!("{name} must be an object")),
    }
}

fn get<'a>(fields: &'a [(String, Py)], name: &str) -> Option<&'a Py> {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn py_i64(value: &Py) -> Option<i64> {
    match value {
        Py::Int(value) => value.parse().ok(),
        _ => None,
    }
}

fn py_f64(value: &Py) -> Option<f64> {
    match value {
        Py::Float(value) => Some(*value),
        Py::Int(value) => value.parse().ok(),
        _ => None,
    }
}

fn refused(detail: impl Into<String>) -> WriteError {
    WriteError::Refused {
        detail: detail.into(),
    }
}

#[cfg(test)]
mod said_tests {
    use super::*;
    use mentis_record::pyjson;

    fn claimed(dispatch: Py) -> Claimed {
        Claimed {
            appended: Appended {
                table: mentis_record::write::Table::Operational,
                id: "opr-claim".into(),
                seq: 1,
                prev_hash: String::new(),
                hash: String::new(),
            },
            hold: "opr-hold".into(),
            expectation: "opr-request".into(),
            dispatch,
            attempt: 1,
        }
    }

    /// The release dispatches with the `deadline_s` the hold kept as said (`_held_dispatch`).
    #[test]
    fn a_release_carries_the_held_deadline_as_said() {
        let said = claimed(pyjson::dict([
            ("because", Py::str("asked")),
            ("deadline_s", Py::int(120)),
        ]))
        .said();
        assert_eq!(said.deadline_s, Some(Py::int(120)));
        assert_eq!(said.hard_s(), Some(120.0));
        let said = claimed(pyjson::dict([("deadline_s", Py::None)])).said();
        assert_eq!(said.deadline_s, None);
        assert_eq!(claimed(pyjson::dict([])).said().deadline_s, None);
    }
}
