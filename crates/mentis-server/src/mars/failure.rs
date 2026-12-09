//! Durable evidence for a dispatch that failed before an execution existed.

use std::path::Path;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Appended, WriteError, Writer};
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, Rec, Stop};
use crate::session_work::assigned_carrier;

pub struct BeforeStartFailure {
    pub writer: Writer,
    pub request: String,
    pub record: ActRecord,
}

#[derive(Clone, Debug)]
pub struct FailureIdentity {
    pub id: String,
    pub at: f64,
    pub participant: String,
    pub conversation: String,
    pub turn: String,
    pub request: String,
}

pub fn record(
    identity: FailureIdentity,
    stage: impl Into<String>,
    error: impl Into<String>,
    requested: Py,
    withdrawal: Option<String>,
    traceback: impl Into<String>,
) -> Result<ActRecord, String> {
    let stage = stage.into();
    let error = error.into();
    let traceback = traceback.into();
    for (name, value) in [
        ("failure id", identity.id.as_str()),
        ("participant", identity.participant.as_str()),
        ("Conversation", identity.conversation.as_str()),
        ("Turn", identity.turn.as_str()),
        ("request", identity.request.as_str()),
        ("stage", stage.as_str()),
        ("error", error.as_str()),
    ] {
        if value.is_empty() {
            return Err(format!("a before-start failure needs its {name}"));
        }
    }
    if !identity.at.is_finite() {
        return Err("a before-start failure needs a finite clock".into());
    }
    if !matches!(requested, Py::Dict(_)) {
        return Err("a before-start failure's requested constraints must be an object".into());
    }
    if withdrawal.as_deref().is_some_and(str::is_empty) {
        return Err("a before-start failure withdrawal must be absent or named".into());
    }
    let mut detail = pyjson::dict([
        ("stage", Py::str(stage)),
        ("before_execution_started", Py::Bool(true)),
        ("requested", requested),
        (
            "traceback",
            Py::str(
                traceback
                    .chars()
                    .rev()
                    .take(600)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect::<String>(),
            ),
        ),
    ]);
    if let Some(withdrawal) = withdrawal {
        detail.set("withdrawal", Py::str(withdrawal));
    }
    // WHY IT NEVER STARTED, in the act's own evidence (B3b): a placement refusal's words
    // ("execution node X runs build ...") were only `because` and the front's log, while a
    // reader of the detail saw `causes: environment` and an empty traceback.
    detail.set("reason", Py::str(&error));
    let causes = mentis_ops::evidence::terminal_causes(
        Some(&error), &detail, &identity.request,
    );
    if !causes.is_empty() {
        detail.set("causes", Py::List(causes));
    }
    Ok(ActRecord {
        id: identity.id,
        at: identity.at,
        actor: identity.participant,
        act: "delivery-failed".into(),
        conversation: Some(identity.conversation),
        turn: Some(identity.turn),
        because: Some(error),
        caused_by: Some(identity.request),
        detail: Some(detail),
        ..ActRecord::default()
    })
}

impl BeforeStartFailure {
    pub fn new(writer: Writer, request: impl Into<String>, record: ActRecord) -> Self {
        Self {
            writer,
            request: request.into(),
            record,
        }
    }

    pub fn commit(self) -> Result<Appended, String> {
        if self.request.is_empty() || self.record.caused_by.as_deref() != Some(&self.request) {
            return Err("a before-start failure must name its request".into());
        }
        let request = self.request;
        let record = self.record;
        self.writer
            .run(move |tx| {
                let mut identity = None;
                tx.query(
                    "SELECT conversation, turn FROM operational WHERE id = ?1 AND act = 'expectation-recorded' LIMIT 1",
                    &[Param::Text(&request)],
                    &mut |row| {
                        identity = Some((
                            row.value(0)?.text().map(str::to_owned),
                            row.value(1)?.text().map(str::to_owned),
                        ));
                        Ok(Flow::Stop)
                    },
                )?;
                let Some((conversation, turn)) = identity else {
                    return Err(refused("the before-start failure's request does not exist"));
                };
                validate(&record, conversation.as_deref(), turn.as_deref())?;
                if exists(tx, &record.id)? {
                    return Err(refused("the before-start failure id is not fresh"));
                }
                tx.append_act(&record)
            })
            .map_err(|error| format!("before-start failure was not committed: {error}"))
    }
}

/// A resumed dispatch that failed with nothing recorded (`dispatch._failed_before_start`): the
/// failure is written under the work, so its `work-resumed` is not left pending and the work is not
/// silently owed. Decided in one writer transaction; `None`, with nothing written, where the record
/// already says what became of that hand-off: it started, a before-start failure was recorded, a
/// newer resumption replaced it, or it is held for a deployment and still waiting to be released.
pub fn unstarted_resumption(
    writer: &Writer,
    root: &Path,
    request: &str,
    resumed_from: &str,
    id: String,
    at: f64,
    error: &str,
) -> Result<Option<Appended>, String> {
    let (root, request, resumed_from) = (
        root.to_path_buf(),
        request.to_owned(),
        resumed_from.to_owned(),
    );
    let error = if error.is_empty() {
        "the resumed run could not be started".to_owned()
    } else {
        error.to_owned()
    };
    writer
        .run(move |tx| {
            let record = {
                let mut rec = Rec::new(tx, &root);
                let Some(exp) = rec.expectation(Some(&request)).map_err(unread)? else {
                    return Ok(None);
                };
                let children = rec.children(&request).map_err(unread)?;
                let Some(resumed) = children
                    .iter()
                    .find(|act| act.id == resumed_from && act.is("work-resumed"))
                else {
                    return Ok(None);
                };
                for act in children.iter().filter(|act| act.seq > resumed.seq) {
                    if act.is("execution-started")
                        || act.is("delivery-failed")
                        || (act.is("work-resumed")
                            && act.detail_get("resumes").map_err(unread)?.is_none())
                    {
                        return Ok(None);
                    }
                    if act.is(super::holds::HELD) && !hold_settled(&children, &act.id) {
                        return Ok(None);
                    }
                }
                let participant = assigned_carrier(&mut rec, &exp)
                    .map_err(unread)?
                    .0
                    .filter(|carrier| !carrier.is_empty())
                    .unwrap_or_else(|| "mentis".into());
                record(
                    FailureIdentity {
                        id,
                        at,
                        participant,
                        conversation: exp.conversation.clone().unwrap_or_default(),
                        turn: exp.turn.clone().unwrap_or_default(),
                        request: request.clone(),
                    },
                    "handoff",
                    error,
                    pyjson::dict([
                        ("runtime", Py::None),
                        ("model", Py::None),
                        ("effort", Py::None),
                        ("requires", Py::List(Vec::new())),
                    ]),
                    None,
                    String::new(),
                )
                .map_err(refused)?
            };
            tx.append_act(&record).map(Some)
        })
        .map_err(|error| format!("the resumed run's failure was not recorded: {error}"))
}

/// An accepted ordinary dispatch that returned before it made a start says so under its durable
/// request. This is the fresh-request counterpart of [`unstarted_resumption`]: the transaction
/// writes at most once for one hand-off attempt and writes nothing if another path already
/// started or ended THAT attempt. The attempt is what was recorded under the request since
/// `attempt_began` (the clock the dispatcher read when it took the hand-off, the clock every
/// start and before-start failure of the attempt is stamped by later): a start or failure of an
/// EARLIER attempt does not answer for this one, so a retry that fails is its own recorded,
/// retryable outcome (CR-5).
#[allow(clippy::too_many_arguments)]
pub fn unstarted_dispatch(
    writer: &Writer,
    root: &Path,
    request: &str,
    stage: &str,
    error: &str,
    id: String,
    at: f64,
    attempt_began: f64,
) -> Result<Option<Appended>, String> {
    let (root, request, stage) =
        (root.to_path_buf(), request.to_owned(), stage.to_owned());
    let error = if error.is_empty() {
        "the accepted run could not be started".to_owned()
    } else {
        error.to_owned()
    };
    writer
        .run(move |tx| {
            let record = {
                let mut rec = Rec::new(tx, &root);
                let Some(exp) = rec.expectation(Some(&request)).map_err(unread)? else {
                    return Ok(None);
                };
                let children = rec.children(&request).map_err(unread)?;
                if children.iter().any(|act| {
                    act.at >= attempt_began
                        && (act.is("execution-started") || act.is("delivery-failed"))
                }) {
                    return Ok(None);
                }
                let participant = assigned_carrier(&mut rec, &exp)
                    .map_err(unread)?
                    .0
                    .filter(|carrier| !carrier.is_empty())
                    .unwrap_or_else(|| "mentis".into());
                let constraints = exp.detail_get("constraints")
                    .map_err(unread)?
                    .filter(|value| matches!(value, Py::Dict(_)))
                    .cloned()
                    .unwrap_or_else(|| pyjson::dict([
                        ("runtime", Py::None),
                        ("model", Py::None),
                        ("effort", Py::None),
                        ("requires", Py::List(Vec::new())),
                    ]));
                record(
                    FailureIdentity {
                        id,
                        at,
                        participant,
                        conversation: exp.conversation.clone().unwrap_or_default(),
                        turn: exp.turn.clone().unwrap_or_default(),
                        request: request.clone(),
                    },
                    stage,
                    &error,
                    constraints,
                    None,
                    String::new(),
                ).map_err(refused)?
            };
            tx.append_act(&record).map(Some)
        })
        .map_err(|error| format!("the accepted run's failure was not recorded: {error}"))
}

/// Whether a hold has been released or ended, so nothing still waits to start from it. Both acts
/// are the request's own and name the hold in `about`.
fn hold_settled(children: &[Act], hold: &str) -> bool {
    children.iter().any(|act| {
        (act.is(super::holds::RELEASED) || act.is(super::holds::HOLD_ENDED))
            && matches!(&act.about, Py::List(about) if about.iter().any(|a| a.as_str() == Some(hold)))
    })
}

fn unread(stop: Stop) -> WriteError {
    match stop {
        Stop::Forward(detail) => refused(format!("the record has {detail}")),
        Stop::Write(error) => error,
    }
}

fn validate(
    record: &ActRecord,
    conversation: Option<&str>,
    turn: Option<&str>,
) -> Result<(), WriteError> {
    let detail = match record.detail.as_ref() {
        Some(Py::Dict(fields)) => fields,
        _ => return Err(refused("before-start failure detail must be an object")),
    };
    let get = |name: &str| {
        detail
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    };
    if record.id.is_empty()
        || !record.at.is_finite()
        || record.actor.is_empty()
        || record.act != "delivery-failed"
        || record.conversation.as_deref() != conversation
        || record.turn.as_deref() != turn
        || record.execution.is_some()
        || record.runtime.is_some()
        || record.because.as_deref().is_none_or(str::is_empty)
        || get("stage").and_then(Py::as_str).is_none_or(str::is_empty)
        || get("before_execution_started") != Some(&Py::Bool(true))
        || !get("requested").is_some_and(Py::is_dict)
        || !matches!(get("traceback"), Some(Py::Str(_)))
    {
        return Err(refused(
            "before-start failure does not exactly name its request, stage and evidence",
        ));
    }
    Ok(())
}

fn exists(tx: &mut mentis_record::write::Txn<'_>, id: &str) -> Result<bool, WriteError> {
    let mut found = false;
    tx.query(
        "SELECT 1 FROM entry WHERE id = ?1 UNION ALL SELECT 1 FROM operational WHERE id = ?1 LIMIT 1",
        &[Param::Text(id)],
        &mut |_| {
            found = true;
            Ok(Flow::Stop)
        },
    )?;
    Ok(found)
}

fn refused(detail: impl Into<String>) -> WriteError {
    WriteError::Refused {
        detail: detail.into(),
    }
}
