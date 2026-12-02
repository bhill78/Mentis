//! Native M4 runtime-permission enforcement.
//!
//! The runtime never receives a permissive fallback callback. This module turns the consent that
//! was read from the record into (a) the small rule set a runtime may enforce without consulting
//! Mentis and (b) a fail-closed answer for every permission request that still reaches Mentis.
//! Only the two classes proven safe by Python's replay are compiled: the run's own Mentis tools and
//! the owner's approve-all mode. File and shell rules remain server decisions because literal
//! runtime paths cannot prove the real-path/protected-path checks made by Mentis.

use std::path::Path;
use std::path::{Component, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::artifacts::{Rec, Stop};
use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Appended, WriteError, Writer};
use mentis_record::{Flow, Param};
use serde_json::{Value, json};

use super::PermissionDecision;

/// Counts the commits that may have changed what a run is allowed without asking (the owner's
/// Permission Mode on a continuation or a follow-up: Python's `consent._after_set`). A question
/// that waits decides its request again when it moves, under the consent then in force.
static CONSENT_STAMP: AtomicU64 = AtomicU64::new(0);

/// A commit that may change a run's consent is being made. Called inside the writer job, so the
/// commit that follows wakes every waiting question after the stamp has moved.
pub fn consent_changed() {
    CONSENT_STAMP.fetch_add(1, Ordering::SeqCst);
}

fn consent_stamp() -> u64 {
    CONSENT_STAMP.load(Ordering::SeqCst)
}

pub const ASK: &str = "ask";
pub const TASK: &str = "task";
pub const DENY: &str = "deny";
pub const ALL: &str = "all";

const ALL_TOOLS: [&str; 12] = [
    "Bash",
    "PowerShell",
    "Read",
    "Grep",
    "Glob",
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
    "WebFetch",
    "WebSearch",
    "mcp__mentis__*",
];

const SELF_DECIDED: [&str; 11] = [
    "Bash",
    "PowerShell",
    "Read",
    "Grep",
    "Glob",
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
    "WebFetch",
    "WebSearch",
];

pub(super) const HARD_SECRET_GLOBS: [&str; 22] = [
    ".env",
    ".env.local",
    ".env.development",
    ".env.dev",
    ".env.production",
    ".env.prod",
    ".env.staging",
    ".env.stage",
    ".env.test",
    ".env.testing",
    ".env.ci",
    ".env.qa",
    ".env.uat",
    ".env.preview",
    ".env.*.local",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    "id_dsa",
    "credentials",
    "credentials.json",
    "auth.json",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Consent {
    pub mode: String,
    pub workspaces: Vec<String>,
    pub categories: Vec<String>,
    pub tools: Vec<String>,
    pub research: bool,
}

/// The bounded, human-readable operation evidence persisted for every answer. The classifier
/// fills this from facts it has verified; the audit path deliberately accepts no raw request JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationEvidence {
    pub summary: String,
    pub kind: String,
    pub category: String,
    pub tool: String,
    pub tool_label: String,
    pub within: bool,
    pub outside: Vec<String>,
    pub resources: Vec<String>,
    pub command: Option<String>,
    pub cwd: Option<String>,
    /// Every simple command's category; consent must cover all of them, not only the strictest.
    pub parts: Vec<String>,
}

/// The exact execution-started identity carried into permission callbacks. Keeping this separate
/// from live projections prevents an answer from being attached to whichever run happens to be
/// visible when the callback fires.
#[derive(Clone, Debug, PartialEq)]
pub struct RunIdentity {
    pub run: String,
    pub at: f64,
    pub actor: String,
    pub conversation: String,
    pub turn: String,
    pub execution: String,
    pub runtime: String,
}

/// Synchronous permission auditing. Unlike Python's old write-behind queue, a successful return
/// means the answer is committed and therefore already flushed. Production must not send an allow
/// or refusal to MARS when this returns an error.
#[derive(Clone)]
pub struct NativeAudit {
    writer: Writer,
}

/// The production permission callback for one native run.  It owns the policy facts rather than
/// accepting a caller-supplied answer function, and every answer is durably recorded before it is
/// returned to MARS.
#[derive(Clone)]
pub struct LivePolicy {
    writer: Writer,
    root: PathBuf,
    run: RunIdentity,
    workspace: Option<PathBuf>,
    wait: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerOption {
    pub label: String,
    pub consequence: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerQuestion {
    pub alias: String,
    pub question: String,
    pub options: Vec<OwnerOption>,
    /// Stable policy words (`once`, `tool`, `task`, `research-task`, `deny`) in option order.
    pub offers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedQuestion {
    pub form: String,
    pub expectation: String,
    pub requested: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnerQuestionState {
    Open,
    Answered {
        label: String,
    },
    Withdrawn,
    Lapsed {
        reason: Option<String>,
    },
    /// An `expectation-met` closed it in a shape this permission owner cannot consume.
    Closed,
}

/// At server start, close permission questions whose asking callback died with the previous
/// process. The read of "still open" and every lapse append share one writer transaction, so an
/// owner answer that committed first stands and an answer cannot land between the check and lapse.
pub fn retire_unconsumable(writer: &Writer, at: f64) -> Result<Vec<Appended>, String> {
    if !at.is_finite() {
        return Err("permission recovery needs a finite clock".into());
    }
    writer
        .run(move |tx| {
            let mut open = Vec::new();
            tx.query(
                "WITH RECURSIVE permission_questions(expectation, conversation, turn, execution, form, run) AS ( \
                     SELECT e.id, e.conversation, e.turn, f.execution, f.id, json_extract(f.detail, '$.run') \
                     FROM operational f JOIN operational e ON e.caused_by = f.caused_by \
                     WHERE f.act = 'decision-form' AND json_extract(f.detail, '$.permission') = 1 \
                       AND e.act = 'expectation-recorded' AND json_extract(e.detail, '$.form') = f.id \
                   ), descendants(root, id) AS ( \
                     SELECT expectation, expectation FROM permission_questions \
                     UNION ALL \
                     SELECT d.root, o.id FROM descendants d JOIN operational o ON o.caused_by = d.id \
                   ) \
                   SELECT q.expectation, q.conversation, q.turn, q.execution, q.form, q.run \
                   FROM permission_questions q \
                   WHERE NOT EXISTS ( \
                     SELECT 1 FROM descendants d JOIN operational o ON o.id = d.id \
                     WHERE d.root = q.expectation AND d.id <> q.expectation \
                       AND o.act IN ('expectation-met', 'decision-answered') \
                   ) ORDER BY (SELECT seq FROM operational WHERE id = q.expectation)",
                &[],
                &mut |row| {
                    let expectation = row.value(0)?.text().map(str::to_owned);
                    let conversation = row.value(1)?.text().map(str::to_owned);
                    let turn = row.value(2)?.text().map(str::to_owned);
                    let execution = row.value(3)?.text().map(str::to_owned);
                    let form = row.value(4)?.text().map(str::to_owned);
                    let run = row.value(5)?.text().map(str::to_owned);
                    if let (Some(expectation), Some(form)) = (expectation, form) {
                        open.push((
                            expectation,
                            conversation,
                            turn,
                            execution,
                            form,
                            run,
                        ));
                    }
                    Ok(Flow::Continue)
                },
            )?;
            let mut retired = Vec::with_capacity(open.len());
            for (expectation, conversation, turn, execution, form, run) in open {
                let id = permission_id()?;
                retired.push(tx.append_act(&ActRecord {
                    id,
                    at,
                    actor: "mentis".into(),
                    act: "expectation-met".into(),
                    conversation,
                    turn,
                    execution,
                    because: Some(
                        "no longer asked: the server whose run asked it stopped, and no run waits \
                         for it any more; nothing was allowed by this question"
                            .into(),
                    ),
                    caused_by: Some(expectation),
                    detail: Some(pyjson::dict([(
                        "lapsed",
                        pyjson::dict([
                            ("reason", Py::str("server-restarted")),
                            ("run", run.as_deref().map_or(Py::None, Py::str)),
                            ("form", Py::str(form)),
                        ]),
                    )])),
                    ..ActRecord::default()
                })?);
            }
            Ok(retired)
        })
        .map_err(|error| format!("abandoned permission questions were not retired: {error}"))
}

fn permission_id() -> Result<String, WriteError> {
    let uuid = crate::session_grant::uuid4().map_err(|error| WriteError::Refused {
        detail: format!("no randomness for a permission act id: {error}"),
    })?;
    Ok(format!(
        "opr-{}",
        uuid.bytes()
            .filter(|byte| *byte != b'-')
            .take(12)
            .map(char::from)
            .collect::<String>()
    ))
}

/// Open the one Needs You question for a permission request. The exact committed run, its carried
/// request, the Brain owner and all three form acts are checked/written under one writer lock.
pub fn open_owner_question(
    writer: &Writer,
    root: impl AsRef<Path>,
    at: f64,
    run: &RunIdentity,
    operation: &OperationEvidence,
    question: &OwnerQuestion,
) -> Result<OpenedQuestion, String> {
    if !at.is_finite()
        || operation.summary.is_empty()
        || operation.kind.is_empty()
        || question.question.trim().is_empty()
        || question.options.is_empty()
        || question.options.len() != question.offers.len()
        || question
            .options
            .iter()
            .any(|option| option.label.trim().is_empty() || option.consequence.trim().is_empty())
        || question.offers.iter().any(|offer| offer.is_empty())
    {
        return Err(
            "an owner permission question needs its operation, words and paired options".into(),
        );
    }
    let root = root.as_ref().to_path_buf();
    let run = run.clone();
    let operation = operation.clone();
    let question = question.clone();
    writer
        .run(move |tx| {
            let mut request = None;
            tx.query(
                "SELECT r.caused_by, e.actor FROM operational r \
                 JOIN operational e ON e.id = r.caused_by AND e.act = 'expectation-recorded' \
                 WHERE r.id = ?1 AND r.act = 'execution-started' AND r.at = ?2 \
                   AND r.actor = ?3 AND r.conversation = ?4 AND r.turn = ?5 \
                   AND r.execution = ?6 AND r.runtime = ?7 LIMIT 1",
                &[
                    Param::Text(&run.run),
                    Param::Real(run.at),
                    Param::Text(&run.actor),
                    Param::Text(&run.conversation),
                    Param::Text(&run.turn),
                    Param::Text(&run.execution),
                    Param::Text(&run.runtime),
                ],
                &mut |row| {
                    request = Some((
                        row.value(0)?.text().map(str::to_owned),
                        row.value(1)?.text().map(str::to_owned),
                    ));
                    Ok(Flow::Stop)
                },
            )?;
            let Some((Some(request), Some(requester))) = request else {
                return Err(WriteError::Refused {
                    detail: "permission question does not name an exact committed run and request"
                        .into(),
                });
            };
            let owner = {
                let mut rec = Rec::new(tx, &root);
                crate::turns::owner(&mut rec).map_err(|stop| match stop {
                    Stop::Write(error) => error,
                    Stop::Forward(detail) => WriteError::Refused {
                        detail: format!("the Brain owner could not be read: {detail}"),
                    },
                })?
            };
            let asked_of = owner.unwrap_or_else(|| requester.clone());
            let form = permission_id()?;
            let expectation = permission_id()?;
            let requested = permission_id()?;
            let (summary, _) = redact(&operation.summary);
            let (command, _) = operation
                .command
                .as_deref()
                .map(redact)
                .unwrap_or_else(|| (String::new(), false));
            let options = Py::List(
                question
                    .options
                    .iter()
                    .map(|option| {
                        pyjson::dict([
                            ("label", Py::str(&option.label)),
                            ("consequence", Py::str(&option.consequence)),
                        ])
                    })
                    .collect(),
            );
            let operation_detail = pyjson::dict([
                ("summary", Py::str(&summary)),
                ("kind", Py::str(&operation.kind)),
                ("category", Py::str(&operation.category)),
                ("tool", Py::str(&operation.tool)),
                ("tool_label", Py::str(&operation.tool_label)),
                ("within", Py::Bool(operation.within)),
                (
                    "outside",
                    Py::List(operation.outside.iter().map(Py::str).collect()),
                ),
                (
                    "resources",
                    Py::List(operation.resources.iter().map(Py::str).collect()),
                ),
                (
                    "command",
                    if command.is_empty() {
                        Py::None
                    } else {
                        Py::str(command)
                    },
                ),
                ("cwd", operation.cwd.as_deref().map_or(Py::None, Py::str)),
                (
                    "offers",
                    Py::List(question.offers.iter().map(Py::str).collect()),
                ),
            ]);
            tx.append_act(&ActRecord {
                id: form.clone(),
                at,
                actor: run.actor.clone(),
                act: "decision-form".into(),
                conversation: Some(run.conversation.clone()),
                turn: Some(run.turn.clone()),
                execution: Some(run.execution.clone()),
                runtime: Some(run.runtime.clone()),
                because: Some("the agent asked permission for this while it works".into()),
                caused_by: Some(request.clone()),
                detail: Some(pyjson::dict([
                    ("questions", Py::int(1)),
                    ("on", Py::str(&run.turn)),
                    ("requester", Py::str(&requester)),
                    ("permission", Py::Bool(true)),
                    ("run", Py::str(&run.run)),
                    (
                        "tool",
                        pyjson::dict([
                            ("title", Py::str(&summary)),
                            ("kind", Py::str(&operation.kind)),
                        ]),
                    ),
                    ("operation", operation_detail),
                ])),
                ..ActRecord::default()
            })?;
            tx.append_act(&ActRecord {
                id: expectation.clone(),
                at,
                actor: run.actor.clone(),
                act: "expectation-recorded".into(),
                conversation: Some(run.conversation.clone()),
                turn: Some(run.turn.clone()),
                because: Some(
                    "the agent asked permission for this while it works; it waits for your answer"
                        .into(),
                ),
                caused_by: Some(request.clone()),
                about: Some(Py::List(vec![Py::str(asked_of)])),
                detail: Some(pyjson::dict([
                    ("options", options),
                    ("form", Py::str(&form)),
                    ("index", Py::int(0)),
                    ("question", Py::str(question.question.trim())),
                    ("requester", Py::str(&requester)),
                    ("expects", Py::str("decision")),
                ])),
                ..ActRecord::default()
            })?;
            tx.append_act(&ActRecord {
                id: requested.clone(),
                at,
                actor: run.actor.clone(),
                act: "decision-requested".into(),
                conversation: Some(run.conversation.clone()),
                turn: Some(run.turn.clone()),
                execution: Some(run.execution.clone()),
                runtime: Some(run.runtime.clone()),
                caused_by: Some(request.clone()),
                about: Some(Py::List(vec![Py::str(&expectation), Py::str(&form)])),
                detail: Some(pyjson::dict([("form", Py::str(&form))])),
                ..ActRecord::default()
            })?;
            Ok(OpenedQuestion {
                form,
                expectation,
                requested,
            })
        })
        .map_err(|error| format!("owner permission question was not committed: {error}"))
}

/// Read what became of the exact permission question. A similarly shaped decision form cannot be
/// substituted: all three acts written by [`open_owner_question`] must still name one form and
/// carried request.
pub fn owner_question_state(
    writer: &Writer,
    opened: &OpenedQuestion,
) -> Result<OwnerQuestionState, String> {
    let opened = opened.clone();
    writer
        .run(move |tx| owner_question_state_in(tx, &opened))
        .map_err(|error| format!("owner permission answer could not be read: {error}"))
}

/// Wait on actual writer commits and re-read the question after each. The commit condition is only
/// an event source, so unrelated writes may wake this; authority remains [`owner_question_state`].
/// `Open` at the deadline means the caller must atomically retire the form before refusing MARS.
pub fn wait_for_owner_answer(
    writer: &Writer,
    opened: &OpenedQuestion,
    limit: Duration,
) -> Result<OwnerQuestionState, String> {
    let deadline = Instant::now() + limit;
    loop {
        // Capture before reading: a commit between this and the read is either visible to the read,
        // or advances the position and makes the following wait return immediately.
        let position = writer.commit_position();
        let state = owner_question_state(writer, opened)?;
        if state != OwnerQuestionState::Open {
            return Ok(state);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || writer.wait_for_commit_after(position, left).is_none() {
            return Ok(OwnerQuestionState::Open);
        }
    }
}

/// Close a question whose callback can no longer consume an answer. The state check and lapse
/// append are one transaction: if the owner's answer committed first it is returned unchanged.
pub fn retire_owner_question(
    writer: &Writer,
    opened: &OpenedQuestion,
    run: &RunIdentity,
    at: f64,
    reason: &str,
) -> Result<OwnerQuestionState, String> {
    if !at.is_finite()
        || !matches!(
            reason,
            "timed-out" | "run-stopped" | "run-ended" | "wait-failed" | "consent-changed"
        )
    {
        return Err("a live permission lapse needs its finite clock and known reason".into());
    }
    let opened = opened.clone();
    let run = run.clone();
    let reason = reason.to_owned();
    writer
        .run(move |tx| lapse_in(tx, &opened, &run, at, &reason))
        .map_err(|error| format!("owner permission question was not retired: {error}"))
}

/// [`retire_owner_question`] inside a writer job that is already open.
fn lapse_in(
    tx: &mut mentis_record::write::Txn<'_>,
    opened: &OpenedQuestion,
    run: &RunIdentity,
    at: f64,
    reason: &str,
) -> Result<OwnerQuestionState, WriteError> {
    let state = owner_question_state_in(tx, opened)?;
    if state != OwnerQuestionState::Open {
        return Ok(state);
    }
    let mut exact = false;
    tx.query(
        "SELECT 1 FROM operational WHERE id = ?1 AND act = 'decision-form' \
         AND conversation = ?2 AND turn = ?3 AND execution = ?4 \
         AND json_extract(detail, '$.run') = ?5 LIMIT 1",
        &[
            Param::Text(&opened.form),
            Param::Text(&run.conversation),
            Param::Text(&run.turn),
            Param::Text(&run.execution),
            Param::Text(&run.run),
        ],
        &mut |_| {
            exact = true;
            Ok(Flow::Stop)
        },
    )?;
    if !exact {
        return Err(WriteError::Refused {
            detail: "the permission lapse does not name the exact form and run".into(),
        });
    }
    let words = match reason {
        "timed-out" => {
            "it waited for an answer as long as a run may, and was refused for want of one"
        }
        "run-stopped" => "its run was stopped while it waited",
        "run-ended" => "its run ended while it waited",
        "wait-failed" => "the wait for its answer failed, and its run was refused",
        "consent-changed" => {
            "the owner changed the run's Permission Mode while it waited, and its request \
             was answered under the mode now in force"
        }
        _ => unreachable!(),
    };
    tx.append_act(&ActRecord {
        id: permission_id()?,
        at,
        actor: "mentis".into(),
        act: "expectation-met".into(),
        conversation: Some(run.conversation.clone()),
        turn: Some(run.turn.clone()),
        execution: Some(run.execution.clone()),
        caused_by: Some(opened.expectation.clone()),
        because: Some(format!(
            "no longer asked: {words}; nothing was allowed by this question"
        )),
        detail: Some(pyjson::dict([(
            "lapsed",
            pyjson::dict([
                ("reason", Py::str(reason)),
                ("run", Py::str(&run.run)),
                ("form", Py::str(&opened.form)),
            ]),
        )])),
        ..ActRecord::default()
    })?;
    Ok(OwnerQuestionState::Lapsed {
        reason: Some(reason.to_owned()),
    })
}

fn owner_question_state_in(
    tx: &mut mentis_record::write::Txn<'_>,
    opened: &OpenedQuestion,
) -> Result<OwnerQuestionState, WriteError> {
    let mut asked_of = None;
    tx.query(
        "SELECT e.about FROM operational e \
         JOIN operational f ON f.id = json_extract(e.detail, '$.form') \
         JOIN operational d ON d.id = ?3 AND d.act = 'decision-requested' \
         WHERE e.id = ?1 AND e.act = 'expectation-recorded' \
           AND f.id = ?2 AND f.act = 'decision-form' \
           AND json_extract(f.detail, '$.permission') = 1 \
           AND json_extract(d.detail, '$.form') = f.id \
           AND e.caused_by = f.caused_by AND d.caused_by = f.caused_by LIMIT 1",
        &[
            Param::Text(&opened.expectation),
            Param::Text(&opened.form),
            Param::Text(&opened.requested),
        ],
        &mut |row| {
            asked_of = row.value(0)?.text().and_then(pyjson::loads);
            Ok(Flow::Stop)
        },
    )?;
    let Some(asked_of) = asked_of
        .as_ref()
        .and_then(Py::as_list)
        .and_then(|items| items.first())
        .and_then(Py::as_str)
        .map(str::to_owned)
    else {
        return Err(WriteError::Refused {
            detail: "the permission question's exact form identity is not readable".into(),
        });
    };
    let mut state = OwnerQuestionState::Open;
    tx.query(
        "SELECT actor, act, detail FROM operational WHERE caused_by = ?1 ORDER BY seq",
        &[Param::Text(&opened.expectation)],
        &mut |row| {
            if state != OwnerQuestionState::Open {
                return Ok(Flow::Stop);
            }
            let actor = row.value(0)?.text();
            let act = row.value(1)?.text();
            let detail = row.value(2)?.text().and_then(pyjson::loads);
            if act == Some("decision-answered") && actor == Some(asked_of.as_str()) {
                if let Some(label) = detail
                    .as_ref()
                    .and_then(|detail| detail.get("label"))
                    .and_then(Py::as_str)
                {
                    state = OwnerQuestionState::Answered {
                        label: label.to_owned(),
                    };
                } else {
                    state = OwnerQuestionState::Closed;
                }
            } else if act == Some("expectation-met") {
                let withdrawn = actor == Some(asked_of.as_str())
                    && detail
                        .as_ref()
                        .and_then(|detail| detail.get("withdrawn"))
                        .is_some_and(Py::truthy);
                if withdrawn {
                    state = OwnerQuestionState::Withdrawn;
                } else if let Some(lapsed) = detail.as_ref().and_then(|detail| detail.get("lapsed"))
                {
                    state = OwnerQuestionState::Lapsed {
                        reason: lapsed.get("reason").and_then(Py::as_str).map(str::to_owned),
                    };
                } else {
                    state = OwnerQuestionState::Closed;
                }
            }
            Ok(Flow::Continue)
        },
    )?;
    Ok(state)
}

impl NativeAudit {
    pub fn new(writer: Writer) -> Self {
        Self { writer }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &self,
        id: impl Into<String>,
        at: f64,
        run: &RunIdentity,
        operation: &OperationEvidence,
        answer: &str,
        by: &str,
        form: Option<&str>,
    ) -> Result<Appended, String> {
        let record = answered_record(id, at, run, operation, answer, by, form)?;
        let run = run.clone();
        self.writer
            .run(move |tx| {
                let mut exact = false;
                tx.query(
                    "SELECT 1 FROM operational WHERE id = ?1 AND act = 'execution-started' \
                     AND actor = ?2 AND conversation = ?3 AND turn = ?4 AND execution = ?5 \
                     AND runtime = ?6 AND at = ?7 LIMIT 1",
                    &[
                        Param::Text(&run.run),
                        Param::Text(&run.actor),
                        Param::Text(&run.conversation),
                        Param::Text(&run.turn),
                        Param::Text(&run.execution),
                        Param::Text(&run.runtime),
                        Param::Real(run.at),
                    ],
                    &mut |_| {
                        exact = true;
                        Ok(Flow::Stop)
                    },
                )?;
                if !exact {
                    return Err(WriteError::Refused {
                        detail: "permission answer does not name the exact committed run".into(),
                    });
                }
                tx.append_act(&record)
            })
            .map_err(|error| format!("permission answer was not committed: {error}"))
    }
}

impl LivePolicy {
    pub fn new(
        writer: Writer,
        root: impl AsRef<Path>,
        run: RunIdentity,
        workspace: Option<impl AsRef<Path>>,
        wait: Duration,
    ) -> Result<Self, String> {
        if run.run.is_empty()
            || run.actor.is_empty()
            || run.conversation.is_empty()
            || run.turn.is_empty()
            || run.execution.is_empty()
            || run.runtime.is_empty()
            || !run.at.is_finite()
            || wait.is_zero()
        {
            return Err("a live permission owner needs its exact run and wait".into());
        }
        Ok(Self {
            writer,
            root: root.as_ref().to_path_buf(),
            run,
            workspace: workspace.map(|path| path.as_ref().to_path_buf()),
            wait,
        })
    }

    /// The callback shape consumed by [`super::PromptSpec`].
    pub fn callback(mut self) -> Box<dyn FnMut(&Value) -> PermissionDecision + Send> {
        Box::new(move |request| self.handle(request))
    }

    pub fn handle(&mut self, request: &Value) -> PermissionDecision {
        // Taken before the consent is read: a change after this is decided again while waiting.
        let stamp = consent_stamp();
        let consent = match self.consent_now() {
            Ok(consent) => consent,
            Err(error) => {
                let operation = classify(
                    request,
                    self.workspace.as_deref(),
                    &self.root,
                    &Consent::ask(),
                );
                return self.recorded(
                    request,
                    &operation,
                    "refused",
                    &format!("consent-unreadable: {error}"),
                    None,
                );
            }
        };
        let (operation, verdict, by) = self.decide_under(request, &consent);
        match verdict {
            Verdict::Allow => self.recorded(request, &operation, "allowed", by, None),
            Verdict::Deny => self.recorded(request, &operation, "refused", by, None),
            Verdict::Ask => self.ask_owner(request, &operation, &consent, stamp),
        }
    }

    /// `permissions.decide` of this request under this consent: what it is, whether it is allowed,
    /// refused or asked, and whose authority says so.
    fn decide_under(
        &self,
        request: &Value,
        consent: &Consent,
    ) -> (OperationEvidence, Verdict, &'static str) {
        let operation = classify(request, self.workspace.as_deref(), &self.root, consent);
        // A CARRIER'S WORKFLOW CHANGE AUTHORISES NO IMPLEMENTATION: while one is pending the
        // run's implicit allowance to edit in its own workspace does not apply.
        let standing_edit = operation.kind != "edit" || !operation.within || !self.carrier_change();
        let verdict = live_verdict(request, &operation, consent, standing_edit);
        let by = match verdict {
            Verdict::Allow => authority(&operation, consent, standing_edit),
            Verdict::Deny => "deny",
            Verdict::Ask => "",
        };
        (operation, verdict, by)
    }

    /// Whether the carrier's Workflow change is pending on this run's work
    /// (`pending_carrier_change`). Unreadable is read as pending: it fails closed.
    fn carrier_change(&self) -> bool {
        let run = self.run.run.clone();
        self.writer
            .run(move |tx| {
                let mut rec = crate::artifacts::Rec::new(tx, std::path::Path::new(""));
                let read = |stop: crate::artifacts::Stop| match stop {
                    crate::artifacts::Stop::Write(error) => error,
                    crate::artifacts::Stop::Forward(why) => {
                        WriteError::Refused { detail: why.into() }
                    }
                };
                let request = rec
                    .act(Some(&run))
                    .map_err(read)?
                    .and_then(|start| start.caused_by);
                match request {
                    Some(request) => {
                        Ok(super::workflow::pending_carrier_change(&mut rec, &request)
                            .map_err(read)?
                            .is_some())
                    }
                    None => Ok(false),
                }
            })
            .unwrap_or(true)
    }

    pub(super) fn consent_now(&self) -> Result<Consent, String> {
        let run = self.run.clone();
        self.writer
            .run(move |tx| project_consent(tx, &run))
            .map_err(|error| format!("current durable consent is unavailable: {error}"))
    }

    fn ask_owner(
        &self,
        request: &Value,
        operation: &OperationEvidence,
        consent: &Consent,
        stamp: u64,
    ) -> PermissionDecision {
        if option(request, "allow_once").is_none() {
            return self.recorded(request, operation, "refused", "unanswered", None);
        }
        let research = operation.category == "research";
        let mut options = vec![OwnerOption {
            label: "Allow once".into(),
            consequence: "Only this operation; the next one like it is asked again.".into(),
        }];
        let mut offers = vec!["once".into()];
        if research {
            options.push(OwnerOption {
                label: "Allow web research for this task".into(),
                consequence: "Public web searches and pages proceed for the rest of this task; shell network commands, uploads and logins are still asked.".into(),
            });
            offers.push("research".into());
        } else {
            let tool = operation.within
                && operation.category != "mentis"
                && operation.parts.iter().all(|part| {
                    part == "other" || consent.categories.iter().any(|category| category == part)
                });
            if tool {
                options.push(OwnerOption {
                    label: format!("Allow {} for this run", operation.tool_label),
                    consequence: format!(
                        "Every {} operation inside the approved workspaces proceeds until this run ends; anything outside is still asked.",
                        operation.tool_label
                    ),
                });
                offers.push("tool".into());
            }
            if operation.within {
                options.push(OwnerOption {
                    label: "Allow within this task".into(),
                    consequence: "Routine work inside the approved workspaces proceeds for the rest of this task, including delegated work; anything else is still asked.".into(),
                });
                offers.push("task".into());
            }
        }
        options.push(OwnerOption {
            label: "Deny".into(),
            consequence: "Refuse this operation; the agent is told it was refused.".into(),
        });
        offers.push("deny".into());
        let question = OwnerQuestion {
            alias: "the agent".into(),
            question: format!("The agent asks to {}?", lower_first(&operation.summary)),
            options,
            offers: offers.clone(),
        };
        let now = epoch();
        let opened = match open_owner_question(
            &self.writer,
            &self.root,
            now,
            &self.run,
            operation,
            &question,
        ) {
            Ok(opened) => opened,
            Err(_) => return self.recorded(request, operation, "refused", "unanswered", None),
        };
        let state = match self.wait_deciding(request, &opened, consent, stamp) {
            Waited::Decided {
                operation,
                allowed,
                by,
            } => {
                // The owner changed the mode while this waited, and the request is answered
                // under the mode now in force (recorded as the answer of that authority).
                return self.recorded(
                    request,
                    &operation,
                    if allowed { "allowed" } else { "refused" },
                    by,
                    Some(&opened.form),
                );
            }
            // Nothing will consume an answer now: the question stops asking, as Python's wait
            // retires it when its run is stopped or has ended.
            Waited::Over(reason) => {
                retire_owner_question(&self.writer, &opened, &self.run, epoch(), reason)
            }
            Waited::State(state) => state,
        };
        let state = match state {
            Ok(OwnerQuestionState::Open) => {
                retire_owner_question(&self.writer, &opened, &self.run, epoch(), "timed-out")
            }
            Ok(state) => Ok(state),
            Err(_) => {
                retire_owner_question(&self.writer, &opened, &self.run, epoch(), "wait-failed")
            }
        };
        match state {
            Ok(OwnerQuestionState::Answered { label })
                if label.eq_ignore_ascii_case("Allow once") =>
            {
                self.recorded(request, operation, "allowed", "owner", Some(&opened.form))
            }
            Ok(OwnerQuestionState::Answered { label })
                if research && label.eq_ignore_ascii_case("Allow web research for this task") =>
            {
                match self.persist_choice(&opened.form, "research", operation, consent) {
                    Ok(()) => {
                        self.recorded(request, operation, "allowed", "owner", Some(&opened.form))
                    }
                    Err(error) => self.recorded(
                        request,
                        operation,
                        "refused",
                        &format!("owner-choice-uncommitted: {error}"),
                        Some(&opened.form),
                    ),
                }
            }
            Ok(OwnerQuestionState::Answered { label })
                if offers.iter().any(|offer| offer == "tool")
                    && label.eq_ignore_ascii_case(&format!(
                        "Allow {} for this run",
                        operation.tool_label
                    )) =>
            {
                match self.persist_choice(&opened.form, "tool", operation, consent) {
                    Ok(()) => {
                        self.recorded(request, operation, "allowed", "owner", Some(&opened.form))
                    }
                    Err(error) => self.recorded(
                        request,
                        operation,
                        "refused",
                        &format!("owner-choice-uncommitted: {error}"),
                        Some(&opened.form),
                    ),
                }
            }
            Ok(OwnerQuestionState::Answered { label })
                if offers.iter().any(|offer| offer == "task")
                    && label.eq_ignore_ascii_case("Allow within this task") =>
            {
                match self.persist_choice(&opened.form, "task", operation, consent) {
                    Ok(()) => {
                        self.recorded(request, operation, "allowed", "owner", Some(&opened.form))
                    }
                    Err(error) => self.recorded(
                        request,
                        operation,
                        "refused",
                        &format!("owner-choice-uncommitted: {error}"),
                        Some(&opened.form),
                    ),
                }
            }
            _ => self.recorded(request, operation, "refused", "owner", Some(&opened.form)),
        }
    }

    /// [`wait_for_owner_answer`], and one thing more (Python's `again()` in `web.permissions`): when
    /// the owner's consent may have moved (`consent_changed`), this request is decided again under
    /// the consent now in force, as a new request would be. Allowed or refused by that, the
    /// question is closed as `consent-changed` in the same writer job that read the consent, so
    /// an answer or a further change that landed first stands; still to be asked, it keeps
    /// waiting. Nothing widens beyond what the consent says: the verdict is the one a request
    /// made now would get.
    fn wait_deciding(
        &self,
        request: &Value,
        opened: &OpenedQuestion,
        asked_under: &Consent,
        mut stamp: u64,
    ) -> Waited {
        let deadline = Instant::now() + self.wait;
        loop {
            // Captured before reading: a commit between this and the read is either seen by the
            // read, or moves the position and makes the wait return at once.
            let position = self.writer.commit_position();
            match owner_question_state(&self.writer, opened) {
                Ok(OwnerQuestionState::Open) => {}
                other => return Waited::State(other),
            }
            if let Some(reason) = self.run_over() {
                return Waited::Over(reason);
            }
            if consent_stamp() != stamp {
                stamp = consent_stamp();
                match self.decide_again(request, opened, asked_under) {
                    Ok(Again::Decided {
                        operation,
                        allowed,
                        by,
                    }) => {
                        return Waited::Decided {
                            operation,
                            allowed,
                            by,
                        };
                    }
                    Ok(Again::Answered(state)) => return Waited::State(Ok(state)),
                    Ok(Again::Asks) => {}
                    // Moved again between reading and closing: look once more.
                    Ok(Again::Moved) => stamp = stamp.wrapping_sub(1),
                    // Fails closed: the question is retired as a failed wait.
                    Err(error) => return Waited::State(Err(error)),
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || self.writer.wait_for_commit_after(position, left).is_none() {
                return Waited::State(Ok(OwnerQuestionState::Open));
            }
        }
    }

    /// Whether this run was stopped (`execution-stop-asked`) or has ended (a result, a failure or
    /// a recovery under its start): the only things that end a wait for an answer besides the
    /// answer and the time it may take. Unreadable is not over: the wait's own checks go on.
    fn run_over(&self) -> Option<&'static str> {
        let run = self.run.run.clone();
        self.writer
            .run(move |tx| {
                let mut over = None;
                tx.query(
                    "SELECT act FROM operational WHERE caused_by = ?1 AND act IN \
                     ('execution-stop-asked', 'result-returned', 'delivery-failed', \
                      'result-recovered') ORDER BY seq",
                    &[Param::Text(&run)],
                    &mut |row| {
                        let act = row.value(0)?.text().map(str::to_owned);
                        if act.as_deref() == Some("execution-stop-asked") {
                            over = Some("run-stopped");
                            return Ok(Flow::Stop);
                        }
                        over = Some("run-ended");
                        Ok(Flow::Continue)
                    },
                )?;
                Ok(over)
            })
            .unwrap_or(None)
    }

    fn decide_again(
        &self,
        request: &Value,
        opened: &OpenedQuestion,
        asked_under: &Consent,
    ) -> Result<Again, String> {
        let consent = self.consent_now()?;
        if consent == *asked_under {
            return Ok(Again::Asks);
        }
        let (operation, verdict, by) = self.decide_under(request, &consent);
        let allowed = match verdict {
            Verdict::Ask => return Ok(Again::Asks),
            Verdict::Allow => true,
            Verdict::Deny => false,
        };
        let (run, form, at) = (self.run.clone(), opened.clone(), epoch());
        let held = consent.clone();
        let closed = self
            .writer
            .run(move |tx| {
                // The consent is read in the same job that closes the question.
                if project_consent(tx, &run)? != held {
                    return Ok(None);
                }
                let state = owner_question_state_in(tx, &form)?;
                if state != OwnerQuestionState::Open {
                    return Ok(Some(Err(state)));
                }
                lapse_in(tx, &form, &run, at, "consent-changed")?;
                Ok(Some(Ok(())))
            })
            .map_err(|error| format!("the question was not decided again: {error}"))?;
        Ok(match closed {
            None => Again::Moved,
            Some(Ok(())) => Again::Decided {
                operation,
                allowed,
                by,
            },
            Some(Err(state)) => Again::Answered(state),
        })
    }

    fn persist_choice(
        &self,
        form: &str,
        choice: &str,
        operation: &OperationEvidence,
        consent: &Consent,
    ) -> Result<(), String> {
        let run = self.run.clone();
        let form = form.to_owned();
        let choice = choice.to_owned();
        let tool = operation.tool.clone();
        let workspaces = consent.workspaces.clone();
        let categories = if consent.mode == TASK {
            consent.categories.clone()
        } else {
            Consent::ask().categories
        };
        self.writer
            .run(move |tx| {
                let mut owner = None;
                tx.query(
                    "SELECT id FROM entry WHERE def_name = 'participant' AND +family = 'entry' \
                     AND link_relation IS NULL AND json_extract(body, '$.about') = 'the owner' \
                     ORDER BY +seq LIMIT 1",
                    &[],
                    &mut |row| {
                        owner = row.value(0)?.text().map(str::to_owned);
                        Ok(Flow::Stop)
                    },
                )?;
                let owner = owner.ok_or_else(|| WriteError::Refused {
                    detail: "the Brain names no owner for a durable research choice".into(),
                })?;
                let mut request = None;
                tx.query(
                    "SELECT caused_by FROM operational WHERE id = ?1 AND act = 'execution-started' \
                     AND at = ?2 AND actor = ?3 AND conversation = ?4 AND turn = ?5 \
                     AND execution = ?6 AND runtime = ?7 LIMIT 1",
                    &[
                        Param::Text(&run.run),
                        Param::Real(run.at),
                        Param::Text(&run.actor),
                        Param::Text(&run.conversation),
                        Param::Text(&run.turn),
                        Param::Text(&run.execution),
                        Param::Text(&run.runtime),
                    ],
                    &mut |row| {
                        request = row.value(0)?.text().map(str::to_owned);
                        Ok(Flow::Stop)
                    },
                )?;
                let request = request.ok_or_else(|| WriteError::Refused {
                    detail: "the research choice does not name the exact committed run".into(),
                })?;
                let (caused_by, detail, because) = match choice.as_str() {
                    "research" => (
                        request,
                        pyjson::dict([
                            ("scope", Py::str("task")),
                            ("run", Py::str(&run.run)),
                            ("research", Py::Bool(true)),
                        ]),
                        format!("allowed web research for this task, answering {form}"),
                    ),
                    "tool" => (
                        run.run.clone(),
                        pyjson::dict([
                            ("scope", Py::str("run")),
                            ("allow_tools", Py::List(vec![Py::str(&tool)])),
                            ("revoke_tools", Py::List(Vec::new())),
                        ]),
                        format!("allowed {tool} for this run, answering {form}"),
                    ),
                    "task" => (
                        request,
                        pyjson::dict([
                            ("scope", Py::str("task")),
                            ("run", Py::str(&run.run)),
                            (
                                "consent",
                                pyjson::dict([
                                    ("mode", Py::str("task")),
                                    (
                                        "workspaces",
                                        Py::List(workspaces.iter().map(Py::str).collect()),
                                    ),
                                    (
                                        "categories",
                                        Py::List(categories.iter().map(Py::str).collect()),
                                    ),
                                ]),
                            ),
                        ]),
                        format!("allowed routine work within this task, answering {form}"),
                    ),
                    _ => {
                        return Err(WriteError::Refused {
                            detail: "the owner chose an unknown permission scope".into(),
                        });
                    }
                };
                tx.append_act(&ActRecord {
                    id: permission_id()?,
                    at: epoch(),
                    actor: owner,
                    act: "consent-set".into(),
                    conversation: Some(run.conversation),
                    turn: Some(run.turn),
                    execution: Some(run.execution),
                    runtime: Some(run.runtime),
                    caused_by: Some(caused_by),
                    because: Some(because),
                    detail: Some(detail),
                    ..ActRecord::default()
                })?;
                Ok(())
            })
            .map_err(|error| format!("the owner permission choice was not committed: {error}"))
    }

    fn recorded(
        &self,
        request: &Value,
        operation: &OperationEvidence,
        answer: &str,
        by: &str,
        form: Option<&str>,
    ) -> PermissionDecision {
        let result = NativeAudit::new(self.writer.clone()).record(
            match permission_id() {
                Ok(id) => id,
                Err(error) => {
                    return refused(&format!("permission audit identity failed: {error}"));
                }
            },
            epoch(),
            &self.run,
            operation,
            answer,
            by,
            form,
        );
        if let Err(error) = result {
            return refused(&format!("permission audit failed: {error}"));
        }
        if answer == "allowed" {
            selected(
                request,
                "allow_once",
                "allowed by native Mentis permission policy",
            )
        } else {
            selected(
                request,
                "reject_once",
                "refused by native Mentis permission policy",
            )
        }
    }
}

/// The consent in force for the committed run, as the record projects it now.
fn project_consent(
    tx: &mut mentis_record::write::Txn<'_>,
    run: &RunIdentity,
) -> Result<Consent, WriteError> {
    const START: &str = concat!(
        "SELECT ",
        mentis_ops::act_columns!(),
        " FROM operational WHERE id = ?1 AND act = 'execution-started' AND at = ?2 \
         AND actor = ?3 AND conversation = ?4 AND turn = ?5 AND execution = ?6 \
         AND runtime = ?7 LIMIT 1"
    );
    let mut start = None;
    tx.query(
        START,
        &[
            Param::Text(&run.run),
            Param::Real(run.at),
            Param::Text(&run.actor),
            Param::Text(&run.conversation),
            Param::Text(&run.turn),
            Param::Text(&run.execution),
            Param::Text(&run.runtime),
        ],
        &mut |row| {
            start = Some(mentis_ops::acts::Act::read(row, 0)?);
            Ok(Flow::Stop)
        },
    )?;
    let start = start.ok_or_else(|| WriteError::Refused {
        detail: "live consent does not name the exact committed run".into(),
    })?;
    let mut scope = crate::artifacts::InTxn { tx, n: 0 };
    let asked = mentis_ops::asked::asked_with(&mut scope, &start).map_err(|error| {
        WriteError::Refused {
            detail: format!("live consent could not be projected: {error}"),
        }
    })?;
    Consent::from_projection(asked.get("consent"))
        .map_err(|detail| WriteError::Refused { detail })
}

/// How a wait for the owner ended.
#[allow(clippy::large_enum_variant)]
enum Waited {
    State(Result<OwnerQuestionState, String>),
    /// Its run was stopped, or ended, while it was asked: why it stops being asked.
    Over(&'static str),
    /// Decided again under a consent the owner changed, and closed for it.
    Decided {
        operation: OperationEvidence,
        allowed: bool,
        by: &'static str,
    },
}

/// What deciding a waiting question again under the consent now in force came to.
#[allow(clippy::large_enum_variant)]
enum Again {
    /// Still to be asked.
    Asks,
    /// Closed as `consent-changed`; this is its answer.
    Decided {
        operation: OperationEvidence,
        allowed: bool,
        by: &'static str,
    },
    /// The owner's answer, or another closing, landed first.
    Answered(OwnerQuestionState),
    /// The consent moved again before this could close it.
    Moved,
}

fn selected(request: &Value, kind: &str, reason: &str) -> PermissionDecision {
    match option(request, kind) {
        Some(id) => PermissionDecision {
            result: json!({"outcome": {"outcome": "selected", "optionId": id}}),
            reason: reason.into(),
        },
        None => refused(reason),
    }
}

fn epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn lower_first(value: &str) -> String {
    let mut chars = value.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

/// Build Python's `operation-answered` shape. All potentially secret text is redacted before the
/// record exists, so a rejected append cannot leak it through diagnostics either.
pub fn answered_record(
    id: impl Into<String>,
    at: f64,
    run: &RunIdentity,
    operation: &OperationEvidence,
    answer: &str,
    by: &str,
    form: Option<&str>,
) -> Result<ActRecord, String> {
    let id = id.into();
    if id.is_empty()
        || !at.is_finite()
        || run.run.is_empty()
        || run.actor.is_empty()
        || run.conversation.is_empty()
        || run.turn.is_empty()
        || run.execution.is_empty()
        || run.runtime.is_empty()
        || operation.summary.is_empty()
        || operation.category.is_empty()
        || operation.tool.is_empty()
        || answer.is_empty()
        || by.is_empty()
        || form.is_some_and(str::is_empty)
    {
        return Err(
            "a permission audit needs its complete run, operation and answer identity".into(),
        );
    }
    let (summary, summary_redacted) = redact(&operation.summary);
    let (command, command_redacted) = operation
        .command
        .as_deref()
        .map(redact)
        .unwrap_or_else(|| (String::new(), false));
    let mut detail = pyjson::dict([
        (
            "operation",
            pyjson::dict([
                ("summary", Py::str(&summary)),
                ("category", Py::str(&operation.category)),
                ("tool", Py::str(&operation.tool)),
                ("tool_label", Py::str(&operation.tool_label)),
                ("within", Py::Bool(operation.within)),
                (
                    "outside",
                    Py::List(operation.outside.iter().take(3).map(Py::str).collect()),
                ),
                (
                    "resources",
                    Py::List(operation.resources.iter().take(5).map(Py::str).collect()),
                ),
                (
                    "command",
                    if command.is_empty() {
                        Py::None
                    } else {
                        Py::str(command.chars().take(2000).collect::<String>())
                    },
                ),
                ("cwd", operation.cwd.as_deref().map_or(Py::None, Py::str)),
            ]),
        ),
        ("answer", Py::str(answer)),
        ("by", Py::str(by)),
    ]);
    if summary_redacted || command_redacted {
        detail.set("redacted", Py::Bool(true));
    }
    if let Some(form) = form {
        detail.set("form", Py::str(form));
    }
    Ok(ActRecord {
        id,
        at,
        actor: run.actor.clone(),
        act: "operation-answered".into(),
        conversation: Some(run.conversation.clone()),
        turn: Some(run.turn.clone()),
        execution: Some(run.execution.clone()),
        runtime: Some(run.runtime.clone()),
        because: Some(
            format!("{answer} by {by}: {summary}")
                .chars()
                .take(300)
                .collect(),
        ),
        caused_by: Some(run.run.clone()),
        detail: Some(detail),
        ..ActRecord::default()
    })
}

impl Consent {
    pub fn ask() -> Self {
        Self {
            mode: ASK.into(),
            workspaces: Vec::new(),
            categories: vec![
                "read".into(),
                "edit".into(),
                "test".into(),
                "build".into(),
                "run".into(),
                "git".into(),
            ],
            tools: Vec::new(),
            research: false,
        }
    }

    fn from_projection(value: Option<&Py>) -> Result<Self, String> {
        let value = value.ok_or("the run has no durable consent projection")?;
        let Py::Dict(fields) = value else {
            return Err("the run's durable consent is not an object".into());
        };
        let get = |name: &str| {
            fields
                .iter()
                .find(|(held, _)| held == name)
                .map(|(_, value)| value)
        };
        let mode = get("mode")
            .and_then(Py::as_str)
            .filter(|mode| matches!(*mode, ASK | TASK | DENY | ALL))
            .ok_or("the run's durable consent has an unknown mode")?
            .to_owned();
        let strings = |name: &str| -> Result<Vec<String>, String> {
            get(name)
                .and_then(Py::as_list)
                .ok_or_else(|| format!("the run's durable consent {name} is not a list"))?
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                        .ok_or_else(|| {
                            format!("the run's durable consent {name} has a non-name value")
                        })
                })
                .collect()
        };
        Ok(Self {
            mode,
            workspaces: strings("workspaces")?,
            categories: strings("categories")?,
            tools: strings("tools")?,
            research: get("research")
                .and_then(|research| research.get("authorized"))
                .is_some_and(Py::truthy),
        })
    }
}

/// Project consent for the exact proposed start before MARS opens. The start transaction rechecks
/// the request and live callbacks project again after commit; this snapshot only compiles the
/// runtime's initial fail-closed rules and is never authority for the durable start.
pub fn initial_consent(writer: &Writer, start: &ActRecord) -> Result<(Consent, Py), String> {
    let start = mentis_ops::acts::Act::proposed(start);
    writer
        .run(move |tx| {
            let mut scope = crate::artifacts::InTxn { tx, n: 0 };
            let asked = mentis_ops::asked::asked_with(&mut scope, &start).map_err(|error| {
                WriteError::Refused {
                    detail: format!("initial consent could not be projected: {error}"),
                }
            })?;
            let projection = asked
                .get("consent")
                .cloned()
                .ok_or_else(|| WriteError::Refused {
                    detail: "the proposed run has no consent projection".into(),
                })?;
            let consent = Consent::from_projection(Some(&projection))
                .map_err(|detail| WriteError::Refused { detail })?;
            Ok((consent, projection))
        })
        .map_err(|error| format!("initial durable consent is unavailable: {error}"))
}

pub fn mars_consent(consent: &Consent, workspace: &Path, runtime: &str) -> Value {
    let here = consent_path_key(workspace);
    let workspaces = consent
        .workspaces
        .iter()
        .filter(|path| consent_path_key(Path::new(path)) != here)
        .cloned()
        .collect::<Vec<_>>();
    let mut value = json!({
        "mode": if consent.mode == ALL { TASK } else { consent.mode.as_str() },
        "workspaces": workspaces,
    });
    if runtime == "claude" {
        value.as_object_mut().expect("built as an object").insert(
            "runtime_rules".into(),
            compile_runtime_rules(consent).as_json(),
        );
    }
    value
}

fn consent_path_key(path: &Path) -> String {
    let value = path.to_string_lossy().replace('\\', "/");
    let value = value.trim_end_matches('/');
    if cfg!(windows) {
        value.to_lowercase()
    } else {
        value.to_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeRules {
    pub allow: Vec<String>,
    /// MARS applies these as runtime ask rules. They prevent a runtime's own defaults or settings
    /// from bypassing the server decision.
    pub deny: Vec<String>,
    /// Claude's own hard refusal list. Owner approval deliberately cannot expose these through its
    /// Read/Grep/Glob tools; the documented shell-read path still reaches Mentis.
    pub refuse: Vec<String>,
}

impl RuntimeRules {
    pub fn as_json(&self) -> Value {
        json!({"allow": self.allow, "deny": self.deny, "refuse": self.refuse})
    }
}

/// Python `permission_rules.compile_claude`, restricted to its production
/// `COMPILED_CLASSES = {mentis-tools, approve-all}`.
pub fn compile_runtime_rules(consent: &Consent) -> RuntimeRules {
    if consent.mode == ALL {
        return RuntimeRules {
            allow: ALL_TOOLS.iter().map(|tool| (*tool).into()).collect(),
            deny: Vec::new(),
            refuse: Vec::new(),
        };
    }
    RuntimeRules {
        allow: vec!["mcp__mentis__*".into()],
        deny: SELF_DECIDED.iter().map(|tool| (*tool).into()).collect(),
        refuse: hard_secret_rules(),
    }
}

fn hard_secret_rules() -> Vec<String> {
    let mut rules = Vec::with_capacity(HARD_SECRET_GLOBS.len() * 2);
    for prefix in ["**/", "//**/"] {
        for name in HARD_SECRET_GLOBS {
            rules.push(format!("Read({prefix}{})", case_pattern(name)));
        }
    }
    rules
}

fn classify(
    request: &Value,
    workspace: Option<&Path>,
    brain: &Path,
    consent: &Consent,
) -> OperationEvidence {
    let tool = request.get("tool_call").and_then(Value::as_object);
    let kind = tool
        .and_then(|tool| tool.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("other");
    let name = tool.and_then(tool_name).unwrap_or(kind);
    let raw = tool.and_then(|tool| tool.get("raw_input").or_else(|| tool.get("rawInput")));
    let command = raw
        .and_then(|raw| raw.get("command"))
        .and_then(Value::as_str)
        .or_else(|| {
            (kind == "execute")
                .then(|| {
                    tool.and_then(|tool| tool.get("title"))
                        .and_then(Value::as_str)
                })
                .flatten()
        })
        .map(str::to_owned);
    let cwd = request
        .get("shell_cwd")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| workspace.map(|path| path.to_string_lossy().into_owned()));
    if kind == "execute" {
        return classify_command(request, raw, cwd, workspace, brain, consent);
    }
    let mut paths = tool
        .and_then(|tool| tool.get("locations"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|location| location.get("path").and_then(Value::as_str))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if paths.is_empty() {
        for field in ["file_path", "path", "notebook_path"] {
            if let Some(path) = raw.and_then(|raw| raw.get(field)).and_then(Value::as_str) {
                paths.push(path.into());
                break;
            }
        }
    }
    let paths = paths
        .into_iter()
        .map(|path| absolute(&path, cwd.as_deref()))
        .collect::<Vec<_>>();
    let roots = workspace
        .into_iter()
        .map(Path::to_path_buf)
        .chain(consent.workspaces.iter().map(PathBuf::from))
        .collect::<Vec<_>>();
    let protected = paths.iter().find(|path| protected_path(path, brain));
    let in_workspaces = !paths.is_empty()
        && paths
            .iter()
            .all(|path| roots.iter().any(|root| path_within(path, root)));
    let guarded = matches!(kind, "edit" | "delete" | "move")
        && paths.iter().any(|path| {
            roots
                .iter()
                .any(|root| path_within(path, root) && guarded_path(path, root))
        });
    let title = tool
        .and_then(|tool| tool.get("title"))
        .and_then(Value::as_str)
        .filter(|title| !title.trim().is_empty());
    let research = kind == "fetch" && public_research(name, raw, title);
    let category = match kind {
        _ if name.starts_with("mcp__mentis__") => "mentis",
        _ if research => "research",
        "read" | "search" | "think" => "read",
        "edit" | "delete" | "move" => "edit",
        "fetch" => "network",
        "execute" => "other",
        _ => "other",
    };
    let mut outside = Vec::new();
    if let Some(path) = protected {
        outside.push(format!(
            "it touches a protected location ({}): credentials are never part of a task",
            path.display()
        ));
    }
    if matches!(kind, "edit" | "delete" | "move") && !in_workspaces {
        outside.push("it works outside the approved workspaces".into());
    }
    if guarded {
        outside
            .push("it changes a guarded file that can run code or change permissions later".into());
    }
    if category == "research" && !consent.research {
        outside.push("web research is not part of this request".into());
    } else if category == "other" {
        outside.push("Mentis does not recognise this operation safely".into());
    } else if !matches!(category, "read" | "mentis" | "research")
        && !consent.categories.iter().any(|allowed| allowed == category)
    {
        outside.push(format!(
            "its kind of operation ({category}) is not permitted for this task"
        ));
    }
    let summary = if name.starts_with("mcp__mentis__") {
        format!(
            "Use its Mentis tool {}",
            name.trim_start_matches("mcp__mentis__")
        )
    } else if category == "research" {
        if name.to_ascii_lowercase().contains("search") {
            format!(
                "Search the web for {}",
                research_words(raw).unwrap_or("the requested sources")
            )
        } else {
            format!(
                "Read the public page {}",
                research_words(raw).unwrap_or("the requested URL")
            )
        }
    } else if let Some(title) = title {
        title.split_whitespace().collect::<Vec<_>>().join(" ")
    } else if paths.is_empty() {
        format!("Use {name}")
    } else {
        format!(
            "{} {}",
            if category == "read" { "Read" } else { "Change" },
            paths[0].display()
        )
    };
    OperationEvidence {
        summary,
        kind: kind.into(),
        category: category.into(),
        tool: name.to_ascii_lowercase(),
        tool_label: name.into(),
        within: outside.is_empty(),
        outside,
        resources: paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
        command,
        cwd,
        parts: vec![category.into()],
    }
}

/// The native operation description boundary, exposed for replay against Python's classifier.
pub fn describe_request(
    request: &Value,
    workspace: Option<&Path>,
    brain: &Path,
    consent: &Consent,
) -> OperationEvidence {
    classify(request, workspace, brain, consent)
}

fn classify_command(
    request: &Value,
    raw: Option<&Value>,
    cwd: Option<String>,
    workspace: Option<&Path>,
    brain: &Path,
    consent: &Consent,
) -> OperationEvidence {
    let command = raw
        .and_then(|raw| raw.get("command"))
        .and_then(Value::as_str)
        .or_else(|| request.pointer("/tool_call/title").and_then(Value::as_str))
        .unwrap_or_default()
        .to_owned();
    let shell = request
        .pointer("/tool_call/_meta/mars~1tool/shell")
        .and_then(Value::as_str)
        .filter(|shell| matches!(*shell, "bash" | "powershell"))
        .unwrap_or("shell");
    classify_command_text(&command, cwd, workspace, brain, consent, shell, 0)
}

fn classify_command_text(
    command: &str,
    cwd: Option<String>,
    workspace: Option<&Path>,
    brain: &Path,
    consent: &Consent,
    shell: &str,
    depth: usize,
) -> OperationEvidence {
    if depth < 2 && looks_like_shell_wrapper(command) {
        let Some((inner, inner_shell)) = unwrap_shell_wrapper(command) else {
            return unreadable_command(command.into(), cwd, shell);
        };
        let mut operation = classify_command_text(
            &inner,
            cwd,
            workspace,
            brain,
            consent,
            inner_shell,
            depth + 1,
        );
        operation.command = Some(command.to_owned());
        return operation;
    }
    let Some(statements) = shell_statements(command, shell == "powershell") else {
        return unreadable_command(command.into(), cwd, shell);
    };
    if statements.len() > 1 {
        let mut operations = Vec::with_capacity(statements.len());
        let mut here = cwd.clone();
        for statement in &statements {
            let Some(statement) = executable_statement(statement) else {
                continue;
            };
            operations.push(classify_command_text(
                &statement,
                here.clone(),
                workspace,
                brain,
                consent,
                shell,
                depth + 2,
            ));
            if let Some(target) = command_directory_change(&statement, here.as_deref()) {
                here = Some(target.to_string_lossy().into_owned());
            }
        }
        let rank = |category: &str| {
            [
                "other",
                "delete",
                "network",
                "install",
                "git-remote",
                "edit",
                "git",
                "run",
                "build",
                "test",
                "research",
                "read",
            ]
            .iter()
            .position(|held| *held == category)
            .unwrap_or(0)
        };
        let main = operations
            .iter()
            .enumerate()
            .min_by_key(|(_, operation)| rank(&operation.category))
            .map(|(at, _)| at)
            .unwrap_or(0);
        let selected = operations[main].clone();
        let mut outside = Vec::new();
        let mut resources = Vec::new();
        let mut parts = Vec::new();
        for operation in &operations {
            parts.extend(operation.parts.iter().cloned());
            for reason in &operation.outside {
                if !outside.contains(reason) {
                    outside.push(reason.clone());
                }
            }
            for resource in &operation.resources {
                if !resources.contains(resource) {
                    resources.push(resource.clone());
                }
            }
        }
        return OperationEvidence {
            summary: selected.summary,
            kind: "execute".into(),
            category: selected.category,
            tool: selected.tool,
            tool_label: selected.tool_label,
            within: outside.is_empty(),
            outside,
            resources,
            command: Some(command.into()),
            cwd,
            parts,
        };
    }
    let command = statements.first().map(String::as_str).unwrap_or(command);
    let Some(words) = simple_command_words(command) else {
        return unreadable_command(command.into(), cwd, shell);
    };
    let mut words = words;
    while words
        .first()
        .is_some_and(|word| is_environment_assignment(word))
    {
        words.remove(0);
    }
    let Some(program) = words.first().map(|word| {
        Path::new(word.trim_matches(['\'', '"']))
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(word)
            .to_ascii_lowercase()
            .trim_end_matches(".exe")
            .to_owned()
    }) else {
        return unknown_command(command.into(), cwd, shell);
    };
    let program = program
        .strip_suffix(".cmd")
        .filter(|program| matches!(*program, "npm" | "npx" | "pnpm" | "yarn"))
        .unwrap_or(&program)
        .to_owned();
    let args = words.iter().skip(1).map(String::as_str).collect::<Vec<_>>();
    let subcommand = words
        .iter()
        .skip(1)
        .find(|word| !word.starts_with('-'))
        .map(|word| word.trim_matches(['\'', '"']).to_ascii_lowercase());
    const READERS: &[&str] = &[
        "ls",
        "dir",
        "cat",
        "head",
        "tail",
        "less",
        "more",
        "wc",
        "grep",
        "egrep",
        "fgrep",
        "rg",
        "ag",
        "find",
        "fd",
        "tree",
        "stat",
        "file",
        "du",
        "df",
        "diff",
        "cmp",
        "sort",
        "uniq",
        "cut",
        "tr",
        "column",
        "comm",
        "jq",
        "yq",
        "sed",
        "awk",
        "basename",
        "dirname",
        "realpath",
        "readlink",
        "pwd",
        "echo",
        "printf",
        "true",
        "false",
        "test",
        "[",
        "which",
        "where",
        "date",
        "env",
        "printenv",
        "whoami",
        "hostname",
        "uname",
        "sleep",
        "nl",
        "od",
        "hexdump",
        "xxd",
        "md5sum",
        "sha1sum",
        "sha256sum",
        "cd",
        "pushd",
        "popd",
        "seq",
        "tac",
        "rev",
        "fold",
        "fmt",
        "paste",
        "join",
        "expand",
        "tee",
        "get-content",
        "gc",
        "get-childitem",
        "gci",
        "get-item",
        "gi",
        "select-string",
        "test-path",
        "get-location",
        "gl",
        "set-location",
        "sl",
        "get-filehash",
    ];
    const TESTERS: &[&str] = &[
        "pytest", "py.test", "tox", "nox", "ruff", "mypy", "pyright", "vitest", "jest", "mocha",
        "flake8", "pylint", "black", "isort", "eslint", "prettier", "tsc", "ctest",
    ];
    const BUILDERS: &[&str] = &[
        "make", "cmake", "ninja", "msbuild", "vite", "esbuild", "webpack", "rollup", "gradle",
        "mvn",
    ];
    const GIT_READ: &[&str] = &[
        "status",
        "log",
        "diff",
        "show",
        "rev-parse",
        "merge-base",
        "ls-files",
        "ls-tree",
        "blame",
        "describe",
        "shortlog",
        "cat-file",
        "grep",
        "reflog",
        "rev-list",
        "for-each-ref",
        "show-ref",
    ];
    const GIT_LOCAL: &[&str] = &[
        "add",
        "commit",
        "checkout",
        "switch",
        "restore",
        "merge",
        "rebase",
        "stash",
        "cherry-pick",
        "revert",
        "mv",
        "rm",
        "apply",
        "branch",
        "tag",
        "reset",
        "clean",
        "worktree",
    ];
    const NETWORK: &[&str] = &[
        "curl",
        "wget",
        "invoke-webrequest",
        "iwr",
        "invoke-restmethod",
        "irm",
        "gh",
        "ssh",
        "scp",
        "sftp",
        "ftp",
        "telnet",
        "nc",
        "ncat",
        "start-bitstransfer",
        "rsync",
    ];
    const WRITERS: &[&str] = &[
        "mkdir",
        "md",
        "touch",
        "cp",
        "copy",
        "mv",
        "move",
        "rm",
        "del",
        "erase",
        "rmdir",
        "rd",
        "ln",
        "chmod",
        "unlink",
        "truncate",
        "patch",
        "set-content",
        "sc",
        "add-content",
        "ac",
        "out-file",
        "new-item",
        "ni",
        "remove-item",
        "ri",
        "copy-item",
        "cpi",
        "move-item",
        "mi",
        "rename-item",
        "rni",
        "clear-content",
        "clc",
        "expand-archive",
        "compress-archive",
    ];
    let mut resources = redirection_paths(&args, cwd.as_deref(), false);
    let redirects_write = !resources.is_empty() || redirect_has_unknown_target(&args);
    let category = command_category(
        &program,
        &args,
        subcommand.as_deref(),
        READERS,
        TESTERS,
        BUILDERS,
        NETWORK,
        WRITERS,
        GIT_READ,
        GIT_LOCAL,
    );
    let Some(mut category) = category else {
        return unknown_command(command.into(), cwd, shell);
    };
    if category == "read" && redirects_write {
        category = "edit";
    }
    if category == "read" && program != "git" {
        for word in read_path_arguments(&program, &args) {
            if let Some(path) = resolve_command_path(word, cwd.as_deref()) {
                let path = path.to_string_lossy().into_owned();
                if !resources.contains(&path) {
                    resources.push(path);
                }
            }
        }
    } else if matches!(category, "edit" | "delete") {
        for word in write_path_arguments(&program, &args) {
            if let Some(path) = resolve_command_path(word, cwd.as_deref()) {
                let path = path.to_string_lossy().into_owned();
                if !resources.contains(&path) {
                    resources.push(path);
                }
            }
        }
    }
    let roots = workspace
        .into_iter()
        .map(Path::to_path_buf)
        .chain(consent.workspaces.iter().map(PathBuf::from))
        .collect::<Vec<_>>();
    let mut outside = Vec::new();
    if let Some(secret) = recursive_search_secret(&program, &args, cwd.as_deref()) {
        outside.push(format!(
            "it searches files that hold secrets without excluding them, such as {}: it touches a protected location, and credentials are never part of a task",
            secret.display()
        ));
    }
    if let Some(protected) = resources
        .iter()
        .map(Path::new)
        .find(|path| protected_path(path, brain))
    {
        outside.push(format!(
            "it touches a protected location ({}): credentials are never part of a task",
            protected.display()
        ));
    }
    if category != "read" {
        match cwd.as_deref().map(Path::new) {
            Some(here) if roots.iter().any(|root| path_within(here, root)) => {}
            Some(here) => outside.push(format!(
                "it works outside the approved workspaces ({})",
                here.display()
            )),
            None => outside.push(
                "where it runs is not reported (start the command by setting an absolute directory)"
                    .into(),
            ),
        }
        if !consent.categories.iter().any(|allowed| allowed == category) {
            outside.push(format!(
                "its kind of operation ({category}) is not permitted for this task"
            ));
        }
        if matches!(category, "edit" | "delete") && resources.is_empty() {
            outside.push(
                "what it writes is held in a variable or not named, so it cannot be checked".into(),
            );
        }
        if let Some(guarded) = resources.iter().map(Path::new).find(|path| {
            roots
                .iter()
                .any(|root| path_within(path, root) && guarded_path(path, root))
        }) {
            outside.push(format!(
                "it changes {}, which can run code or change permissions later",
                guarded.display()
            ));
        }
    }
    let where_words = cwd.as_deref().map_or_else(
        || " in its shell's current directory (not reported)".to_owned(),
        |cwd| format!(" in {cwd}"),
    );
    let summary = match category {
        "read" if resources.is_empty() => format!("Look at files{where_words} ({program})"),
        "read" => format!("Read {} ({program})", resources.join(", ")),
        "test" => format!("Run tests or checks with {program}{where_words}"),
        "build" => format!("Build with {program}{where_words}"),
        "run" => format!("Run {program}{where_words}"),
        "git" => format!("Change the Git repository{where_words} ({program})"),
        "git-remote" => format!("Talk to a Git remote{where_words} (fetch, pull or push)"),
        "network" => format!("Reach the network with {program}"),
        "install" => format!("Install or change packages with {program}{where_words}"),
        "edit" => format!("Write files with {program}{where_words}"),
        "delete" => format!("Delete files with {program}{where_words}"),
        _ => format!("Run {program}{where_words}"),
    };
    OperationEvidence {
        summary,
        kind: "execute".into(),
        category: category.into(),
        tool: format!("{shell}:{program}"),
        tool_label: program,
        within: outside.is_empty(),
        outside,
        resources,
        command: Some(command.into()),
        cwd,
        parts: vec![category.into()],
    }
}

#[allow(clippy::too_many_arguments)]
fn command_category<'a>(
    program: &str,
    args: &[&str],
    subcommand: Option<&str>,
    readers: &[&str],
    testers: &[&str],
    builders: &[&str],
    network: &[&str],
    writers: &[&str],
    git_read: &[&str],
    git_local: &[&str],
) -> Option<&'a str> {
    let lower = args
        .iter()
        .map(|arg| arg.trim_matches(['\'', '"']).to_ascii_lowercase())
        .collect::<Vec<_>>();
    let sub = subcommand.unwrap_or_default();
    if matches!(
        program,
        "bash"
            | "sh"
            | "zsh"
            | "pwsh"
            | "powershell"
            | "cmd"
            | "eval"
            | "exec"
            | "invoke-expression"
            | "iex"
            | "start-process"
            | "saps"
            | "start"
            | "xargs"
            | "sudo"
            | "runas"
            | "nohup"
            | "invoke-command"
            | "icm"
            | "source"
            | "."
    ) {
        return None;
    }
    if program == "git" {
        let mut at = 0;
        while at < lower.len() && lower[at].starts_with('-') {
            if lower[at] == "-c" {
                let key = lower
                    .get(at + 1)
                    .map(|arg| arg.split('=').next().unwrap_or_default())
                    .unwrap_or_default();
                if !matches!(
                    key,
                    "user.name"
                        | "user.email"
                        | "commit.gpgsign"
                        | "core.autocrlf"
                        | "color.ui"
                        | "advice.detachedhead"
                ) {
                    return Some("other");
                }
            }
            at += if matches!(lower[at].as_str(), "-c" | "-C") {
                2
            } else {
                1
            };
        }
        let sub = lower.get(at).map(String::as_str).unwrap_or_default();
        let rest = lower.get(at + 1..).unwrap_or_default();
        if matches!(
            sub,
            "fetch"
                | "pull"
                | "push"
                | "clone"
                | "ls-remote"
                | "lfs"
                | "archive"
                | "send-email"
                | "request-pull"
        ) {
            return Some("git-remote");
        }
        if sub == "remote" {
            return Some(
                if rest.is_empty() || matches!(rest[0].as_str(), "-v" | "show" | "get-url") {
                    "read"
                } else {
                    "git-remote"
                },
            );
        }
        if sub == "submodule" {
            return Some(if rest.first().is_some_and(|arg| arg == "status") {
                "read"
            } else {
                "git-remote"
            });
        }
        if sub == "config" {
            return Some(
                if rest.iter().any(|arg| {
                    matches!(
                        arg.as_str(),
                        "--get" | "--list" | "-l" | "--get-all" | "--show-origin"
                    )
                }) {
                    "read"
                } else {
                    "other"
                },
            );
        }
        if matches!(sub, "branch" | "tag" | "stash" | "worktree")
            && (rest.is_empty()
                || matches!(
                    rest[0].as_str(),
                    "--list"
                        | "-l"
                        | "-a"
                        | "-r"
                        | "-v"
                        | "-vv"
                        | "list"
                        | "show"
                        | "--show-current"
                        | "--contains"
                        | "--merged"
                        | "--no-merged"
                ))
        {
            return Some("read");
        }
        if git_read.contains(&sub) {
            return Some("read");
        }
        if git_local.contains(&sub) {
            let destructive = sub == "reset" && rest.iter().any(|arg| arg == "--hard")
                || sub == "clean"
                || sub == "branch" && rest.iter().any(|arg| arg == "-d")
                || sub == "checkout" && rest.iter().any(|arg| matches!(arg.as_str(), "--" | "."))
                || sub == "restore"
                || sub == "stash"
                    && rest
                        .first()
                        .is_some_and(|arg| matches!(arg.as_str(), "drop" | "clear"))
                || sub == "worktree"
                    && rest.first().is_some_and(|arg| arg == "remove")
                    && rest.iter().any(|arg| arg == "--force");
            return Some(if destructive { "delete" } else { "git" });
        }
        return Some("other");
    }
    if matches!(program, "python" | "python3" | "py") {
        if lower.iter().any(|arg| matches!(arg.as_str(), "-c" | "-")) {
            return Some("other");
        }
        if let Some(at) = lower.iter().position(|arg| arg == "-m") {
            let module = lower
                .get(at + 1)
                .map(|arg| arg.split('.').next().unwrap_or_default())
                .unwrap_or_default();
            return Some(
                if matches!(
                    module,
                    "pytest"
                        | "unittest"
                        | "doctest"
                        | "ruff"
                        | "mypy"
                        | "pyflakes"
                        | "pylint"
                        | "black"
                        | "isort"
                        | "compileall"
                        | "py_compile"
                        | "tox"
                        | "nox"
                        | "coverage"
                ) {
                    "test"
                } else if matches!(module, "pip" | "pipx" | "uv" | "poetry" | "ensurepip") {
                    "install"
                } else if matches!(
                    module,
                    "json" | "tabnanny" | "this" | "site" | "platform" | "sysconfig"
                ) {
                    "read"
                } else if matches!(
                    module,
                    "http" | "venv" | "virtualenv" | "build" | "twine" | "webbrowser"
                ) {
                    "other"
                } else {
                    "run"
                },
            );
        }
        if lower
            .iter()
            .any(|arg| matches!(arg.as_str(), "--version" | "-v"))
        {
            return Some("read");
        }
        return Some(if lower.iter().any(|arg| !arg.starts_with('-')) {
            "run"
        } else {
            "other"
        });
    }
    if matches!(program, "node" | "deno" | "bun") {
        if lower
            .iter()
            .any(|arg| matches!(arg.as_str(), "-e" | "-p" | "--eval" | "--print"))
        {
            return Some("other");
        }
        if lower.iter().any(|arg| arg == "--test") {
            return Some("test");
        }
        if lower
            .first()
            .is_some_and(|arg| matches!(arg.as_str(), "--version" | "-v"))
        {
            return Some("read");
        }
        return Some(if lower.iter().any(|arg| !arg.starts_with('-')) {
            "run"
        } else {
            "other"
        });
    }
    if matches!(program, "npm" | "pnpm" | "yarn" | "npx") {
        if program == "npx" {
            let tool = sub.split('@').next().unwrap_or_default();
            return Some(if testers.contains(&tool) {
                "test"
            } else if builders.contains(&tool) {
                "build"
            } else {
                "other"
            });
        }
        if matches!(sub, "test" | "t" | "tst") {
            return Some("test");
        }
        if matches!(sub, "run" | "run-script") {
            let script = lower
                .iter()
                .skip_while(|arg| arg.as_str() != sub)
                .skip(1)
                .find(|arg| !arg.starts_with('-'))
                .map(String::as_str)
                .unwrap_or_default();
            return Some(if script.starts_with("build") {
                "build"
            } else {
                "test"
            });
        }
        if matches!(
            sub,
            "ls" | "list" | "outdated" | "view" | "why" | "explain" | "--version" | "-v"
        ) {
            return Some("read");
        }
        if sub == "config" {
            return Some("other");
        }
        if matches!(
            sub,
            "install"
                | "i"
                | "ci"
                | "add"
                | "update"
                | "upgrade"
                | "remove"
                | "uninstall"
                | "rm"
                | "dedupe"
                | "audit"
                | "link"
        ) {
            return Some("install");
        }
        if matches!(sub, "exec" | "x" | "dlx" | "publish" | "login" | "adduser") {
            return Some("other");
        }
        return Some("build");
    }
    if matches!(
        program,
        "pip"
            | "pip3"
            | "uv"
            | "poetry"
            | "pipx"
            | "conda"
            | "choco"
            | "winget"
            | "scoop"
            | "apt"
            | "apt-get"
            | "brew"
            | "cargo-install"
    ) {
        return Some(if matches!(sub, "list" | "show" | "freeze" | "--version") {
            "read"
        } else {
            "install"
        });
    }
    if matches!(program, "cargo" | "go" | "dotnet") {
        return Some(
            if matches!(sub, "test" | "check" | "vet" | "clippy" | "fmt") {
                "test"
            } else if matches!(sub, "build" | "run") {
                "build"
            } else if matches!(sub, "install" | "get" | "add" | "restore") {
                "install"
            } else {
                "other"
            },
        );
    }
    if testers.contains(&program) {
        return Some("test");
    }
    if builders.contains(&program) {
        return Some("build");
    }
    if network.contains(&program) {
        return Some("network");
    }
    if writers.contains(&program) {
        let recursive = lower.iter().any(|arg| {
            matches!(
                arg.as_str(),
                "-r" | "-rf" | "-fr" | "-recurse" | "/s" | "-force" | "--recursive"
            ) || arg.starts_with("-r")
        });
        let deleting = matches!(
            program,
            "rm" | "del" | "erase" | "rmdir" | "rd" | "remove-item" | "ri"
        );
        return Some(if deleting && recursive {
            "delete"
        } else {
            "edit"
        });
    }
    if readers.contains(&program) {
        if program == "sed"
            && lower
                .iter()
                .any(|arg| arg == "-i" || arg.starts_with("-i") || arg == "--in-place")
        {
            return Some("edit");
        }
        if program == "find"
            && lower.iter().any(|arg| {
                matches!(
                    arg.as_str(),
                    "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir" | "-fprint" | "-fls"
                )
            })
        {
            return Some("other");
        }
        if program == "tee" {
            return Some("edit");
        }
        return Some("read");
    }
    None
}

fn is_environment_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name.chars().enumerate().all(|(at, ch)| {
            ch == '_' || ch.is_ascii_alphanumeric() && (at > 0 || ch.is_ascii_alphabetic())
        })
}

fn resolve_command_path(word: &str, cwd: Option<&str>) -> Option<PathBuf> {
    let word = word.trim_matches(['\'', '"']);
    if word.is_empty()
        || word.contains(['$', '`'])
        || word.contains('%')
        || matches!(
            word.to_ascii_lowercase().as_str(),
            "/dev/null" | "nul" | "$null" | "&1" | "&2"
        )
    {
        return None;
    }
    Some(absolute(word, cwd))
}

fn redirection_paths(args: &[&str], cwd: Option<&str>, reads: bool) -> Vec<String> {
    let mut paths = Vec::new();
    let mut at = 0;
    while at < args.len() {
        let operator = args[at];
        if (reads && operator == "<") || (!reads && matches!(operator, ">" | ">>" | "2>")) {
            if let Some(path) = args
                .get(at + 1)
                .and_then(|word| resolve_command_path(word, cwd))
            {
                paths.push(path.to_string_lossy().into_owned());
            }
            at += 2;
        } else {
            at += 1;
        }
    }
    paths
}

fn redirect_has_unknown_target(args: &[&str]) -> bool {
    args.iter().enumerate().any(|(at, arg)| {
        matches!(*arg, ">" | ">>" | "2>")
            && args
                .get(at + 1)
                .is_none_or(|target| resolve_command_path(target, None).is_none())
    })
}

fn read_path_arguments<'a>(program: &str, args: &'a [&str]) -> Vec<&'a str> {
    let positional = args
        .iter()
        .copied()
        .filter(|arg| !arg.starts_with('-') && !matches!(*arg, ">" | ">>" | "2>" | "<" | "2>&1"))
        .collect::<Vec<_>>();
    if matches!(
        program,
        "grep" | "egrep" | "fgrep" | "rg" | "ag" | "sed" | "awk" | "select-string" | "sls"
    ) {
        positional.into_iter().skip(1).collect()
    } else {
        positional
    }
}

fn write_path_arguments<'a>(program: &str, args: &'a [&str]) -> Vec<&'a str> {
    if matches!(
        program,
        "mkdir"
            | "md"
            | "touch"
            | "cp"
            | "copy"
            | "mv"
            | "move"
            | "rm"
            | "del"
            | "erase"
            | "rmdir"
            | "rd"
            | "ln"
            | "chmod"
            | "unlink"
            | "truncate"
            | "patch"
            | "tee"
    ) {
        return args
            .iter()
            .copied()
            .filter(|arg| {
                !arg.starts_with('-') && !matches!(*arg, ">" | ">>" | "2>" | "<" | "2>&1")
            })
            .collect();
    }
    let mut targets = Vec::new();
    let mut at = 0;
    while at < args.len() {
        let name = args[at].trim_start_matches('-').to_ascii_lowercase();
        if args[at].starts_with('-')
            && matches!(
                name.as_str(),
                "path"
                    | "literalpath"
                    | "filepath"
                    | "destination"
                    | "newname"
                    | "target"
                    | "destinationpath"
                    | "lp"
                    | "pspath"
            )
        {
            if let Some(target) = args.get(at + 1) {
                targets.push(*target);
            }
            at += 2;
        } else if !args[at].starts_with('-') && targets.is_empty() {
            targets.push(args[at]);
            at += 1;
        } else {
            at += 1;
        }
    }
    targets
}

fn command_directory_change(command: &str, cwd: Option<&str>) -> Option<PathBuf> {
    let words = simple_command_words(command)?;
    let program = words
        .first()?
        .trim_matches(['\'', '"'])
        .to_ascii_lowercase();
    if !matches!(
        program.as_str(),
        "cd" | "pushd" | "set-location" | "sl" | "push-location" | "chdir"
    ) {
        return None;
    }
    words
        .iter()
        .skip(1)
        .find(|word| !word.starts_with('-'))
        .and_then(|word| resolve_command_path(word, cwd))
}

fn recursive_search_secret(program: &str, args: &[&str], cwd: Option<&str>) -> Option<PathBuf> {
    let recursive = program == "rg"
        || matches!(program, "grep" | "egrep" | "fgrep")
            && args.iter().any(|arg| {
                matches!(
                    arg.trim_matches(['\'', '"']).to_ascii_lowercase().as_str(),
                    "-r" | "-R" | "--recursive" | "--dereference-recursive"
                ) || arg.starts_with("-r")
                    || arg.starts_with("-R")
            });
    if !recursive {
        return None;
    }
    let mut targets = args
        .iter()
        .copied()
        .filter(|arg| !arg.starts_with('-'))
        .skip(1)
        .filter_map(|arg| resolve_command_path(arg, cwd))
        .filter(|path| path.is_dir())
        .collect::<Vec<_>>();
    if targets.is_empty() {
        targets.extend(cwd.map(PathBuf::from));
    }
    let include_hidden = program != "rg"
        || args.iter().any(|arg| {
            matches!(
                arg.trim_matches(['\'', '"']),
                "--hidden" | "-." | "-uu" | "-uuu"
            )
        });
    let mut seen = 0usize;
    for target in targets {
        if let Some(found) = secret_beneath(&target, args, include_hidden, &mut seen) {
            return Some(found);
        }
        if seen >= 20_000 {
            break;
        }
    }
    None
}

fn secret_beneath(
    root: &Path,
    args: &[&str],
    include_hidden: bool,
    seen: &mut usize,
) -> Option<PathBuf> {
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        *seen += 1;
        if *seen >= 20_000 {
            return None;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if matches!(
                name.to_ascii_lowercase().as_str(),
                "node_modules"
                    | ".venv"
                    | "venv"
                    | "site-packages"
                    | ".git"
                    | "__pycache__"
                    | ".tox"
                    | ".mypy_cache"
            ) || search_name_excluded(&name, args, true)
            {
                continue;
            }
            if let Some(found) = secret_beneath(&path, args, include_hidden, seen) {
                return Some(found);
            }
        } else if secret_path(&path)
            && (include_hidden || !name.starts_with('.'))
            && !search_name_excluded(&name, args, false)
        {
            return Some(path);
        }
    }
    None
}

fn search_name_excluded(name: &str, args: &[&str], directory: bool) -> bool {
    let mut excluded = false;
    let mut has_include = false;
    let mut at = 0;
    while at < args.len() {
        let raw = args[at].trim_matches(['\'', '"']);
        let (kind, value, consumed) = if let Some(value) = raw.strip_prefix("--exclude=") {
            ("exclude", value, 1)
        } else if let Some(value) = raw.strip_prefix("--include=") {
            ("include", value, 1)
        } else if let Some(value) = raw.strip_prefix("--exclude-dir=") {
            ("exclude-dir", value, 1)
        } else if matches!(raw, "--exclude" | "--include" | "--exclude-dir") {
            (
                raw.trim_start_matches('-'),
                args.get(at + 1)
                    .map(|arg| arg.trim_matches(['\'', '"']))
                    .unwrap_or_default(),
                2,
            )
        } else if matches!(raw, "-g" | "--glob" | "--iglob") {
            let value = args
                .get(at + 1)
                .map(|arg| arg.trim_matches(['\'', '"']))
                .unwrap_or_default();
            (
                if value.starts_with('!') {
                    "exclude"
                } else {
                    "include"
                },
                value.trim_start_matches('!'),
                2,
            )
        } else {
            at += 1;
            continue;
        };
        let applies = glob_name_matches(name, value);
        if kind == "include" {
            has_include = true;
            if applies {
                excluded = false;
            }
        } else if applies && (kind != "exclude-dir" || directory) {
            excluded = true;
        }
        at += consumed;
    }
    excluded
        || has_include
            && !args.iter().any(|arg| {
                let raw = arg.trim_matches(['\'', '"']).trim_start_matches('!');
                raw.contains('*') && glob_name_matches(name, raw)
            })
}

fn glob_name_matches(name: &str, pattern: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let pattern = pattern.to_ascii_lowercase();
    if pattern == "*" {
        true
    } else if let Some((prefix, suffix)) = pattern.split_once('*') {
        name.starts_with(prefix) && name.ends_with(suffix)
    } else {
        name == pattern || name.ends_with(&format!("/{pattern}"))
    }
}

fn executable_statement(statement: &str) -> Option<String> {
    let trimmed = statement.trim();
    if trimmed.is_empty()
        || matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "do" | "done" | "then" | "else" | "elif" | "fi" | "esac"
        )
        || trimmed.to_ascii_lowercase().starts_with("for ")
            && trimmed.to_ascii_lowercase().contains(" in ")
    {
        return None;
    }
    for keyword in ["do ", "then ", "else ", "elif ", "! ", "time "] {
        if trimmed
            .get(..keyword.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(keyword))
        {
            return Some(trimmed[keyword.len()..].trim().to_owned());
        }
    }
    Some(trimmed.to_owned())
}

fn unknown_command(command: String, cwd: Option<String>, shell: &str) -> OperationEvidence {
    OperationEvidence {
        summary: format!("Run a {shell} command Mentis cannot read safely"),
        kind: "execute".into(),
        category: "other".into(),
        tool: shell.into(),
        tool_label: shell.into(),
        within: false,
        outside: vec![
            "it uses shell syntax whose meaning is not reported or cannot be read safely".into(),
        ],
        resources: Vec::new(),
        command: Some(command),
        cwd,
        parts: vec!["other".into()],
    }
}

fn unreadable_command(command: String, cwd: Option<String>, shell: &str) -> OperationEvidence {
    let mut operation = unknown_command(command, cwd, shell);
    operation.parts.clear();
    operation
}

fn unwrap_shell_wrapper(command: &str) -> Option<(String, &'static str)> {
    let words = simple_command_words(command)?;
    let raw_program = words.first()?.trim_matches(['\'', '"']);
    if !wrapper_program_allowed(raw_program) {
        return None;
    }
    let program = Some(raw_program).and_then(|word| {
        Path::new(word)
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.trim_end_matches(".exe").to_ascii_lowercase())
    })?;
    let (shell, quiet, script): (&str, &[&str], &[&str]) = match program.as_str() {
        "powershell" | "pwsh" => (
            "powershell",
            &["-noprofile", "-nop", "-nologo", "-noninteractive", "-noni"],
            &["-command", "-c"],
        ),
        "bash" | "sh" => (
            "bash",
            &["-l", "--login", "--noprofile", "--norc"],
            &["-c", "-lc"],
        ),
        "cmd" => ("cmd", &["/d"], &["/c"]),
        _ => return None,
    };
    let mut at = 1;
    while words
        .get(at)
        .is_some_and(|word| quiet.contains(&word.to_ascii_lowercase().as_str()))
    {
        at += 1;
    }
    let flag = words.get(at)?.to_ascii_lowercase();
    if !script.contains(&flag.as_str()) {
        return None;
    }
    let rest = words.get(at + 1..)?;
    if rest.is_empty() {
        return None;
    }
    if shell == "cmd" {
        // CMD searches the working directory for .bat/.cmd programs before PATH, so even a
        // familiar bare program may be workspace-authored. Python's oracle refuses to unwrap it.
        return None;
    }
    (rest.len() == 1 && !rest[0].trim().is_empty()).then(|| (rest[0].clone(), shell))
}

fn looks_like_shell_wrapper(command: &str) -> bool {
    let words = simple_command_words(command).unwrap_or_else(|| {
        command
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    });
    let head = words
        .first()
        .map(String::as_str)
        .unwrap_or_default()
        .trim_matches(['\'', '"']);
    let name = Path::new(head)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(head)
        .trim_end_matches(".exe")
        .to_ascii_lowercase();
    matches!(name.as_str(), "powershell" | "pwsh" | "bash" | "sh" | "cmd")
}

fn wrapper_program_allowed(program: &str) -> bool {
    let normalized = program.replace('\\', "/").to_ascii_lowercase();
    if !normalized.contains('/') {
        return true;
    }
    normalized.starts_with("c:/windows/system32/")
        || normalized.starts_with("c:/windows/syswow64/")
        || normalized.starts_with("c:/program files/")
        || normalized.starts_with("c:/program files (x86)/")
        || normalized.starts_with("/usr/bin/")
        || normalized.starts_with("/bin/")
        || normalized.starts_with("/mingw64/bin/")
}

/// Python's bounded shell token boundary, reduced to the raw simple statements needed by the
/// native operation classifier. Quotes are retained in their statement; substitutions and
/// here/process documents are unreadable, exactly as the oracle treats them.
fn shell_statements(command: &str, powershell: bool) -> Option<Vec<String>> {
    let bytes = command.as_bytes();
    let mut statements = Vec::new();
    let mut start = 0usize;
    let mut at = 0usize;
    let mut quote = None;
    while at < bytes.len() {
        let byte = bytes[at];
        if let Some(held) = quote {
            if byte == held {
                quote = None;
            } else if held == b'"' && byte == b'\\' && at + 1 < bytes.len() {
                at += 1;
            } else if held == b'"'
                && (bytes[at..].starts_with(b"$(") || byte == b'`' && !powershell)
            {
                return None;
            }
            at += 1;
            continue;
        }
        if matches!(byte, b'\'' | b'"') {
            quote = Some(byte);
            at += 1;
            continue;
        }
        if bytes[at..].starts_with(b"$(")
            || bytes[at..].starts_with(b"<(")
            || bytes[at..].starts_with(b">(")
            || bytes[at..].starts_with(b"<<")
            || byte == b'`' && !powershell
        {
            return None;
        }
        if byte == b'\\' && !powershell && at + 1 < bytes.len() && bytes[at + 1] != b'\n' {
            at += 2;
            continue;
        }
        let two = bytes.get(at..at + 2);
        let separator = matches!(two, Some(b"&&" | b"||"))
            || matches!(byte, b';' | b'|' | b'&' | b'\n' | b'{' | b'}' | b'(' | b')');
        if separator {
            let statement = command[start..at].trim();
            if !statement.is_empty() {
                statements.push(statement.to_owned());
            }
            at += if matches!(two, Some(b"&&" | b"||")) {
                2
            } else {
                1
            };
            start = at;
            continue;
        }
        at += 1;
    }
    if quote.is_some() {
        return None;
    }
    let statement = command[start..].trim();
    if !statement.is_empty() {
        statements.push(statement.to_owned());
    }
    Some(statements)
}

fn simple_command_words(command: &str) -> Option<Vec<String>> {
    if command.is_empty()
        || ["$(", "`", "<<", "<(", ">("]
            .iter()
            .any(|syntax| command.contains(syntax))
    {
        return None;
    }
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let characters = command.chars().collect::<Vec<_>>();
    let mut at = 0;
    while at < characters.len() {
        let character = characters[at];
        match (quote, character) {
            (Some(held), current) if current == held => quote = None,
            (Some(_), current) => word.push(current),
            (None, '\'' | '"') => quote = Some(character),
            (None, '>' | '<') => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                let mut operator = character.to_string();
                if character == '>' && characters.get(at + 1) == Some(&'>') {
                    operator.push('>');
                    at += 1;
                }
                words.push(operator);
            }
            (None, current) if current.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            (None, current) => word.push(current),
        }
        at += 1;
    }
    if quote.is_some() {
        return None;
    }
    if !word.is_empty() {
        words.push(word);
    }
    Some(words)
}

fn live_verdict(
    request: &Value,
    operation: &OperationEvidence,
    consent: &Consent,
    standing_edit: bool,
) -> Verdict {
    if option(request, "allow_once").is_some()
        && (operation.category == "mentis"
            || operation.category == "read"
                && !operation
                    .outside
                    .iter()
                    .any(|why| why.contains("protected location"))
            || standing_edit && operation.kind == "edit" && operation.within)
    {
        return Verdict::Allow;
    }
    if option(request, "allow_once").is_some()
        && operation.category == "research"
        && consent.research
    {
        return Verdict::Allow;
    }
    if option(request, "allow_once").is_some() && consent.mode == ALL {
        return Verdict::Allow;
    }
    if option(request, "allow_once").is_some()
        && operation.within
        && ((matches!(consent.mode.as_str(), TASK | DENY)
            && operation
                .parts
                .iter()
                .all(|part| consent.categories.iter().any(|category| category == part)))
            || consent.tools.iter().any(|tool| tool == &operation.tool))
    {
        return Verdict::Allow;
    }
    if consent.mode == DENY {
        Verdict::Deny
    } else {
        Verdict::Ask
    }
}

fn authority(
    operation: &OperationEvidence,
    consent: &Consent,
    standing_edit: bool,
) -> &'static str {
    if operation.category == "mentis"
        || operation.category == "read"
            && !operation
                .outside
                .iter()
                .any(|why| why.contains("protected location"))
        || standing_edit && operation.kind == "edit" && operation.within
    {
        "grant"
    } else if operation.category == "research" && consent.research {
        "research"
    } else if consent.mode == ALL {
        "all"
    } else if consent.tools.iter().any(|tool| tool == &operation.tool) {
        "tool"
    } else {
        "task"
    }
}

fn research_words(raw: Option<&Value>) -> Option<&str> {
    raw.and_then(|raw| {
        ["query", "url"]
            .into_iter()
            .find_map(|name| raw.get(name).and_then(Value::as_str))
    })
}

fn public_research(name: &str, raw: Option<&Value>, title: Option<&str>) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.contains("websearch") || lower.contains("web_search") {
        return raw
            .and_then(|raw| raw.get("query"))
            .and_then(Value::as_str)
            .is_some_and(|query| !query.trim().is_empty());
    }
    if !(lower.contains("webfetch") || lower.contains("web_fetch")) {
        return false;
    }
    let Some(url) = raw
        .and_then(|raw| raw.get("url"))
        .and_then(Value::as_str)
        .or(title)
    else {
        return false;
    };
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    !host.is_empty()
        && host.contains('.')
        && host != "localhost"
        && !host.ends_with(".local")
        && !host.starts_with("127.")
        && !host.starts_with("10.")
        && !host.starts_with("192.168.")
        && !(host.starts_with("172.")
            && host
                .split('.')
                .nth(1)
                .and_then(|part| part.parse::<u8>().ok())
                .is_some_and(|part| (16..=31).contains(&part)))
}

fn absolute(path: &str, cwd: Option<&str>) -> PathBuf {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        path
    } else {
        cwd.map(PathBuf::from).unwrap_or_default().join(path)
    }
}

fn path_within(path: &Path, root: &Path) -> bool {
    let path = clean_components(path);
    let root = clean_components(root);
    if cfg!(windows) {
        path.to_string_lossy()
            .to_ascii_lowercase()
            .starts_with(&format!(
                "{}{}",
                root.to_string_lossy().to_ascii_lowercase(),
                std::path::MAIN_SEPARATOR
            ))
            || path
                .to_string_lossy()
                .eq_ignore_ascii_case(&root.to_string_lossy())
    } else {
        path.starts_with(root)
    }
}

fn clean_components(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            component => out.push(component.as_os_str()),
        }
    }
    out
}

fn guarded_path(path: &Path, root: &Path) -> bool {
    path.strip_prefix(root)
        .ok()
        .into_iter()
        .flat_map(Path::components)
        .any(|part| {
            matches!(
                part.as_os_str()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .as_str(),
                ".git"
                    | ".claude"
                    | ".codex"
                    | ".gemini"
                    | ".kimi"
                    | ".agents"
                    | ".vscode"
                    | ".idea"
                    | ".mcp.json"
                    | ".gitmodules"
                    | ".gitattributes"
                    | ".husky"
                    | ".github"
            )
        })
}

fn secret_path(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    name == ".env"
        || name.starts_with(".env.")
        || name == "auth.json"
        || name == "credentials"
        || name.starts_with("credentials.")
        || matches!(
            name.as_str(),
            "id_rsa" | "id_ed25519" | "id_ecdsa" | "id_dsa"
        )
        || [".pem", ".pfx", ".key"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

fn protected_path(path: &Path, brain: &Path) -> bool {
    if secret_path(path) || path_within(path, brain) {
        return true;
    }
    let protected_component = path.components().any(|component| {
        matches!(
            component
                .as_os_str()
                .to_string_lossy()
                .to_ascii_lowercase()
                .as_str(),
            ".ssh"
                | ".codex"
                | ".claude"
                | ".gemini"
                | ".kimi"
                | ".aws"
                | ".azure"
                | ".gnupg"
                | ".docker"
                | ".kube"
                | ".mentis-ambient-backup"
                | ".git-credentials"
                | ".npmrc"
                | ".pypirc"
                | ".netrc"
                | "_netrc"
        )
    });
    if protected_component {
        return true;
    }
    for variable in ["MARS_DATA_DIR", "LOCALAPPDATA"] {
        let Some(root) = std::env::var_os(variable).map(PathBuf::from) else {
            continue;
        };
        if variable == "LOCALAPPDATA" {
            if path_within(path, &root.join("Mentis")) || path_within(path, &root.join("mars")) {
                return true;
            }
        } else if path_within(path, &root) {
            return true;
        }
    }
    std::env::var_os("MENTIS_PROTECTED_PATHS")
        .is_some_and(|roots| std::env::split_paths(&roots).any(|root| path_within(path, &root)))
}

fn case_pattern(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 4);
    for character in value.chars() {
        if character.is_ascii_alphabetic() {
            out.push('[');
            out.push(character.to_ascii_lowercase());
            out.push(character.to_ascii_uppercase());
            out.push(']');
        } else {
            out.push(character);
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny,
    Ask,
}

/// The record-independent part of Python `permissions.decide`. The complete classifier will feed
/// this exact boundary with real-path/protected-path facts; unknown or malformed calls are `Ask`
/// (or `Deny` under never-wait consent), never allowed.
pub fn decide(consent: &Consent, request: &Value) -> Verdict {
    let tool = request.get("tool_call").and_then(Value::as_object);
    let name = tool.and_then(tool_name);
    if name.is_some_and(|name| name.starts_with("mcp__mentis__")) {
        return Verdict::Allow;
    }
    if consent.mode == ALL {
        return Verdict::Allow;
    }
    if consent.mode == DENY {
        return Verdict::Deny;
    }
    Verdict::Ask
}

fn tool_name(tool: &serde_json::Map<String, Value>) -> Option<&str> {
    for meta in [tool.get("field_meta"), tool.get("_meta")] {
        if let Some(name) = meta
            .and_then(Value::as_object)
            .and_then(|meta| meta.get("mars/tool"))
            .and_then(Value::as_object)
            .and_then(|tool| tool.get("name"))
            .and_then(Value::as_str)
        {
            return Some(name);
        }
    }
    tool.get("name").and_then(Value::as_str).or_else(|| {
        tool.get("claudeCode")
            .and_then(Value::as_object)
            .and_then(|claude| claude.get("toolName"))
            .and_then(Value::as_str)
    })
}

fn option(request: &Value, kind: &str) -> Option<String> {
    request
        .get("options")
        .and_then(Value::as_array)?
        .iter()
        .find(|option| option.get("kind").and_then(Value::as_str) == Some(kind))?
        .get("optionId")
        .or_else(|| {
            request
                .get("options")
                .and_then(Value::as_array)
                .and_then(|options| {
                    options.iter().find(|candidate| {
                        candidate.get("kind").and_then(Value::as_str) == Some(kind)
                    })
                })
                .and_then(|candidate| candidate.get("option_id"))
        })
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Turn a policy verdict into the ACP answer used by native transport. `Ask` is fail-closed until
/// a durable owner-question implementation supplies an answer; production must never replace it
/// with a default runtime choice.
pub fn answer(consent: &Consent, request: &Value) -> PermissionDecision {
    match decide(consent, request) {
        Verdict::Allow => {
            match option(request, "allow_once").or_else(|| option(request, "allow_always")) {
                Some(id) => PermissionDecision {
                    result: json!({"outcome": {"outcome": "selected", "optionId": id}}),
                    reason: "allowed by native Mentis permission policy".into(),
                },
                None => refused("the runtime offered no allow answer"),
            }
        }
        Verdict::Deny => refused("refused by the owner's never-wait consent"),
        Verdict::Ask => refused("owner permission is required and no durable answer is available"),
    }
}

fn refused(reason: &str) -> PermissionDecision {
    PermissionDecision {
        result: json!({"outcome": {"outcome": "cancelled"}}),
        reason: reason.into(),
    }
}

const SECRET_NAMES: [&str; 7] = [
    "KEY",
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "PWD",
    "CREDENTIAL",
];

/// Python `mentis.redaction.redact_flag`, kept local to the native permission boundary. It is
/// intentionally conservative: only values behind credential-shaped syntax or well-known token
/// prefixes are replaced, while ordinary prose remains byte-identical.
pub(super) fn redact(text: &str) -> (String, bool) {
    if text.is_empty() {
        return (String::new(), false);
    }
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();
    let mut spans = Vec::new();

    // Environment assignments. Ordinary shell variable names are uppercase; PowerShell's
    // `$env:` form is case-insensitive.
    for (equal, _) in text.match_indices('=') {
        let mut name_end = equal;
        while name_end > 0 && bytes[name_end - 1].is_ascii_whitespace() {
            name_end -= 1;
        }
        let mut name_start = name_end;
        while name_start > 0
            && (bytes[name_start - 1].is_ascii_alphanumeric() || bytes[name_start - 1] == b'_')
        {
            name_start -= 1;
        }
        let name = &text[name_start..name_end];
        let env = name_start >= 5 && text[name_start - 5..name_start].eq_ignore_ascii_case("$env:");
        let eligible = !name.is_empty()
            && (env
                || name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
            && SECRET_NAMES
                .iter()
                .any(|word| name.to_ascii_uppercase().contains(word));
        if eligible && let Some(span) = value_span(text, equal + 1, env) {
            spans.push(span);
        }
    }

    // Header and password flag values.
    for marker in ["-h ", "--header "] {
        for start in indices(&lower, marker) {
            let tail = &text[start + marker.len()..];
            let Some(colon) = tail.find(':') else {
                continue;
            };
            let header = tail[..colon]
                .trim_matches(['\'', '"', ' '])
                .to_ascii_lowercase();
            if ["authorization", "api-key", "apikey", "token", "secret"]
                .iter()
                .any(|kind| header.ends_with(kind))
            {
                let mut at = start + marker.len() + colon + 1;
                at = skip_ascii_space(text, at);
                for scheme in ["bearer ", "token ", "basic "] {
                    if lower[at..].starts_with(scheme) {
                        at += scheme.len();
                        break;
                    }
                }
                if let Some(span) = bare_span(text, at, b" \t\r\n'\"") {
                    spans.push(span);
                }
            }
        }
    }
    for start in indices(&lower, "bearer ") {
        if let Some(span) = bare_span(text, start + 7, b" \t\r\n'\"")
            && span.1 - span.0 >= 8
        {
            spans.push(span);
        }
    }
    for marker in ["--password="] {
        for start in indices(&lower, marker) {
            if let Some(span) = value_span(text, start + marker.len(), false) {
                spans.push(span);
            }
        }
    }
    for start in indices(&lower, "convertto-securestring ") {
        let mut at = start + "convertto-securestring ".len();
        if lower[at..].starts_with("-string ") {
            at += 8;
        }
        if let Some(span) = value_span(text, at, true) {
            spans.push(span);
        }
    }

    // URL userinfo and curl-style `-u user:password`.
    for scheme in ["://", "-u ", "--user "] {
        for start in indices(&lower, scheme) {
            let at = start + scheme.len();
            let Some(colon) = text[at..].find(':').map(|n| at + n) else {
                continue;
            };
            let stops: &[u8] = if scheme == "://" {
                b"@ \t\r\n/'\""
            } else {
                b" \t\r\n'\""
            };
            if let Some(span) = bare_span(text, colon + 1, stops)
                && (scheme != "://" || bytes.get(span.1) == Some(&b'@'))
            {
                spans.push(span);
            }
        }
    }

    // mysql's attached `-pPASSWORD` form.
    for command in ["mysql ", "mysqldump ", "mysqladmin "] {
        for start in indices(&lower, command) {
            let tail_at = start + command.len();
            let tail_end = text[tail_at..]
                .find(['\n', ';', '|', '&'])
                .map_or(text.len(), |n| tail_at + n);
            if let Some(relative) = lower[tail_at..tail_end].find(" -p") {
                let at = tail_at + relative + 3;
                if let Some(span) = bare_span(text, at, b" \t\r\n'\"") {
                    spans.push(span);
                }
            }
        }
    }

    // High-confidence token shapes. Prefix and minimum lengths mirror Python; JWTs are recognized
    // by their three URL-safe components.
    for (start, token) in words(text) {
        let len = token.len();
        let known = (["ghp_", "gho_", "ghs_", "ghu_", "ghr_"]
            .iter()
            .any(|p| token.starts_with(p) && len >= p.len() + 16))
            || (token.starts_with("github_pat_") && len >= 31)
            || (token.starts_with("glpat-") && len >= 22)
            || (token.starts_with("sk-ant-") && len >= 23)
            || (token.starts_with("sk-") && len >= 23)
            || (["xoxb-", "xoxp-", "xoxa-", "xoxs-"]
                .iter()
                .any(|p| token.starts_with(p) && len >= p.len() + 10))
            || (token.starts_with("AKIA") && len == 20)
            || (token.starts_with("npm_") && len >= 24)
            || jwt(token);
        if known {
            spans.push((start, start + len));
        }
    }

    if spans.is_empty() {
        return (text.to_owned(), false);
    }
    spans.sort_unstable();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end) in spans {
        let start = start.max(at);
        if start >= end {
            continue;
        }
        out.push_str(&text[at..start]);
        out.push_str("***");
        at = end;
    }
    out.push_str(&text[at..]);
    (out, true)
}

fn indices<'a>(text: &'a str, needle: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(needle).map(|(at, _)| at)
}

fn skip_ascii_space(text: &str, mut at: usize) -> usize {
    while text.as_bytes().get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    }
    at
}

fn value_span(text: &str, at: usize, spaces: bool) -> Option<(usize, usize)> {
    let at = if spaces {
        skip_ascii_space(text, at)
    } else {
        at
    };
    match text.as_bytes().get(at).copied()? {
        quote @ (b'\'' | b'"') => {
            let end = text.as_bytes()[at + 1..].iter().position(|b| *b == quote)? + at + 1;
            (end > at + 1).then_some((at + 1, end))
        }
        _ => bare_span(text, at, b" \t\r\n'\";&|)"),
    }
}

fn bare_span(text: &str, at: usize, stops: &[u8]) -> Option<(usize, usize)> {
    let end = text.as_bytes()[at..]
        .iter()
        .position(|b| stops.contains(b))
        .map_or(text.len(), |n| at + n);
    (end > at).then_some((at, end))
}

fn words(text: &str) -> Vec<(usize, &str)> {
    let allowed = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.');
    let mut out = Vec::new();
    let mut at = 0;
    while at < text.len() {
        while at < text.len() && !allowed(text.as_bytes()[at]) {
            at += 1;
        }
        let start = at;
        while at < text.len() && allowed(text.as_bytes()[at]) {
            at += 1;
        }
        if at > start {
            out.push((start, &text[start..at]));
        }
    }
    out
}

fn jwt(token: &str) -> bool {
    let mut parts = token.split('.');
    let (Some(a), Some(b), Some(c), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    a.starts_with("eyJ") && a.len() >= 11 && b.len() >= 8 && !c.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(name: &str) -> Value {
        json!({
            "tool_call": {"_meta": {"mars/tool": {"name": name}}},
            "options": [
                {"optionId": "yes", "kind": "allow_once"},
                {"optionId": "no", "kind": "reject_once"}
            ]
        })
    }

    #[test]
    fn compiled_rules_match_the_only_two_production_classes() {
        let ask = compile_runtime_rules(&Consent::ask());
        assert_eq!(ask.allow, ["mcp__mentis__*"]);
        assert!(ask.deny.contains(&"Bash".into()));
        assert!(ask.refuse.iter().any(|rule| rule.contains("[eE][nN][vV]")));

        let mut all = Consent::ask();
        all.mode = ALL.into();
        let all = compile_runtime_rules(&all);
        assert!(all.allow.contains(&"Bash".into()));
        assert!(all.deny.is_empty());
        assert!(all.refuse.is_empty());
    }

    #[test]
    fn mars_consent_is_native_owned_and_only_compiled_for_the_proven_runtime() {
        let mut consent = Consent::ask();
        consent.mode = ALL.into();
        consent.workspaces = vec!["C:\\Work\\Repo".into(), "C:\\other".into()];
        let compiled = mars_consent(&consent, Path::new("C:\\Work\\Repo"), "claude");
        assert_eq!(compiled["mode"], TASK);
        assert_eq!(compiled["workspaces"], json!(["C:\\other"]));
        assert!(
            compiled["runtime_rules"]["allow"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool == "Bash")
        );
        let callback_only = mars_consent(&consent, Path::new("C:\\Work\\Repo"), "codex");
        assert!(callback_only.get("runtime_rules").is_none());
    }

    #[test]
    fn native_policy_never_delegates_an_unknown_answer_to_the_runtime() {
        let ask = Consent::ask();
        assert_eq!(decide(&ask, &request("Bash")), Verdict::Ask);
        assert_eq!(
            answer(&ask, &request("Bash")).result["outcome"]["outcome"],
            "cancelled"
        );
        assert_eq!(
            answer(&ask, &request("mcp__mentis__recall")).result["outcome"]["optionId"],
            "yes"
        );
    }

    #[test]
    fn clear_shell_commands_are_classified_and_unclear_compounds_fail_closed() {
        let workspace = Path::new(if cfg!(windows) {
            r"C:\work\repo"
        } else {
            "/work/repo"
        });
        let brain = Path::new(if cfg!(windows) { r"C:\brain" } else { "/brain" });
        let shell = |command: &str| {
            json!({
                "shell_cwd": workspace,
                "tool_call": {
                    "kind": "execute",
                    "title": command,
                    "raw_input": {"command": command},
                    "_meta": {"mars/tool": {"name": "Bash", "shell": "bash"}}
                },
                "options": [
                    {"optionId": "yes", "kind": "allow_once"},
                    {"optionId": "no", "kind": "reject_once"}
                ]
            })
        };
        let ask = Consent::ask();
        let git = classify(&shell("git status"), Some(workspace), brain, &ask);
        assert_eq!(git.category, "read");
        assert_eq!(
            live_verdict(&shell("git status"), &git, &ask, true),
            Verdict::Allow
        );

        let test = classify(&shell("cargo test"), Some(workspace), brain, &ask);
        assert_eq!(test.category, "test");
        assert_eq!(
            live_verdict(&shell("cargo test"), &test, &ask, true),
            Verdict::Ask
        );
        let mut task = ask.clone();
        task.mode = TASK.into();
        assert_eq!(
            live_verdict(&shell("cargo test"), &test, &task, true),
            Verdict::Allow
        );

        let protected = classify(&shell("cat .env"), Some(workspace), brain, &ask);
        assert!(
            protected
                .outside
                .iter()
                .any(|why| why.contains("protected"))
        );
        assert_eq!(
            live_verdict(&shell("cat .env"), &protected, &ask, true),
            Verdict::Ask
        );
        let compound = classify(
            &shell("git status && unknown-program"),
            Some(workspace),
            brain,
            &ask,
        );
        assert_eq!(compound.category, "other");
        assert!(!compound.within);
    }

    #[test]
    fn permission_audit_redacts_the_python_oracles_credential_shapes() {
        let cases = [
            (
                "export OPENAI_API_KEY=abcdef1234567890",
                "export OPENAI_API_KEY=***",
            ),
            (
                "GH_TOKEN=abc123def456 gh pr list",
                "GH_TOKEN=*** gh pr list",
            ),
            (
                "$env:NPM_TOKEN='npm_abcdefabcdef1234567890'",
                "$env:NPM_TOKEN='***'",
            ),
            ("set DB_PASSWORD=hunter2&& run", "set DB_PASSWORD=***&& run"),
            (
                "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG",
                "AWS_SECRET_ACCESS_KEY=***",
            ),
            ("curl -u bob:hunter2 https://x", "curl -u bob:*** https://x"),
            ("mysql -u root -phunter2", "mysql -u root -p***"),
            ("mysql --password=hunter2 db", "mysql --password=*** db"),
            (
                "curl -H 'Authorization: token ghx_short123'",
                "curl -H 'Authorization: token ***'",
            ),
            (
                "curl -H \"X-Api-Key: abc123\" x",
                "curl -H \"X-Api-Key: ***\" x",
            ),
            ("Bearer abcdefgh123", "Bearer ***"),
            ("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig", "***"),
            ("push glpat-abcdefghij1234567890 now", "push *** now"),
            (
                "git clone https://u:tok@github.com/x",
                "git clone https://u:***@github.com/x",
            ),
            ("echo ghp_abcdefghijklmnopqrstuv1234", "echo ***"),
            ("key sk-ant-api03-abcdefghijklmnop", "key ***"),
            (
                "ConvertTo-SecureString 'P@ss' -AsPlainText",
                "ConvertTo-SecureString '***' -AsPlainText",
            ),
        ];
        for (plain, masked) in cases {
            assert_eq!(redact(plain), (masked.into(), true), "{plain}");
        }
        for plain in [
            "git commit -m \"fix auth: handle expiry\"",
            "Select-String -Pattern 'password=' src",
            "python -c \"auth=None; print(auth)\"",
            "rg 'token: ' -n",
            "pytest -k test_password_reset",
            "grep -rn KEY= .",
        ] {
            assert_eq!(redact(plain), (plain.into(), false), "{plain}");
        }
    }

    #[test]
    fn answered_record_is_exact_bounded_and_attached_to_the_run() {
        let run = RunIdentity {
            run: "opr-run".into(),
            at: 1.0,
            actor: "ent-agent".into(),
            conversation: "ent-conversation".into(),
            turn: "ent-turn".into(),
            execution: "exe-run".into(),
            runtime: "claude".into(),
        };
        let operation = OperationEvidence {
            summary: "clone https://u:secret@host/x".into(),
            kind: "execute".into(),
            category: "network".into(),
            tool: "shell:git".into(),
            tool_label: "git".into(),
            within: false,
            outside: (0..5).map(|n| format!("outside-{n}")).collect(),
            resources: (0..8).map(|n| format!("resource-{n}")).collect(),
            command: Some("GH_TOKEN=secret git clone".into()),
            cwd: Some("C:\\repo".into()),
            parts: vec!["network".into()],
        };
        let record = answered_record(
            "opr-answer",
            2.0,
            &run,
            &operation,
            "refused",
            "owner",
            Some("opr-form"),
        )
        .unwrap();
        assert_eq!(record.act, "operation-answered");
        assert_eq!(record.caused_by.as_deref(), Some("opr-run"));
        assert_eq!(record.execution.as_deref(), Some("exe-run"));
        assert!(!record.because.as_deref().unwrap().contains("secret"));
        let detail = record.detail.unwrap();
        assert_eq!(detail.get("redacted"), Some(&Py::Bool(true)));
        assert_eq!(detail.get("form").and_then(Py::as_str), Some("opr-form"));
        let operation = detail.get("operation").unwrap();
        assert_eq!(
            operation
                .get("outside")
                .and_then(Py::as_list)
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            operation
                .get("resources")
                .and_then(Py::as_list)
                .unwrap()
                .len(),
            5
        );
        assert_eq!(
            operation.get("command").and_then(Py::as_str),
            Some("GH_TOKEN=*** git clone")
        );
    }
}
