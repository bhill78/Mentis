//! Transactional claims for delegations committed before their child could start.
//!
//! This is the record half of one bounded startup pass. It scans only the frozen 24-hour window,
//! and atomically claims or resolves one still-unstarted delegation under caller-supplied policy.
//! It starts nothing, schedules nothing and owns no timer or retry loop.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Appended, Txn, WriteError, Writer};
use mentis_record::{Flow, Param, Value};

use crate::artifacts::{Rec, Stop};
use crate::outcomes::own_acts;
use crate::session_work::{assigned_carrier, parked_over};

pub const RECOVERED: &str = "delegation-recovered";
pub const NOT_RECOVERED: &str = "delegation-not-recovered";
pub const WINDOW_SECONDS: u64 = 86_400;
pub const START_LIMIT: usize = 20;
pub const ATTEMPTS: i64 = 2;

pub type RecoveryCheck =
    Box<dyn for<'a> FnOnce(&mut Txn<'a>) -> Result<(), WriteError> + Send + 'static>;

pub struct RecoveryClaim {
    pub writer: Writer,
    pub delegation: String,
    pub record: ActRecord,
    pub check: RecoveryCheck,
}

pub struct EndRecovery {
    pub writer: Writer,
    pub delegation: String,
    pub record: ActRecord,
    pub check: RecoveryCheck,
}

#[derive(Clone, Debug)]
pub struct RecoveryDispatch {
    pub delegation: String,
    pub child: String,
    pub delegated_by: Option<String>,
    pub participant: Option<String>,
    pub conversation: Option<String>,
    pub turn: Option<String>,
    pub delegating_execution: Option<String>,
    pub parent: Option<String>,
    pub detail: Py,
}

/// The owner/record boundaries that must still permit a recovered start in the claim transaction.
#[derive(Clone, Debug)]
pub struct NativeRecoveryPolicy {
    root: PathBuf,
    delegation: String,
    child: String,
    participant: Option<String>,
    turn: Option<String>,
    delegating_execution: Option<String>,
    parent: Option<String>,
}

impl NativeRecoveryPolicy {
    pub fn from_dispatch(
        root: impl AsRef<Path>,
        dispatch: &RecoveryDispatch,
    ) -> Result<Self, String> {
        if dispatch.delegation.is_empty() || dispatch.child.is_empty() {
            return Err("a recovery policy needs its delegation and child request".into());
        }
        Ok(Self {
            root: root.as_ref().to_path_buf(),
            delegation: dispatch.delegation.clone(),
            child: dispatch.child.clone(),
            participant: dispatch.participant.clone(),
            turn: dispatch.turn.clone(),
            delegating_execution: dispatch.delegating_execution.clone(),
            parent: dispatch.parent.clone(),
        })
    }

    /// Admit a claim only while none of the recorded recovery closures stands.
    pub fn claim_check(self) -> RecoveryCheck {
        Box::new(move |tx| match self.status(tx)? {
            None => Ok(()),
            Some(reason) => Err(refused(format!(
                "the delegation is no longer recoverable: {reason}"
            ))),
        })
    }

    /// Resolve only if the same reason still stands in the resolution transaction.
    pub fn end_check(self, expected: &'static str) -> RecoveryCheck {
        Box::new(move |tx| match self.status(tx)? {
            Some(reason) if reason == expected => Ok(()),
            Some(reason) => Err(refused(format!(
                "the recovery closure changed from {expected} to {reason}"
            ))),
            None => Err(refused(format!(
                "the delegation is no longer closed by {expected}"
            ))),
        })
    }

    pub fn status(&self, tx: &mut Txn<'_>) -> Result<Option<&'static str>, WriteError> {
        let mut rec = Rec::new(tx, &self.root);
        let child = rec
            .act(Some(&self.child))
            .map_err(policy_read)?
            .filter(|act| act.is("expectation-recorded"));
        let Some(child) = child else {
            return Ok(Some("no-words"));
        };
        let child_direct = rec.children(&self.child).map_err(policy_read)?;
        if child_direct.iter().any(|act| {
            act.is("expectation-met")
                && act
                    .detail_get("withdrawn")
                    .ok()
                    .flatten()
                    .is_some_and(Py::truthy)
        }) {
            return Ok(Some("withdrawn"));
        }
        // Do not let a malformed withdrawal disappear through the predicate.
        for act in child_direct.iter().filter(|act| act.is("expectation-met")) {
            let _ = act.detail_get("withdrawn").map_err(policy_read)?;
        }
        if parked_over(&mut rec, &self.child)
            .map_err(policy_read)?
            .is_some()
        {
            return Ok(Some("owner-stopped-work"));
        }
        let child_own = own_acts(&mut rec, &self.child).map_err(policy_read)?;
        if child_own.iter().any(|act| act.is("expectation-met")) {
            return Ok(Some("met"));
        }

        let parent = match self.parent.as_deref() {
            Some(id) => rec
                .act(Some(id))
                .map_err(policy_read)?
                .filter(|act| act.is("expectation-recorded")),
            None => None,
        };
        if let Some(parent) = &parent {
            let own = own_acts(&mut rec, &parent.id).map_err(policy_read)?;
            let withdrawn = own.iter().any(|act| {
                act.is("expectation-met")
                    && act
                        .detail_get("withdrawn")
                        .ok()
                        .flatten()
                        .is_some_and(Py::truthy)
            });
            for act in own.iter().filter(|act| act.is("expectation-met")) {
                let _ = act.detail_get("withdrawn").map_err(policy_read)?;
            }
            if withdrawn || own.iter().any(|act| act.is("expectation-met")) {
                return Ok(Some("parent-closed"));
            }
        }

        if let Some(execution) = self.delegating_execution.as_deref() {
            let starts: Vec<_> = rec
                .of_execution(execution)
                .map_err(policy_read)?
                .into_iter()
                .filter(|act| act.is("execution-started"))
                .collect();
            for start in &starts {
                if rec
                    .children(&start.id)
                    .map_err(policy_read)?
                    .iter()
                    .any(|act| act.is("execution-stop-asked"))
                {
                    return Ok(Some("owner-stopped"));
                }
            }
            if let Some(parent) = &parent
                && follow_ups_unseen(&mut rec, parent, execution).map_err(policy_read)?
            {
                return Ok(Some("owner-said-since"));
            }
        }

        let carrier = assigned_carrier(&mut rec, &child).map_err(policy_read)?.0;
        if carrier != self.participant {
            return Ok(Some("reassigned"));
        }
        let words = match self.turn.as_deref() {
            Some(turn) => rec.presented_flow_text(turn).map_err(policy_read)?,
            None => None,
        };
        if words.as_deref().is_none_or(|words| words.trim().is_empty()) {
            return Ok(Some("no-words"));
        }
        drop(rec);
        let delegation = stored(tx, &self.delegation)?
            .ok_or_else(|| refused("the named work delegation does not exist"))?;
        if standing(tx, &self.delegation, &delegation)?.attempts >= ATTEMPTS {
            return Ok(Some("attempts"));
        }
        Ok(None)
    }
}

#[derive(Clone, Debug)]
pub struct PendingDelegation {
    pub dispatch: RecoveryDispatch,
    pub at: f64,
    pub attempts: i64,
}

#[derive(Clone, Debug)]
pub struct ClaimedRecovery {
    pub appended: Appended,
    pub dispatch: RecoveryDispatch,
    pub attempt: i64,
}

/// The exact ordinary-dispatch inputs recovered from the same record position as the claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryStart {
    pub conversation: String,
    pub turn: String,
    pub participant: String,
    pub work: String,
    pub persona: Option<String>,
    pub runtime: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub requires: Vec<String>,
    pub expectation: String,
    pub because: String,
}

pub struct NativeRecoveryClaim {
    pub writer: Writer,
    pub root: PathBuf,
    pub delegation: String,
    pub record: ActRecord,
}

#[derive(Clone, Debug)]
pub struct PreparedRecovery {
    pub claim: ClaimedRecovery,
    pub start: RecoveryStart,
}

#[derive(Clone, Debug)]
pub struct RecoveryPassItem {
    pub delegation: String,
    pub child: String,
    pub act: String,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RecoveryPassResult {
    pub recovered: Vec<RecoveryPassItem>,
    pub not_recovered: Vec<RecoveryPassItem>,
    pub errors: Vec<String>,
}

#[derive(Clone, Debug)]
struct StoredDelegation {
    seq: i64,
    at: f64,
    actor: Option<String>,
    conversation: Option<String>,
    turn: Option<String>,
    execution: Option<String>,
    parent: Option<String>,
    child: String,
    detail: Py,
}

#[derive(Clone, Copy, Debug)]
struct Standing {
    started: bool,
    resolved: bool,
    held: bool,
    attempts: i64,
}

impl RecoveryClaim {
    pub fn commit(self) -> Result<ClaimedRecovery, String> {
        if self.delegation.is_empty() {
            return Err("a recovery claim needs its delegation identity".into());
        }
        let delegation_id = self.delegation;
        let record = self.record;
        self.writer
            .run(move |tx| {
                let delegation = stored(tx, &delegation_id)?
                    .ok_or_else(|| refused("the named work delegation does not exist"))?;
                let state = standing(tx, &delegation_id, &delegation)?;
                if state.started {
                    return Err(refused("the delegated child already started or failed"));
                }
                if state.resolved {
                    return Err(refused("the delegation was already resolved"));
                }
                if state.held {
                    return Err(refused(
                        "the delegated child's start is held for drain release",
                    ));
                }
                if state.attempts >= ATTEMPTS {
                    return Err(refused("the delegation exhausted its recovery attempts"));
                }
                let attempt = state.attempts + 1;
                validate_claim(&record, &delegation_id, &delegation, attempt)?;
                fresh_id(tx, &record.id)?;
                (self.check)(tx)?;
                let appended = tx.append_act(&record)?;
                Ok(ClaimedRecovery {
                    appended,
                    dispatch: dispatch(delegation_id, delegation),
                    attempt,
                })
            })
            .map_err(|error| format!("delegation-recovered was not committed: {error}"))
    }
}

impl NativeRecoveryClaim {
    /// Claim and recover the dispatch inputs at one writer position. This still starts nothing;
    /// the caller hands `start` through the ordinary native selection/start path after commit.
    pub fn commit(self) -> Result<PreparedRecovery, String> {
        let dispatch = pending_dispatch(&self.writer, &self.delegation)?;
        let policy = NativeRecoveryPolicy::from_dispatch(&self.root, &dispatch)?;
        let root = self.root;
        let claim_id = self.record.id.clone();
        let captured: Arc<Mutex<Option<RecoveryStart>>> = Arc::new(Mutex::new(None));
        let write_captured = Arc::clone(&captured);
        let compose_dispatch = dispatch.clone();
        let claim = RecoveryClaim {
            writer: self.writer,
            delegation: self.delegation,
            record: self.record,
            check: Box::new(move |tx| {
                match policy.status(tx)? {
                    None => {}
                    Some(reason) => {
                        return Err(refused(format!(
                            "the delegation is no longer recoverable: {reason}"
                        )));
                    }
                }
                let start = compose_start(tx, &root, &compose_dispatch, &claim_id)?;
                *write_captured
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(start);
                Ok(())
            }),
        }
        .commit()?;
        let start = captured
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .ok_or_else(|| "the recovery claim committed without its dispatch inputs".to_owned())?;
        Ok(PreparedRecovery { claim, start })
    }
}

impl EndRecovery {
    pub fn commit(self) -> Result<Appended, String> {
        if self.delegation.is_empty() {
            return Err("a recovery resolution needs its delegation identity".into());
        }
        let delegation_id = self.delegation;
        let record = self.record;
        self.writer
            .run(move |tx| {
                let delegation = stored(tx, &delegation_id)?
                    .ok_or_else(|| refused("the named work delegation does not exist"))?;
                let state = standing(tx, &delegation_id, &delegation)?;
                if state.started || state.resolved || state.held {
                    return Err(refused("the delegation is no longer pending recovery"));
                }
                validate_end(&record, &delegation_id, &delegation)?;
                fresh_id(tx, &record.id)?;
                (self.check)(tx)?;
                tx.append_act(&record)
            })
            .map_err(|error| format!("delegation-not-recovered was not committed: {error}"))
    }
}

/// Unstarted, unresolved and unheld delegations in the frozen window, oldest first. The caller
/// applies [`START_LIMIT`] while composing its one explicit startup pass.
pub fn pending(writer: &Writer, now: f64) -> Result<Vec<PendingDelegation>, String> {
    if !now.is_finite() {
        return Err("a delegation recovery scan needs a finite clock".into());
    }
    writer
        .run(move |tx| {
            let mut ids = Vec::new();
            tx.query(
                "SELECT id FROM operational WHERE act = 'work-delegated' AND at >= ?1 ORDER BY seq",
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
                let Some(delegation) = stored(tx, &id)? else {
                    continue;
                };
                let state = standing(tx, &id, &delegation)?;
                if !state.started && !state.resolved && !state.held {
                    out.push(PendingDelegation {
                        at: delegation.at,
                        attempts: state.attempts,
                        dispatch: dispatch(id, delegation),
                    });
                }
            }
            Ok(out)
        })
        .map_err(|error| format!("pending delegations could not be read: {error}"))
}

/// Run one explicit bounded pass. Every committed claim is handed to `start` before the next
/// delegation is considered; a starter error is retained and never silently retried. This owns no
/// timer, thread, placement policy or server hook.
pub fn run_pass(
    writer: &Writer,
    root: &Path,
    now: f64,
    pass: &str,
    new_id: &mut dyn FnMut(&str) -> String,
    start: &mut dyn FnMut(PreparedRecovery) -> Result<(), String>,
) -> Result<RecoveryPassResult, String> {
    if pass.is_empty() {
        return Err("a recovery pass needs its identity".into());
    }
    let pending = pending(writer, now)?;
    let mut result = RecoveryPassResult::default();
    let mut started = 0;
    for item in pending {
        let dispatch = item.dispatch;
        let policy = match NativeRecoveryPolicy::from_dispatch(root, &dispatch) {
            Ok(policy) => policy,
            Err(error) => {
                result.errors.push(format!(
                    "delegation {} has no recovery policy: {error}",
                    dispatch.delegation
                ));
                continue;
            }
        };
        let standing_reason = {
            let policy = policy.clone();
            match writer.run(move |tx| policy.status(tx)) {
                Ok(reason) => reason,
                Err(error) => {
                    result.errors.push(format!(
                        "delegation {} policy could not be read: {error}",
                        dispatch.delegation
                    ));
                    continue;
                }
            }
        };
        let reason = standing_reason.or_else(|| (started >= START_LIMIT).then_some("limit"));
        if let Some(reason) = reason {
            let act = new_id("opr");
            let record = resolution_record(&act, now, pass, &dispatch, reason);
            let check = if reason == "limit" {
                policy.claim_check()
            } else {
                policy.end_check(reason)
            };
            match (EndRecovery {
                writer: writer.clone(),
                delegation: dispatch.delegation.clone(),
                record,
                check,
            })
            .commit()
            {
                Ok(appended) => result.not_recovered.push(RecoveryPassItem {
                    delegation: dispatch.delegation,
                    child: dispatch.child,
                    act: appended.id,
                    reason: Some(reason.to_owned()),
                }),
                Err(error) => result.errors.push(format!(
                    "delegation {} was not resolved as {reason}: {error}",
                    dispatch.delegation
                )),
            }
            continue;
        }

        let act = new_id("opr");
        let record = claim_record(&act, now, pass, &dispatch, item.attempts + 1);
        match (NativeRecoveryClaim {
            writer: writer.clone(),
            root: root.to_path_buf(),
            delegation: dispatch.delegation.clone(),
            record,
        })
        .commit()
        {
            Ok(prepared) => {
                started += 1;
                result.recovered.push(RecoveryPassItem {
                    delegation: dispatch.delegation.clone(),
                    child: dispatch.child.clone(),
                    act: prepared.claim.appended.id.clone(),
                    reason: None,
                });
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| start(prepared))) {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => result.errors.push(format!(
                        "delegation {} was claimed but its starter failed: {error}",
                        dispatch.delegation
                    )),
                    Err(_) => result.errors.push(format!(
                        "delegation {} was claimed but its starter panicked",
                        dispatch.delegation
                    )),
                }
            }
            Err(error) => result.errors.push(format!(
                "delegation {} was not claimed: {error}",
                dispatch.delegation
            )),
        }
    }
    Ok(result)
}

fn pending_dispatch(writer: &Writer, id: &str) -> Result<RecoveryDispatch, String> {
    let id = id.to_owned();
    writer
        .run(move |tx| {
            let delegation = stored(tx, &id)?
                .ok_or_else(|| refused("the named work delegation does not exist"))?;
            Ok(dispatch(id, delegation))
        })
        .map_err(|error| format!("the recovery dispatch could not be read: {error}"))
}

fn stored(tx: &mut Txn<'_>, id: &str) -> Result<Option<StoredDelegation>, WriteError> {
    let mut out = None;
    let mut odd = false;
    tx.query(
        "SELECT seq, at, actor, conversation, turn, execution, caused_by, about, detail \
         FROM operational WHERE id = ?1 AND act = 'work-delegated' LIMIT 1",
        &[Param::Text(id)],
        &mut |row| {
            let seq = row.value(0)?.integer();
            let at = number(row.value(1)?);
            let about = row.value(7)?.text().and_then(pyjson::loads);
            let detail = row.value(8)?.text().and_then(pyjson::loads);
            let child = about
                .as_ref()
                .and_then(Py::as_list)
                .and_then(|items| items.first())
                .and_then(Py::as_str)
                .filter(|child| !child.is_empty())
                .map(str::to_owned);
            match (seq, at, child, detail) {
                (Some(seq), Some(at), Some(child), Some(detail @ Py::Dict(_))) => {
                    out = Some(StoredDelegation {
                        seq,
                        at,
                        actor: row.value(2)?.text().map(str::to_owned),
                        conversation: row.value(3)?.text().map(str::to_owned),
                        turn: row.value(4)?.text().map(str::to_owned),
                        execution: row.value(5)?.text().map(str::to_owned),
                        parent: row.value(6)?.text().map(str::to_owned),
                        child,
                        detail,
                    });
                }
                _ => odd = true,
            }
            Ok(Flow::Stop)
        },
    )?;
    if odd {
        Err(refused("the named work delegation is unreadable"))
    } else {
        Ok(out)
    }
}

fn standing(
    tx: &mut Txn<'_>,
    delegation_id: &str,
    delegation: &StoredDelegation,
) -> Result<Standing, WriteError> {
    let base = [
        Param::Text(&delegation.child),
        Param::Integer(delegation.seq),
    ];
    let started = exists(
        tx,
        "SELECT 1 FROM operational WHERE caused_by = ?1 AND seq > ?2 \
         AND act IN ('execution-started', 'delivery-failed') LIMIT 1",
        &base,
    )?;
    let held = exists(
        tx,
        "SELECT 1 FROM operational WHERE caused_by = ?1 AND seq > ?2 \
         AND act = 'dispatch-held' LIMIT 1",
        &base,
    )?;
    let mut resolved = false;
    let mut attempts = 0;
    tx.query(
        "SELECT act FROM operational, json_each(operational.about) a \
         WHERE caused_by = ?1 AND seq > ?2 AND a.value = ?3 \
         AND act IN ('delegation-recovered', 'delegation-not-recovered')",
        &[
            Param::Text(&delegation.child),
            Param::Integer(delegation.seq),
            Param::Text(delegation_id),
        ],
        &mut |row| {
            match row.value(0)?.text() {
                Some(NOT_RECOVERED) => resolved = true,
                Some(RECOVERED) => attempts += 1,
                _ => {}
            }
            Ok(Flow::Continue)
        },
    )?;
    Ok(Standing {
        started,
        resolved,
        held,
        attempts,
    })
}

fn dispatch(id: String, delegation: StoredDelegation) -> RecoveryDispatch {
    RecoveryDispatch {
        delegation: id,
        child: delegation.child,
        delegated_by: delegation.actor,
        participant: get(&delegation.detail, "participant")
            .and_then(Py::as_str)
            .map(str::to_owned),
        conversation: delegation.conversation,
        turn: delegation.turn,
        delegating_execution: delegation.execution,
        parent: delegation.parent,
        detail: delegation.detail,
    }
}

fn claim_record(
    id: &str,
    at: f64,
    pass: &str,
    dispatch: &RecoveryDispatch,
    attempt: i64,
) -> ActRecord {
    ActRecord {
        id: id.to_owned(),
        at,
        actor: "mentis".into(),
        act: RECOVERED.into(),
        conversation: dispatch.conversation.clone(),
        turn: dispatch.turn.clone(),
        caused_by: Some(dispatch.child.clone()),
        about: Some(Py::List(vec![
            Py::str(&dispatch.child),
            Py::str(&dispatch.delegation),
        ])),
        because: Some(
            "its delegation was recorded and no run of it started before the server stopped; started now, as it was delegated"
                .into(),
        ),
        detail: Some(pyjson::dict([
            ("delegation", Py::str(&dispatch.delegation)),
            (
                "delegated_by",
                Py::opt_str(dispatch.delegated_by.as_deref()),
            ),
            ("parent", Py::opt_str(dispatch.parent.as_deref())),
            (
                "delegating_execution",
                Py::opt_str(dispatch.delegating_execution.as_deref()),
            ),
            ("attempt", Py::int(attempt)),
            ("pass", Py::str(pass)),
        ])),
        ..ActRecord::default()
    }
}

fn resolution_record(
    id: &str,
    at: f64,
    pass: &str,
    dispatch: &RecoveryDispatch,
    reason: &str,
) -> ActRecord {
    ActRecord {
        id: id.to_owned(),
        at,
        actor: "mentis".into(),
        act: NOT_RECOVERED.into(),
        conversation: dispatch.conversation.clone(),
        turn: dispatch.turn.clone(),
        caused_by: Some(dispatch.child.clone()),
        about: Some(Py::List(vec![
            Py::str(&dispatch.child),
            Py::str(&dispatch.delegation),
        ])),
        because: Some(format!(
            "not started when the server started again: {}; continuing it is somebody's act",
            reason_words(reason)
        )),
        detail: Some(pyjson::dict([
            ("delegation", Py::str(&dispatch.delegation)),
            ("reason", Py::str(reason)),
            (
                "delegated_by",
                Py::opt_str(dispatch.delegated_by.as_deref()),
            ),
            ("parent", Py::opt_str(dispatch.parent.as_deref())),
            (
                "delegating_execution",
                Py::opt_str(dispatch.delegating_execution.as_deref()),
            ),
            ("pass", Py::str(pass)),
        ])),
        ..ActRecord::default()
    }
}

fn reason_words(reason: &str) -> &'static str {
    match reason {
        "withdrawn" => "the request was withdrawn",
        "owner-stopped-work" => "the owner stopped this work",
        "met" => "the request is already recorded met",
        "parent-closed" => "the work it was delegated under is met or withdrawn",
        "owner-stopped" => "the owner asked the run that delegated it to stop",
        "owner-said-since" => {
            "the owner handed that work a follow-up the run that delegated it never read"
        }
        "reassigned" => "somebody else carries it now",
        "no-words" => "the post that asked for it is deleted or empty",
        "attempts" => "recovery already started it twice and no run was recorded starting",
        "limit" => "more than 20 delegations were waiting at this start",
        _ => "the recorded recovery boundary no longer permitted a start",
    }
}

fn compose_start(
    tx: &mut Txn<'_>,
    root: &Path,
    dispatch: &RecoveryDispatch,
    claim: &str,
) -> Result<RecoveryStart, WriteError> {
    let detail = match &dispatch.detail {
        Py::Dict(fields) => fields.as_slice(),
        _ => return Err(refused("the work delegation detail is not an object")),
    };
    let participant = required_text(get_fields(detail, "participant"), "delegation participant")?;
    let persona = optional_string(get_fields(detail, "persona"), "delegation persona")?;
    let constraints = match get_fields(detail, "constraints") {
        None | Some(Py::None) => &[][..],
        Some(Py::Dict(fields)) => fields.as_slice(),
        Some(_) => return Err(refused("delegation constraints are not an object")),
    };
    let runtime = optional_string(get_fields(constraints, "runtime"), "requested runtime")?;
    let model = optional_string(get_fields(constraints, "model"), "requested model")?;
    let effort = optional_string(get_fields(constraints, "effort"), "requested effort")?;
    let requires = string_list(get_fields(detail, "requires"), "delegation requirements")?;
    let conversation = dispatch
        .conversation
        .clone()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| refused("the work delegation has no Conversation"))?;
    let source_turn = dispatch
        .turn
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| refused("the work delegation has no asking Turn"))?;
    let mut rec = Rec::new(tx, root);
    let turn = if get_fields(detail, "picked_up").is_some_and(Py::truthy) {
        rec.act(Some(&dispatch.child))
            .map_err(policy_read)?
            .and_then(|act| act.turn)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| refused("the picked-up child request has no Turn"))?
    } else {
        source_turn.to_owned()
    };
    let work = rec
        .presented_flow_text(source_turn)
        .map_err(policy_read)?
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| refused("the delegation's asking Turn is deleted or empty"))?;
    Ok(RecoveryStart {
        conversation,
        turn,
        participant,
        work,
        persona,
        runtime,
        model,
        effort,
        requires,
        expectation: dispatch.child.clone(),
        because: format!(
            "recovered by {claim}: delegated in {}, recorded before the server stopped and never started",
            dispatch.delegation
        ),
    })
}

fn required_text(value: Option<&Py>, name: &str) -> Result<String, WriteError> {
    optional_string(value, name)?.ok_or_else(|| refused(format!("{name} is required")))
}

fn optional_string(value: Option<&Py>, name: &str) -> Result<Option<String>, WriteError> {
    match value {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(value)) if !value.is_empty() => Ok(Some(value.clone())),
        Some(Py::Str(_)) => Ok(None),
        Some(_) => Err(refused(format!("{name} is not text"))),
    }
}

fn string_list(value: Option<&Py>, name: &str) -> Result<Vec<String>, WriteError> {
    match value {
        None | Some(Py::None) => Ok(Vec::new()),
        Some(Py::List(items)) => items
            .iter()
            .map(|item| match item {
                Py::Str(value) if !value.is_empty() => Ok(value.clone()),
                _ => Err(refused(format!("{name} contain a non-text value"))),
            })
            .collect(),
        Some(_) => Err(refused(format!("{name} are not a list"))),
    }
}

fn follow_ups_unseen(
    rec: &mut Rec<'_, '_>,
    parent: &crate::artifacts::Act,
    execution: &str,
) -> Result<bool, Stop> {
    Ok(!unseen_follow_ups(rec, parent, execution)?.is_empty())
}

pub(crate) fn unseen_follow_ups(
    rec: &mut Rec<'_, '_>,
    parent: &crate::artifacts::Act,
    execution: &str,
) -> Result<Vec<String>, Stop> {
    let attached: Vec<_> = rec
        .children(&parent.id)?
        .into_iter()
        .filter(|act| act.is("follow-up-attached"))
        .collect();
    if attached.is_empty() {
        return Ok(Vec::new());
    }
    let own = own_acts(rec, &parent.id)?;
    let began = own
        .iter()
        .filter(|act| act.is("execution-started") && act.execution.as_deref() == Some(execution))
        .map(|act| act.seq)
        .max();
    let Some(began) = began else {
        return Ok(Vec::new());
    };
    let mut given = Vec::new();
    for mark in own
        .iter()
        .filter(|act| act.is("work-resumed") || act.is("follow-up-shown"))
    {
        if mark.seq < began
            || (mark.is("follow-up-shown") && mark.execution.as_deref() == Some(execution))
        {
            match mark.detail_get("follow_ups")? {
                None | Some(Py::None) => {}
                Some(Py::List(items)) => {
                    for item in items {
                        match item {
                            Py::Str(id) => given.push(id.clone()),
                            _ => {
                                return crate::artifacts::fwd("a shown follow-up that isn't an id");
                            }
                        }
                    }
                }
                Some(_) => return crate::artifacts::fwd("shown follow-ups that aren't a list"),
            }
        }
    }
    Ok(attached
        .iter()
        .filter(|act| !given.contains(&act.id))
        .map(|act| act.id.clone())
        .collect())
}

fn policy_read(stop: Stop) -> WriteError {
    match stop {
        Stop::Write(error) => error,
        Stop::Forward(detail) => refused(format!(
            "native recovery could not confirm policy: {detail}"
        )),
    }
}

fn validate_claim(
    record: &ActRecord,
    id: &str,
    delegation: &StoredDelegation,
    attempt: i64,
) -> Result<(), WriteError> {
    validate_identity(record, RECOVERED, id, delegation)?;
    let detail = object(record.detail.as_ref(), "delegation-recovered detail")?;
    if get_fields(detail, "delegation").and_then(Py::as_str) != Some(id)
        || !provenance(detail, delegation)
        || get_fields(detail, "attempt").and_then(py_i64) != Some(attempt)
        || get_fields(detail, "pass")
            .and_then(Py::as_str)
            .is_none_or(str::is_empty)
    {
        return Err(refused(
            "delegation-recovered detail does not name its delegation, attempt and pass",
        ));
    }
    Ok(())
}

fn validate_end(
    record: &ActRecord,
    id: &str,
    delegation: &StoredDelegation,
) -> Result<(), WriteError> {
    validate_identity(record, NOT_RECOVERED, id, delegation)?;
    let detail = object(record.detail.as_ref(), "delegation-not-recovered detail")?;
    if get_fields(detail, "delegation").and_then(Py::as_str) != Some(id)
        || !provenance(detail, delegation)
        || get_fields(detail, "reason")
            .and_then(Py::as_str)
            .is_none_or(str::is_empty)
        || get_fields(detail, "pass")
            .and_then(Py::as_str)
            .is_none_or(str::is_empty)
    {
        return Err(refused(
            "delegation-not-recovered detail does not name its delegation, reason and pass",
        ));
    }
    Ok(())
}

fn provenance(detail: &[(String, Py)], delegation: &StoredDelegation) -> bool {
    optional_text(get_fields(detail, "delegated_by")) == delegation.actor.as_deref()
        && optional_text(get_fields(detail, "parent")) == delegation.parent.as_deref()
        && optional_text(get_fields(detail, "delegating_execution"))
            == delegation.execution.as_deref()
}

fn optional_text(value: Option<&Py>) -> Option<&str> {
    match value {
        Some(Py::Str(value)) => Some(value),
        Some(Py::None) => None,
        _ => Some("<missing-or-not-text>"),
    }
}

fn validate_identity(
    record: &ActRecord,
    act: &str,
    id: &str,
    delegation: &StoredDelegation,
) -> Result<(), WriteError> {
    if record.id.is_empty()
        || record.act != act
        || record.actor != "mentis"
        || record.conversation != delegation.conversation
        || record.turn != delegation.turn
        || record.caused_by.as_deref() != Some(delegation.child.as_str())
        || !contains(record.about.as_ref(), &delegation.child)
        || !contains(record.about.as_ref(), id)
    {
        return Err(refused(format!(
            "{act} does not exactly name its delegation and child request"
        )));
    }
    Ok(())
}

fn fresh_id(tx: &mut Txn<'_>, id: &str) -> Result<(), WriteError> {
    if exists(
        tx,
        "SELECT 1 FROM entry WHERE id = ?1 UNION ALL SELECT 1 FROM operational WHERE id = ?1 LIMIT 1",
        &[Param::Text(id)],
    )? {
        Err(refused(format!("recovery record id {id} is not fresh")))
    } else {
        Ok(())
    }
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

fn object<'a>(value: Option<&'a Py>, name: &str) -> Result<&'a [(String, Py)], WriteError> {
    match value {
        Some(Py::Dict(fields)) => Ok(fields),
        _ => Err(refused(format!("{name} must be an object"))),
    }
}

fn get<'a>(value: &'a Py, name: &str) -> Option<&'a Py> {
    value.get(name)
}

fn get_fields<'a>(fields: &'a [(String, Py)], name: &str) -> Option<&'a Py> {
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

fn number(value: Value<'_>) -> Option<f64> {
    match value {
        Value::Real(value) => Some(value),
        Value::Integer(value) => Some(value as f64),
        _ => None,
    }
}

fn refused(detail: impl Into<String>) -> WriteError {
    WriteError::Refused {
        detail: detail.into(),
    }
}
