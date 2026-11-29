//! Transactional durable holds and release claims for native drain.
//!
//! Admission is in [`super::drain`]. This module makes the record the queue: a held dispatch is
//! committed only while its caller's transaction-local check still permits the hold, and a release
//! claim is committed only while the hold is still standing. The actual start happens after a claim
//! and goes through the ordinary native start policy again; no loop, timer or retry lives here.

use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, Appended, Txn, WriteError, Writer};
use mentis_record::{Flow, Param};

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

#[derive(Clone, Debug)]
pub struct Claimed {
    pub appended: Appended,
    pub expectation: String,
    pub dispatch: Py,
    pub attempt: i64,
}

#[derive(Clone, Debug)]
struct StoredHold {
    seq: i64,
    conversation: Option<String>,
    turn: Option<String>,
    expectation: String,
    dispatch: Py,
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
                    expectation: hold.expectation,
                    dispatch: hold.dispatch,
                    attempt,
                })
            })
            .map_err(|error| format!("dispatch-released was not committed: {error}"))
    }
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
    const SQL: &str = "SELECT seq, conversation, turn, caused_by, detail FROM operational \
         WHERE id = ?1 AND act = 'dispatch-held' LIMIT 1";
    let mut out = None;
    let mut odd = false;
    tx.query(SQL, &[Param::Text(id)], &mut |row| {
        let seq = row.value(0)?.integer();
        let conversation = row.value(1)?.text().map(str::to_owned);
        let turn = row.value(2)?.text().map(str::to_owned);
        let expectation = row.value(3)?.text().map(str::to_owned);
        let detail = row.value(4)?.text().and_then(mentis_record::pyjson::loads);
        match (seq, expectation, detail) {
            (Some(seq), Some(expectation), Some(detail)) => {
                let dispatch = detail.get("dispatch").cloned();
                if let Some(dispatch @ Py::Dict(_)) = dispatch {
                    out = Some(StoredHold {
                        seq,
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
    if exists(tx, STARTED, &base)? {
        return Err(refused("the held request already started or failed"));
    }
    if exists(tx, NEWER, &base)? {
        return Err(refused("a newer hold supersedes this one"));
    }
    if exists(tx, ENDED, &[Param::Text(hold_id)])? {
        return Err(refused("the dispatch hold was already ended"));
    }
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
    if mine > 0 {
        return Err(refused("this server process already claimed the hold"));
    }
    if claims >= RELEASE_ATTEMPTS {
        return Err(refused("the dispatch hold exhausted its release attempts"));
    }
    Ok(claims + 1)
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
