//! One pre-open owner for a native production run.
//!
//! The caller supplies authored/record-derived facts, not placement outcomes. This module chooses
//! a node and runtime, resolves only that node's workspace and contract, completes the durable
//! start, derives its door grant and MCP statement, and builds the exact MARS session input. A
//! caller cannot accidentally select against one backend and open another.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mentis_ops::overlay::ActiveExecution;
use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Writer};
use serde_json::{Map, Value};

use crate::front::grants::Grant;
use crate::front::native_grants::{self, NativeGrants};

use super::durable::{DurableStart, StartCommit};
use super::failure::{self, BeforeStartFailure, FailureIdentity};
use super::managed;
use super::mode;
use super::permissions::{self, LivePolicy, RunIdentity};
use super::policy::NativeStartPolicy;
use super::runs::Runs;
use super::selection;
use super::start::{self, StartContext, StartDecision, StartIdentity};
use super::workspace;
use super::{
    Cancellation, Mars, NativeErrorKind, NativeOpen, NativeOutcome, NodeOffer, Placement,
    PromptSpec, RunSpec, TimedUpdate,
};

pub enum GrantContext {
    Ordinary,
    Managed(Py),
}

enum AdmissionContext {
    Ordinary,
    Managed { frozen: Py, delivered: Vec<String> },
}

/// The payload facts computed for the exact prompt. Managed dispatch reserves their digests in the
/// same transaction as its start; ordinary work must not carry a managed reservation by mistake.
pub enum PromptAdmission {
    Ordinary,
    Managed { reservation_id: Option<String> },
}

pub struct PromptRequest {
    pub prompt: String,
    /// Sent only when MARS confirms that it loaded the requested runtime session.
    pub continuation: Option<String>,
    pub turn_timeout: Option<Duration>,
    pub admission: PromptAdmission,
    pub on_update: Box<dyn FnMut(&TimedUpdate) + Send>,
}

pub struct Request {
    pub identity: StartIdentity,
    pub decision: StartDecision,
    pub context: StartContext,
    pub selection: selection::Request,
    pub declared_workspace: Option<String>,
    pub local_workspace: Option<PathBuf>,
    pub execution_mode: Option<mode::Selection>,
    pub request_by_owner: bool,
    pub grant: GrantContext,
    pub delivered: Vec<String>,
    pub bridge: String,
    pub corpus: String,
    pub record: String,
    pub via: String,
    pub project: Option<String>,
    /// Other authoritative session metadata (`mars/consent`, `mars/limits`, tooling). This owner
    /// overwrites `mars/options` and `mars/mcp`; neither may be injected by a caller.
    pub meta: Map<String, Value>,
    pub open_timeout: Duration,
    pub cleanup_timeout: Duration,
    pub continuity_previous: super::continuity::Previous,
    pub resumed_from: bool,
    /// Steps timed after the start's instant (`timing.steps`, as Python's dispatch clock names
    /// them). The end act records them; the start, recorded with its own instant, does not.
    pub after_start_steps: Vec<(String, Py)>,
    /// What the request said about its fields, with the owner check read (`field_provenance`).
    pub provenance: super::provenance::Said,
}

pub struct PreparedDispatch {
    start: ActRecord,
    binding: Option<ActRecord>,
    placement: Placement,
    workspace: String,
    grant: native_grants::Prepared,
    run: RunSpec,
    admission: AdmissionContext,
    grant_record: Grant,
    corpus: String,
    continuity_previous: super::continuity::Previous,
    resumed_from: bool,
    after_start_steps: Vec<(String, Py)>,
    /// The facts the run's tooling block and consent options are read from; its consent is
    /// read when the lifecycle is bound.
    tooling: super::tooling::Facts,
    /// The chosen node says it applies the secret-file read deny over its own files.
    node_denies: bool,
    /// The caller's words for the task, which a held start keeps for its release.
    said_work: Option<String>,
    /// What the run counts against the owner's capacity policy when it is registered.
    charge: super::control::Charge,
    /// The caller's `deadline_s`, as sent, which a held start keeps for its release.
    said_deadline: Option<Py>,
    /// Automatic placement may replace one unreachable remote node only when no node was fixed.
    replacement_allowed: bool,
    /// What "# Your task" holds (`prompt::task_record`), recorded on the start.
    task: Option<Py>,
    /// What assembly knew of the prompt (delivery observability): its spans and the run's plan.
    observed: super::observe::Observed,
    /// The model the run is sent to and its context window as the runtime's catalogue records
    /// it, which the prompt is judged against (`prompt::fit_prompt`).
    window: (Option<String>, Option<(u64, &'static str)>),
}

/// Everything the production caller may open and perform. Its prompt has the concrete permission
/// owner and exact managed delivery observer installed; its durable start owns the only gate.
pub struct PreparedLifecycle {
    pub run: RunSpec,
    pub start: DurableStart,
    pub prompt: PromptSpec,
    continuation_prompt: Option<String>,
    continuity: super::continuity::Decision,
    after_start_steps: Vec<(String, Py)>,
    tooling: (super::tooling::Facts, super::tooling::ConsentOptions),
    replacement_allowed: bool,
    /// Set for a run whose session is sent rules a narrowed consent would leave stale.
    watch: Option<(LivePolicy, super::stale::Compiled)>,
    /// The spans of both payloads as the lifecycle left them, for the sent receipt.
    observed: super::observe::Observed,
    /// The model the prompt is sent to, for the sent receipt.
    model: Option<String>,
    /// The model's context window, which the payload actually sent is judged against.
    fit_window: Option<(u64, &'static str)>,
    /// The server's Window, whose render engine checks the reply the run's end writes.
    window: Option<std::sync::Arc<mentis_ops::window::Window>>,
    said_work: Option<String>,
    charge: super::control::Charge,
    said_deadline: Option<Py>,
}

#[allow(clippy::large_enum_variant)]
pub enum DispatchOutcome {
    Performed {
        outcome: super::coordinator::CoordinatedOutcome,
        expired: Option<super::drain::DrainSnapshot>,
    },
    Held {
        hold: mentis_record::write::Appended,
        expired: Option<super::drain::DrainSnapshot>,
    },
}

impl PreparedLifecycle {
    /// The caller owns the offer catalogue and disables replacement on the second attempt.
    #[must_use]
    pub fn replacement_allowed(mut self, allowed: bool) -> Self {
        self.replacement_allowed = self.replacement_allowed && allowed;
        self
    }

    /// Check the reply this run's end writes with `window`'s render engine, ask any choice
    /// written into it, and say both on the end act (`rendering`). The server always does.
    #[must_use]
    pub fn checking_replies(mut self, window: std::sync::Arc<mentis_ops::window::Window>) -> Self {
        self.window = Some(window);
        self
    }

    /// Admit this exact start against native drain state. A held start never opens MARS: its
    /// record-authoritative check is consumed by the atomic durable hold and its prepared grant is
    /// dropped inert. An accepted start keeps the admission guard through durable completion.
    #[allow(clippy::too_many_arguments)]
    pub async fn dispatch(
        self,
        mars: &Mars,
        control: &super::control::Control,
        drain: &super::drain::Drain,
        child_of: &[String],
        resumed: bool,
        cancellation: Cancellation,
    ) -> Result<DispatchOutcome, String> {
        let expectation = self.start.record.caused_by.clone();
        match drain.admit(expectation, child_of, resumed) {
            super::drain::Admission::Accepted(admission) => {
                let expired = admission.expired.clone();
                Ok(DispatchOutcome::Performed {
                    outcome: self.perform(mars, control, admission, cancellation).await,
                    expired,
                })
            }
            super::drain::Admission::Held { drain, expired } => {
                let record = hold_record(
                    &self.start.record,
                    &drain,
                    self.said_work.as_deref(),
                    self.said_deadline.as_ref(),
                )?;
                let DurableStart {
                    writer,
                    check,
                    on_refusal,
                    ..
                } = self.start;
                let held = super::holds::DurableHold {
                    writer,
                    drain,
                    record,
                    check,
                }
                .commit();
                let hold = match held {
                    Ok(hold) => hold,
                    Err(error) => {
                        if let Some(audit) = on_refusal
                            && let Err(audit_error) = audit(&error)
                        {
                            return Err(format!("{error}; {audit_error}"));
                        }
                        return Err(error);
                    }
                };
                Ok(DispatchOutcome::Held { hold, expired })
            }
        }
    }

    /// Open the exact selected node generation and hand the ready session to the durable
    /// coordinator. Cancellation is registered before the first-send gate. A failure while opening
    /// or registering is a durable before-start failure on the carried request.
    async fn perform(
        mut self,
        mars: &Mars,
        control: &super::control::Control,
        admission: super::drain::Admitted,
        cancellation: Cancellation,
    ) -> super::coordinator::CoordinatedOutcome {
        let start = self.start.record.clone();
        let writer = self.start.writer.clone();
        let run = start.id.clone();
        let request = start.caused_by.clone().unwrap_or_default();
        let workspace = self.run.cwd.clone();
        let replacement_allowed = self.replacement_allowed;
        // Where the composition's sources are committed to the run's grant after its receipt.
        let delivery = self
            .start
            .grant
            .as_ref()
            .map(crate::front::native_grants::Prepared::delivery);
        match mars.open(self.run, cancellation.clone()).await {
            NativeOpen::Ready(session) => {
                let resumed = session
                    .evidence()
                    .opened
                    .as_ref()
                    .and_then(|opened| opened.pointer("/result/_meta/mars~1resumed/resumed"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut prompt = self.prompt;
                let mut session = session;
                // WHICH PAYLOAD GOES, and its spans with it (delivery observability).
                let mut observed = self.observed;
                let delivered = std::mem::take(&mut observed.delivered);
                let (payload, mut manifest) = if resumed {
                    let Some(continuation) = self.continuation_prompt else {
                        let error = "MARS resumed a runtime session but native composition has no continuation payload".to_owned();
                        let outcome = session.refuse(error.clone(), None).await;
                        return before_start_outcome(writer, &start, outcome, error, false);
                    };
                    prompt.prompt = continuation;
                    ("continuation", observed.continuation.take())
                } else {
                    ("full", observed.full.take())
                };
                // THE RUN'S TOOLING, now that MARS has said what the session can reach: told
                // once, after the shared prompt, and recorded.
                let (facts, mut options) = self.tooling;
                // A NODE ASKED TO REFUSE SECRET FILES says what it applied before anything is
                // sent; without that the prompt does not go.
                let report = session
                    .evidence()
                    .opened
                    .as_ref()
                    .and_then(|opened| opened.pointer("/result/_meta"))
                    .and_then(|meta| meta.get(super::tooling::NODE_DENY_META));
                if let Err(error) = options.applied_on_node(report) {
                    let outcome = session.refuse(error.clone(), None).await;
                    return before_start_outcome(writer, &start, outcome, error, false);
                }
                let reported = super::tooling::reported(
                    session
                        .evidence()
                        .opened
                        .as_ref()
                        .and_then(|opened| opened.pointer("/result/_meta")),
                );
                // EACH PERMISSION REQUEST IS READ AS PYTHON READS IT: the runtime's message made
                // into the reader's request, with the session's shell and where its commands
                // start, from what MARS reported and the shell calls the session has made.
                let session_facts = std::sync::Arc::new(std::sync::Mutex::new(
                    permissions::SessionFacts::new(Some(&workspace), reported.as_ref()),
                ));
                let observed = session_facts.clone();
                let mut on_update = std::mem::replace(&mut prompt.on_update, Box::new(|_| {}));
                prompt.on_update = Box::new(move |update| {
                    if let Ok(mut facts) = observed.lock() {
                        facts.observe(&update.message);
                    }
                    on_update(update)
                });
                let mut permission = std::mem::replace(
                    &mut prompt.permission,
                    Box::new(|_| unreachable!("replaced before the prompt is sent")),
                );
                prompt.permission = Box::new(move |message| {
                    let request = match session_facts.lock() {
                        Ok(facts) => facts.request(message),
                        // Unreadable facts: where a shell command starts is not known.
                        Err(_) => permissions::SessionFacts::default().request(message),
                    };
                    permission(&request)
                });
                let effective = super::tooling::effective(reported.as_ref(), &facts, &options);
                prompt.prompt = super::tooling::with_tooling_traced(
                    &prompt.prompt,
                    &super::tooling::render(&effective, &facts),
                    manifest.as_mut(),
                );
                session.set_tooling(effective);
                // THE PAYLOAD ACTUALLY SENT AGAINST THE MODEL'S WINDOW, now that nothing more is
                // added to it: the continuation when the session resumed, else the full prompt,
                // its tooling told. Never cut, never sent past the window unmarked
                // (`prompt::fit_prompt`); its spans follow the marking, and the start records
                // what was judged of these bytes.
                let turn = start.turn.clone().unwrap_or_default();
                if let Some(fit) = super::prompt::fit_selected(
                    &mut prompt.prompt,
                    manifest.as_mut(),
                    self.fit_window,
                    self.model.as_deref(),
                    &turn,
                    payload,
                ) {
                    self.start
                        .record
                        .detail
                        .get_or_insert_with(|| Py::Dict(Vec::new()))
                        .set("context_fit", fit);
                }
                // THE SENT RECEIPT, appended once the transport has written the prompt; and only
                // once it is written are the sources it names delivered on the grant (A-1).
                session.set_on_sent(super::observe::committing(
                    super::observe::receipt_hook(
                        writer.clone(),
                        &start,
                        payload,
                        manifest,
                        self.model.clone(),
                        session.evidence().placement.node.clone(),
                        delivered.clone(),
                    ),
                    delivery,
                    delivered,
                ));
                let end = match super::completion::end_builder_after(
                    writer.clone(),
                    &start,
                    Some(self.continuity.clone()),
                    self.after_start_steps,
                    self.window,
                ) {
                    Ok(end) => end,
                    Err(error) => {
                        let outcome = session.refuse(error.clone(), None).await;
                        return before_start_outcome(writer, &start, outcome, error, false);
                    }
                };
                let halt = cancellation.clone();
                let controlled = match control.register_charged(
                    &run,
                    &request,
                    cancellation,
                    Some(self.charge),
                ) {
                    Ok(controlled) => controlled,
                    Err(error) => {
                        let outcome = session.refuse(error.clone(), None).await;
                        return before_start_outcome(writer, &start, outcome, error, false);
                    }
                };
                let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let watching = self.watch.map(|(policy, compiled)| {
                    let watch = super::stale::Watch {
                        writer: writer.clone(),
                        policy,
                        run: run.clone(),
                        compiled,
                        cancellation: halt,
                    };
                    let done = done.clone();
                    tokio::task::spawn_blocking(move || watch.until(done))
                });
                let mut coordinated = super::coordinator::perform(
                    controlled, admission, session, self.start, prompt, end,
                )
                .await;
                done.store(true, std::sync::atomic::Ordering::SeqCst);
                if let Some(watching) = watching {
                    let watched = watching.await.unwrap_or_else(|error| {
                        Err(format!("the consent watch panicked: {error}"))
                    });
                    if let Err(error) = watched {
                        coordinated.record_error.get_or_insert(error);
                    }
                }
                if coordinated.record_error.is_none()
                    && let Some(end) = coordinated.end.as_ref()
                {
                    match super::completion::claim_after_end(&writer, &start, &end.appended) {
                        // No claim in the run's closing words: one it made through `respond` is
                        // reconciled against how it ended. A failure here never fails the run's
                        // own record.
                        Ok(None) => {
                            if let Err(error) =
                                super::completion::reconcile_at_end(&writer, &start)
                            {
                                eprintln!("{error}");
                            }
                        }
                        Ok(Some(_)) => {}
                        Err(error) => coordinated.record_error = Some(error),
                    }
                }
                coordinated
            }
            NativeOpen::Ended(outcome) => {
                let error = outcome
                    .error
                    .as_ref()
                    .map(|error| format!("{:?}: {}", error.kind, error.message))
                    .unwrap_or_else(|| "MARS ended while opening without an error".into());
                before_start_outcome(writer, &start, outcome, error, replacement_allowed)
            }
        }
    }
}

fn hold_record(
    start: &ActRecord,
    drain: &super::drain::DrainSnapshot,
    said_work: Option<&str>,
    said_deadline: Option<&Py>,
) -> Result<ActRecord, String> {
    let request = start
        .caused_by
        .as_deref()
        .filter(|request| !request.is_empty())
        .ok_or("a held native dispatch needs its request")?;
    let phase = match drain.phase {
        super::drain::Phase::Draining => "draining",
        super::drain::Phase::Stopping => "stopping",
    };
    Ok(ActRecord {
        id: fresh_operation_id(),
        at: now(),
        actor: "mentis".into(),
        act: super::holds::HELD.into(),
        conversation: start.conversation.clone(),
        turn: start.turn.clone(),
        caused_by: Some(request.into()),
        about: Some(Py::List(vec![Py::str(request)])),
        because: Some(format!(
            "held while the server is {phase}: {}",
            drain.reason
        )),
        detail: Some(pyjson::dict([
            ("stage", Py::str("server-draining")),
            ("participant", Py::str(&start.actor)),
            (
                "drain",
                pyjson::dict([
                    ("since", Py::Float(drain.since)),
                    ("by", Py::str(&drain.by)),
                    ("reason", Py::str(&drain.reason)),
                    ("phase", Py::str(phase)),
                ]),
            ),
            ("dispatch", held_dispatch(start, said_work, said_deadline)),
        ])),
        ..ActRecord::default()
    })
}

/// The dispatch a held start would have made, as its release makes it: with why it says it
/// starts, and the caller's words where it was given any (`_held_dispatch` keeps both), with the
/// caller's `deadline_s` as it was said (`_held_dispatch` keeps every JSON keyword).
fn held_dispatch(start: &ActRecord, said_work: Option<&str>, said_deadline: Option<&Py>) -> Py {
    let detail = start.detail.as_ref();
    let resumed_from = detail
        .and_then(|detail| detail.get("dispatch_admission"))
        .and_then(|admission| admission.get("resumed_from"))
        .cloned()
        .unwrap_or(Py::None);
    let mut held = pyjson::dict([
        ("expectation", Py::opt_str(start.caused_by.as_deref())),
        ("participant", Py::str(&start.actor)),
        ("conversation", Py::opt_str(start.conversation.as_deref())),
        ("turn", Py::opt_str(start.turn.as_deref())),
        ("runtime", Py::opt_str(start.runtime.as_deref())),
        ("resumed_from", resumed_from),
        (
            "workspace",
            detail
                .and_then(|detail| detail.get("workspace"))
                .cloned()
                .unwrap_or(Py::None),
        ),
        ("requested", requested(start)),
        ("because", Py::opt_str(start.because.as_deref())),
    ]);
    if let Some(work) = said_work {
        held.set("work", Py::str(work));
    }
    if let Some(deadline) = said_deadline {
        held.set("deadline_s", deadline.clone());
    }
    held
}

fn before_start_outcome(
    writer: Writer,
    start: &ActRecord,
    outcome: NativeOutcome,
    error: String,
    replacement_allowed: bool,
) -> super::coordinator::CoordinatedOutcome {
    let raw = outcome
        .error
        .as_ref()
        .and_then(|failure| failure.raw.as_ref())
        .map_or_else(String::new, Value::to_string);
    // The record keeps Python's words ("Protocol: Internal error"); what MARS said went wrong is
    // in the traceback it keeps, and said here so an operator's log names it too.
    eprintln!(
        "native dispatch {} failed before its run started: asked {}: {error}{}",
        start.caused_by.as_deref().unwrap_or_default(),
        requested(start).dumps(),
        if raw.is_empty() {
            String::new()
        } else {
            format!("; MARS: {}", raw.chars().take(600).collect::<String>())
        }
    );
    let retrying = replacement_allowed && replacement_node(&outcome).is_some();
    let audit = if retrying {
        record_replacement_attempt(writer, start, &outcome, &error, raw)
    } else {
        failure::record(
            FailureIdentity {
                id: fresh_operation_id(),
                at: now(),
                participant: start.actor.clone(),
                conversation: start.conversation.clone().unwrap_or_default(),
                turn: start.turn.clone().unwrap_or_default(),
                request: start.caused_by.clone().unwrap_or_default(),
            },
            "selection-or-summon",
            &error,
            requested(start),
            None,
            raw,
        )
        .and_then(|record| {
            BeforeStartFailure::new(writer, start.caused_by.clone().unwrap_or_default(), record)
                .commit()
                .map(|_| ())
        })
    };
    super::coordinator::CoordinatedOutcome {
        outcome,
        start: None,
        end: None,
        record_error: audit.err(),
    }
}

/// A remote placement that disappeared or did not answer before the session opened may be
/// replaced. Runtime/provider/auth refusals are decisions, and a local failure is not hidden by
/// silently moving the work elsewhere.
pub(crate) fn replacement_node(outcome: &NativeOutcome) -> Option<&str> {
    let error = outcome.error.as_ref()?;
    (outcome.session.is_none()
        && outcome.placement.node != super::LOCAL
        && matches!(
            error.kind,
            NativeErrorKind::Timeout | NativeErrorKind::Transport | NativeErrorKind::StalePlacement
        ))
    .then_some(outcome.placement.node.as_str())
}

fn record_replacement_attempt(
    writer: Writer,
    start: &ActRecord,
    outcome: &NativeOutcome,
    error: &str,
    traceback: String,
) -> Result<(), String> {
    let record = ActRecord {
        id: fresh_operation_id(),
        at: now(),
        actor: start.actor.clone(),
        act: "dispatch-attempt-failed".into(),
        conversation: start.conversation.clone(),
        turn: start.turn.clone(),
        caused_by: start.caused_by.clone(),
        because: Some(error.to_owned()),
        detail: Some(pyjson::dict([
            ("stage", Py::str("selection-or-summon")),
            ("before_execution_started", Py::Bool(true)),
            ("requested", requested(start)),
            ("failed_node", Py::str(&outcome.placement.node)),
            ("failed_runtime", Py::str(&outcome.placement.runtime)),
            ("replacement_pending", Py::Bool(true)),
            ("traceback", Py::str(traceback)),
        ])),
        ..ActRecord::default()
    };
    writer
        .run(move |tx| tx.append_act(&record))
        .map(|_| ())
        .map_err(|error| format!("replacement attempt was not recorded: {error}"))
}

impl PreparedDispatch {
    /// Why this run may not start where it was placed: its node cannot give it the protection a
    /// local run has (`tooling::node_cannot_deny`).
    pub fn node_refusal(&self, writer: &Writer) -> Result<Option<String>, String> {
        if self.tooling.local || self.node_denies {
            return Ok(None);
        }
        let (_, consent) = permissions::initial_consent(writer, &self.start)?;
        let consent = serde_json::from_str(&consent.dumps())
            .map_err(|error| format!("the run's consent is not readable: {error}"))?;
        Ok(super::tooling::node_cannot_deny(
            &self.tooling,
            &consent,
            self.node_denies,
        ))
    }

    /// What the run's "# Your task" holds (`prompt::task_record`), recorded on its start.
    pub fn with_task(mut self, task: Py) -> Self {
        self.task = Some(task);
        self
    }

    /// What assembly knew of the prompt: its spans, and the `delivery_plan` recorded on the
    /// start (delivery observability; the prompt's bytes do not depend on it).
    pub fn with_observed(mut self, observed: super::observe::Observed) -> Self {
        self.observed = observed;
        self
    }

    /// The caller's words for the task, kept on a held start for its release.
    pub fn with_said_work(mut self, work: Option<String>) -> Self {
        self.said_work = work;
        self
    }

    /// The caller's `deadline_s`: the session's `mars/limits.hard_s` where it sets one
    /// (`agents_perform`), and kept as said on a held start for its release.
    pub fn with_said_deadline(mut self, said: &super::handoff::CallerSaid) -> Self {
        if let Some(hard_s) = said.hard_s() {
            self.run
                .meta
                .insert("mars/limits".into(), serde_json::json!({"hard_s": hard_s}));
        }
        self.said_deadline = said.deadline_s.clone();
        self
    }

    /// The Disciplines this run is delivered, whose tools its tooling block places.
    pub fn with_disciplines(mut self, disciplines: Vec<super::tooling::Discipline>) -> Self {
        self.tooling.disciplines = disciplines;
        self
    }

    /// Construct the only production permission callback from this exact decided start.
    fn permissions(
        &self,
        writer: mentis_record::write::Writer,
        root: impl AsRef<std::path::Path>,
        wait: Duration,
    ) -> Result<LivePolicy, String> {
        LivePolicy::new(
            writer,
            root,
            RunIdentity {
                run: self.start.id.clone(),
                at: self.start.at,
                actor: self.start.actor.clone(),
                conversation: self
                    .start
                    .conversation
                    .clone()
                    .ok_or("the composed start has no Conversation")?,
                turn: self
                    .start
                    .turn
                    .clone()
                    .ok_or("the composed start has no Turn")?,
                execution: self
                    .start
                    .execution
                    .clone()
                    .ok_or("the composed start has no execution")?,
                runtime: self
                    .start
                    .runtime
                    .clone()
                    .ok_or("the composed start has no runtime")?,
            },
            Some(std::path::Path::new(&self.workspace)),
            wait,
        )
    }

    /// Bind the already-decided pre-open facts to the one durable lifecycle. This consumes the
    /// dispatch so its grant, placement, admission hooks and RunSpec cannot be split across runs.
    pub fn lifecycle(
        mut self,
        writer: Writer,
        runs: Arc<Runs>,
        root: impl AsRef<std::path::Path>,
        permission_wait: Duration,
        mut request: PromptRequest,
    ) -> Result<PreparedLifecycle, String> {
        let root = root.as_ref().to_path_buf();
        let permission = self.permissions(writer.clone(), &root, permission_wait)?;
        let (consent, consent_projection) = permissions::initial_consent(&writer, &self.start)?;
        let watch = match super::stale::Compiled::watched(&self.placement.runtime, &consent) {
            Some(compiled) => Some((
                self.permissions(writer.clone(), &root, permission_wait)?,
                compiled,
            )),
            None => None,
        };
        let continuity = super::continuity::decide(
            &mut self.start,
            &mut self.run.meta,
            self.continuity_previous,
            self.resumed_from,
            &self.workspace,
            &consent,
        )?;
        self.run.meta.insert(
            "mars/consent".into(),
            permissions::mars_consent(
                &consent,
                std::path::Path::new(&self.workspace),
                &self.placement.runtime,
            ),
        );
        // WHAT MARS IS TOLD FOR THIS CONSENT (`permissions.runtime_options`), and the
        // consent the run is told of its tooling.
        let consent_said = consent_projection.clone();
        let mut facts = self.tooling;
        facts.consent = serde_json::from_str(&consent_projection.dumps())
            .map_err(|error| format!("the run's consent is not readable: {error}"))?;
        if let Some(why) = super::tooling::unenforced(&facts, &consent.mode) {
            return Err(why);
        }
        let consent_options = super::tooling::consent_options(&facts);
        if let Some(options) = self
            .run
            .meta
            .get_mut("mars/options")
            .and_then(Value::as_object_mut)
        {
            options.extend(consent_options.options.clone());
        }
        let consent_note = super::prompt::consent_notes(&consent_said, facts.unasked());
        // OTHER LIVE WORK'S LEASES INSIDE THIS RUN'S WORKSPACE: told, never a reason to refuse
        // the run, and told after its consent as Python tells them.
        let leases_note = match crate::leases::prompt_note(
            &writer,
            &self.workspace,
            &self.placement.node,
            &self.start.execution.clone().unwrap_or_default(),
            super::now(),
        ) {
            Ok(leases) => leases,
            Err(error) => {
                eprintln!("the run is told of no leases: {error}");
                String::new()
            }
        };
        // WHAT THIS PARTICIPANT'S LAST REPLY HERE WILL NOT RENDER, where nobody has been told.
        let owed_note = super::owed::note(
            &writer,
            &root,
            &self.start.actor,
            self.start.conversation.as_deref().unwrap_or_default(),
            &self.start.id,
        );
        // The notes in order, each labelled for the prompt's spans; the prompt gets them exactly
        // as one string, as before.
        let notes = [
            ("consent", consent_note.as_str()),
            ("leases", leases_note.as_str()),
            ("owed", owed_note.as_str()),
        ];
        let mut observed = std::mem::take(&mut self.observed);
        match observed.full.as_mut() {
            Some(manifest) => {
                super::prompt::add_consent_traced(&mut request.prompt, manifest, &notes)
            }
            None => super::prompt::add_consent(
                &mut request.prompt,
                &notes.iter().map(|(_, note)| *note).collect::<String>(),
            ),
        }
        if let Some(continuation) = request.continuation.as_mut() {
            match observed.continuation.as_mut() {
                Some(manifest) => {
                    super::prompt::add_consent_traced(continuation, manifest, &notes)
                }
                None => super::prompt::add_consent(
                    continuation,
                    &notes.iter().map(|(_, note)| *note).collect::<String>(),
                ),
            }
        }
        if let Some(asked) = consent_options.node_deny.as_ref() {
            self.run
                .meta
                .insert(super::tooling::NODE_DENY_META.into(), asked.clone());
        }
        // THE PROMPT AGAINST THE MODEL'S WINDOW is judged once the payload actually sent is
        // chosen and whole -- full or continuation, its tooling told (`perform`).
        let plan = observed.plan.take();
        if self.task.is_some() || plan.is_some() {
            let detail = self
                .start
                .detail
                .get_or_insert_with(|| Py::Dict(Vec::new()));
            if let Some(task) = self.task.take() {
                detail.set("task", task);
            }
            // THE RUN'S DELIVERY PLAN, before its session opens (delivery observability, O1.1).
            if let Some(plan) = plan {
                detail.set("delivery_plan", plan);
            }
        }
        let prepared_payloads =
            super::prompt::payload_digests(&request.prompt, request.continuation.as_deref());
        // THE PAYLOAD AS IT WILL BE SENT (consent added): Python's `payload_built`.
        self.after_start_steps
            .push(("payload_built".to_owned(), Py::Float(now())));
        let policy =
            NativeStartPolicy::from_start(&root, &self.start)?.with_consent(consent_projection);
        let active = active_from(&self.start)?;

        let (check, after_start, on_refusal, reservation, on_delivery) =
            match (self.admission, request.admission) {
                (AdmissionContext::Ordinary, PromptAdmission::Ordinary) => (
                    policy.check(),
                    None,
                    None,
                    None,
                    Box::new(|_: &super::DeliveryEvidence| {}) as managed::DeliveryObserver,
                ),
                (
                    AdmissionContext::Managed { frozen, delivered },
                    PromptAdmission::Managed { reservation_id },
                ) => {
                    let hooks = managed::prepare(
                        writer.clone(),
                        &root,
                        &self.corpus,
                        &self.start,
                        frozen,
                        delivered,
                        prepared_payloads,
                        reservation_id,
                        policy,
                    )?;
                    if hooks.grant != self.grant_record {
                        return Err(String::from(
                            "managed admission and the prepared grant do not describe one run",
                        ));
                    }
                    (
                        hooks.check,
                        Some(hooks.after_start),
                        Some(hooks.on_refusal),
                        Some(hooks.reservation),
                        hooks.on_delivery,
                    )
                }
                _ => {
                    return Err(
                        "the prompt's managed admission does not match production composition"
                            .into(),
                    );
                }
            };
        let after_start: Option<StartCommit> = match (self.binding, after_start) {
            (None, hook) => hook,
            (Some(binding), None) => Some(Box::new(move |tx| {
                tx.append_act(&binding)?;
                Ok(())
            })),
            (Some(binding), Some(hook)) => Some(Box::new(move |tx| {
                tx.append_act(&binding)?;
                hook(tx)
            })),
        };
        let start = DurableStart {
            writer,
            runs,
            record: self.start,
            active,
            placement: self.placement,
            check,
            after_start,
            on_refusal,
            grant: Some(self.grant),
        };
        let prompt = PromptSpec {
            prompt: request.prompt,
            reservation,
            turn_timeout: request.turn_timeout,
            permission: permission.callback(),
            on_update: request.on_update,
            gate: None,
            on_delivery,
        };
        Ok(PreparedLifecycle {
            charge: self.charge,
            said_work: self.said_work,
            said_deadline: self.said_deadline,
            run: self.run,
            start,
            prompt,
            continuation_prompt: request.continuation,
            continuity,
            after_start_steps: self.after_start_steps,
            tooling: (facts, consent_options),
            replacement_allowed: self.replacement_allowed,
            watch,
            observed,
            model: self.window.0.clone(),
            fit_window: self.window.1,
            window: None,
        })
    }
}

pub fn compose(
    offers: &[NodeOffer],
    grants: &NativeGrants,
    request: Request,
) -> Result<PreparedDispatch, String> {
    compose_with_history(offers, grants, request, None)
}

pub fn compose_with_history(
    offers: &[NodeOffer],
    grants: &NativeGrants,
    request: Request,
    history: Option<&selection::History>,
) -> Result<PreparedDispatch, String> {
    let selected = select_dispatch(offers, &request.selection, history)?;
    compose_decided(offers, grants, request, selected)
}

pub fn select_dispatch(
    offers: &[NodeOffer],
    request: &selection::Request,
    history: Option<&selection::History>,
) -> Result<selection::Decision, String> {
    match history {
        Some(history) => history.select(offers, request),
        None => selection::select(offers, request),
    }
}

pub fn compose_decided(
    offers: &[NodeOffer],
    grants: &NativeGrants,
    mut request: Request,
    selected: selection::Decision,
) -> Result<PreparedDispatch, String> {
    if request.meta.contains_key("mars/options")
        || request.meta.contains_key("mars/mcp")
        || request.meta.contains_key("mars/consent")
    {
        return Err(
            "native production composition owns mars/options, mars/mcp and mars/consent".into(),
        );
    }
    let replacement_allowed = request.selection.node.is_none();
    let offer = offers
        .iter()
        .find(|offer| {
            offer.node == selected.placement.node
                && offer.generation == selected.placement.generation
        })
        .ok_or("the selected execution-node generation is no longer offered")?;
    let backend = offer
        .backends
        .iter()
        .find(|backend| {
            backend.get("id").and_then(Value::as_str) == Some(selected.placement.runtime.as_str())
        })
        .ok_or("the selected runtime is no longer offered on its node")?;
    request.continuity_previous = request.continuity_previous.apply_contract(backend);
    let workspace = workspace::resolve(
        offer,
        &selected.placement,
        request.declared_workspace.as_deref(),
        request.local_workspace.as_deref(),
    )?;
    let mode = mode::resolve(
        &selected.placement.runtime,
        backend.get("contract"),
        request.execution_mode.as_ref(),
        request.request_by_owner,
    )?;

    if !request.identity.runtime.is_empty()
        && request.identity.runtime != selected.placement.runtime
    {
        return Err("the authored start runtime contradicts native selection".into());
    }
    request.identity.runtime = selected.placement.runtime.clone();
    if request.decision.requested_runtime != request.selection.runtime {
        return Err("the start and selection disagree about the requested runtime".into());
    }
    if request.decision.requested_model != request.selection.model
        || request.decision.requested_effort != request.selection.effort
    {
        return Err("the start and selection disagree about the requested model or effort".into());
    }
    request.decision.selected_model = selected
        .model
        .as_ref()
        .and_then(|model| model.model.clone());
    request.decision.selected_effort = selected
        .model
        .as_ref()
        .and_then(|model| model.selected_effort.clone());
    request.decision.effective_model = selected
        .model
        .as_ref()
        .and_then(|model| model.effective_model.clone());
    request.decision.provider = backend
        .get("provider")
        .and_then(Value::as_str)
        .map(str::to_owned);
    // Whether a runtime was in force, named or a participant's default that binds.
    request.decision.runtime_chosen_by_caller =
        request.selection.runtime.is_some() || selected.preferred_used;
    let binding = if selected.preferred_used {
        request.decision.runtime_source = Some("participant-default".into());
        if let Some(existing) = request.selection.preference_existing_binding.clone() {
            request.decision.runtime_binding = Some(existing);
            None
        } else {
            let declaration = request
                .selection
                .preference_basis
                .as_deref()
                .filter(|value| !value.is_empty())
                .ok_or("a selected participant default has no declaration")?;
            let binding =
                runtime_binding(&request.identity, &selected.placement.runtime, declaration)?;
            request.decision.runtime_binding = Some(binding.id.clone());
            Some(binding)
        }
    } else {
        if request.selection.preferred_runtime.is_some() {
            request.decision.runtime_source = Some("auto".into());
            request.decision.runtime_binding = None;
        }
        None
    };
    request.decision.model_chosen_by_caller = request.selection.model.is_some();
    // WHAT SELECTION DECIDED OF THE WORK'S ROUTING (Python's `routed_record`).
    let decided = selected.account.get("routing");
    if let Some(routed) = request.context.routing.take() {
        request.context.routing = Some(super::provenance::decided(routed, decided));
    }
    let tier_met = decided
        .and_then(|route| route.get("selected_tier"))
        .is_some_and(Py::truthy);
    // WHERE EACH FIELD CAME FROM AND HOW IT BINDS (`dispatch.field_provenance`). The binding is
    // `resolve_runtime`'s: one the record already holds (`recorded_runtime`) cites no
    // declaration; a Participant's default applied now cites its declaration.
    let bound = if request.selection.runtime.is_some() {
        super::provenance::Binding {
            runtime: request.selection.runtime.clone(),
            source: request.decision.runtime_source.clone(),
            act: request.decision.runtime_binding.clone(),
            declaration: None,
        }
    } else if selected.preferred_used {
        super::provenance::Binding {
            runtime: Some(selected.placement.runtime.clone()),
            source: request.decision.runtime_source.clone(),
            act: request.decision.runtime_binding.clone(),
            declaration: request
                .selection
                .preference_existing_binding
                .is_none()
                .then(|| request.selection.preference_basis.clone())
                .flatten(),
        }
    } else {
        super::provenance::Binding::default()
    };
    let field_binding = super::provenance::record(
        &request.provenance,
        &bound,
        request.decision.requested_model.as_deref(),
        request.decision.requested_effort.as_deref(),
        &super::provenance::Filled {
            runtime: Some(selected.placement.runtime.clone()),
            model: selected
                .model
                .as_ref()
                .and_then(|model| model.model.clone()),
            effort: selected
                .model
                .as_ref()
                .and_then(|model| model.effort.clone()),
            tier_met,
        },
        request.context.routing.as_ref(),
    );
    request.context.field_sources = Some(super::provenance::sources(&field_binding));
    request.context.field_binding = Some(field_binding);
    request.decision.selection_inputs = selection_inputs(&selected)?;
    // What this invocation asks the runtime to leave out, recorded with the start, so a MARS that
    // reports nothing of it is seen to have ignored it (`runtime_config` on the run's end).
    {
        let asked = exclusions(request.provenance.constraints.as_ref())?;
        request.decision.selection_inputs.set(
            "exclude_config",
            Py::List(asked.iter().map(|name| Py::str(name)).collect()),
        );
    }
    request.decision.selection_because = selected.because.join("; ");
    request.context.workspace = Some(workspace.clone());
    request.context.node = Some(selected.placement.node.clone());
    request.context.selection = Some(selection_record(&selected)?);
    request.context.execution_mode = Some(to_py(&mode.record)?);
    // WHAT THE RUN COUNTS against the owner's capacity policy: its runtime and the names of the
    // model it runs (the selected one, else the runtime's default).
    let running = request
        .decision
        .selected_model
        .clone()
        .or_else(|| request.decision.effective_model.clone())
        .or_else(|| super::model::default_model(backend).map(str::to_owned));
    let charge = super::control::Charge {
        live: super::capacity_policy::Live {
            runtime: selected.placement.runtime.clone(),
            node: selected.placement.node.clone(),
            names: running
                .map(|model| super::capacity_policy::names_on(backend, &model))
                .unwrap_or_default(),
        },
        policy: request.selection.capacity_policy.clone(),
    };
    let start = start::record(request.identity, request.decision, request.context)?;

    let (grant_record, admission) = match request.grant {
        GrantContext::Ordinary => (
            native_grants::from_start(
                &request.corpus,
                &start,
                native_grants::Scope::Recorded,
                request.delivered,
            )?,
            AdmissionContext::Ordinary,
        ),
        GrantContext::Managed(frozen) => {
            let delivered = request.delivered;
            (
                native_grants::managed_from_start(
                    &request.corpus,
                    &start,
                    &frozen,
                    delivered.clone(),
                )?,
                AdmissionContext::Managed { frozen, delivered },
            )
        }
    };
    // A-1: THE GRANT EXISTS BEFORE THE SEND, because MARS opens the session with its MCP token,
    // but it holds only what this run was delivered before it: nothing. This composition's
    // sources are committed to it once its prompt-sent receipt is written (`run`); a send that
    // fails or stays unconfirmed leaves it as it was.
    let grant = grants.prepare(Grant {
        delivered: Some(Vec::new()),
        ..grant_record.clone()
    })?;
    let mcp = grant.mcp(
        &request.bridge,
        &request.record,
        &request.via,
        request.project.as_deref(),
    )?;
    let mut options = mode.options.as_object().cloned().unwrap_or_default();
    if let Some(model) = selected
        .model
        .as_ref()
        .and_then(|model| model.model.as_ref())
    {
        options.insert("model".into(), Value::String(model.clone()));
    }
    if let Some(effort) = selected
        .model
        .as_ref()
        .and_then(|model| model.effort.as_ref())
    {
        options.insert("effort".into(), Value::String(effort.clone()));
    }
    // Per-invocation exclusion of the runtime's external behavioural configuration (MARS
    // `mars/options.exclude`): what the request names, else this server's default.
    let exclude = exclusions(request.provenance.constraints.as_ref())?;
    if !exclude.is_empty() {
        options.insert("exclude".into(), serde_json::json!(exclude));
    }
    request
        .meta
        .insert("mars/options".into(), Value::Object(options));
    request.meta.insert("mars/mcp".into(), mcp.statement);
    let run = RunSpec {
        instance: start
            .execution
            .clone()
            .expect("the complete start has an execution"),
        placement: selected.placement.clone(),
        cwd: workspace.clone(),
        mcp_servers: mcp.servers,
        meta: request.meta,
        open_timeout: request.open_timeout,
        cleanup_timeout: request.cleanup_timeout,
    };
    let tooling = super::tooling::Facts {
        backend: selected.placement.runtime.clone(),
        workspace: workspace.clone(),
        mcp_servers: run.mcp_servers.clone(),
        requested_model: run
            .meta
            .get("mars/options")
            .and_then(|options| options.get("model"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        consent: Value::Null,
        contract: backend.get("contract").cloned(),
        execution_mode: mode.record.clone(),
        disciplines: Vec::new(),
        local: selected.placement.node == super::LOCAL,
        windows: if selected.placement.node == super::LOCAL {
            cfg!(windows)
        } else {
            offer
                .facts
                .as_ref()
                .and_then(|facts| facts.get("flavour"))
                .and_then(Value::as_str)
                == Some("windows")
        },
    };
    let node_denies = offer
        .facts
        .as_ref()
        .and_then(|facts| facts.get(super::tooling::NODE_DENY_FACT))
        .and_then(Value::as_bool)
        == Some(true);
    // THE MODEL SENT TO, read from the start as recorded (`prompt::model_sent_to`).
    let model = super::prompt::model_sent_to(start.detail.as_ref());
    let window = (
        model.clone(),
        served_context(&offer.capacity, &selected.placement.runtime, model.as_deref())
            .map(|served| (served, "served"))
            .or_else(|| context_window(backend, model.as_deref()).map(|most| (most, "model"))),
    );
    Ok(PreparedDispatch {
        task: None,
        observed: super::observe::Observed::default(),
        window,
        charge,
        said_work: None,
        said_deadline: None,
        node_denies,
        tooling,
        start,
        binding,
        placement: selected.placement.clone(),
        workspace,
        grant,
        run,
        admission,
        grant_record,
        corpus: request.corpus,
        continuity_previous: request.continuity_previous,
        resumed_from: request.resumed_from,
        after_start_steps: request.after_start_steps,
        replacement_allowed,
    })
}

/// THE CONTEXT WINDOW THE RUNTIME'S CATALOGUE RECORDS for `model` (`contextWindow` of its row in
/// `modelCatalogue.models`, by id or alias, as `GET /api/execution` shows it); `None` when no
/// model is known or the catalogue says nothing.
pub fn context_window(backend: &Value, model: Option<&str>) -> Option<u64> {
    let model = model.filter(|model| !model.is_empty())?;
    backend
        .get("modelCatalogue")
        .and_then(|catalogue| catalogue.get("models"))
        .and_then(Value::as_array)?
        .iter()
        .find(|row| {
            row.get("id").and_then(Value::as_str) == Some(model)
                || row
                    .get("aliases")
                    .and_then(Value::as_array)
                    .is_some_and(|aliases| aliases.iter().any(|a| a.as_str() == Some(model)))
        })
        .and_then(|row| row.get("contextWindow"))
        .and_then(|window| {
            window
                .as_u64()
                .or_else(|| window.as_f64().filter(|w| *w > 0.0).map(|w| w as u64))
        })
}

/// THE CONTEXT A LOCAL MODEL IS SERVED AT, where MARS's capacity reading reports it
/// (`local.servers[].models[].contextLoaded`: Ollama's loaded `context_length`, LM Studio's
/// `loaded_context_length`). A local server serves a model at its loaded context -- often far
/// below the model's maximum -- and silently drops what does not fit, so this, when known, is
/// the window a prompt is judged against (`web.dispatch._served_context`).
pub fn served_context(capacity: &Value, runtime: &str, model: Option<&str>) -> Option<u64> {
    let model = model.filter(|model| !model.is_empty())?;
    capacity
        .get(runtime)?
        .get("local")?
        .get("servers")?
        .as_array()?
        .iter()
        .filter_map(|server| server.get("models").and_then(Value::as_array))
        .flatten()
        .filter(|row| row.get("id").and_then(Value::as_str) == Some(model))
        .filter_map(|row| row.get("contextLoaded").and_then(Value::as_u64))
        .filter(|loaded| *loaded > 0)
        .min()
}

/// What a runtime may be asked to leave out for one invocation (MARS `mars/options.exclude`).
pub const EXCLUDABLE: [&str; 7] = [
    "memory",
    "hooks",
    "goals",
    "account_connectors",
    "user_skills",
    "bundled_skills",
    "project_instructions",
];

/// What a Mentis-launched run leaves out when its request says nothing (`constraints.exclude_config`
/// absent): the user's persistent and user-level behavioural configuration -- a runtime's own
/// memory, hooks, goals, account-provided connectors and user skills -- which Mentis's own
/// record, governance and tools stand in for. Repository instructions and a runtime's bundled
/// skills are kept unless named.
pub const DEFAULT_EXCLUDE: [&str; 5] = ["memory", "hooks", "goals", "account_connectors", "user_skills"];

/// The exclusions for one invocation: `constraints.exclude_config` (a list of [`EXCLUDABLE`]
/// names; an empty list excludes nothing), else [`DEFAULT_EXCLUDE`]. Anything else refuses.
pub fn exclusions(constraints: Option<&Py>) -> Result<Vec<String>, String> {
    let Some(given) = constraints.and_then(|said| said.get("exclude_config")) else {
        return Ok(DEFAULT_EXCLUDE.iter().map(|name| (*name).to_owned()).collect());
    };
    let Py::List(items) = given else {
        return Err("constraints.exclude_config is a list of names".into());
    };
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let name = item
            .as_str()
            .ok_or("constraints.exclude_config holds names only")?;
        if !EXCLUDABLE.contains(&name) {
            return Err(format!(
                "constraints.exclude_config: {name:?} is not one of {}",
                EXCLUDABLE.join(", ")
            ));
        }
        if !out.iter().any(|seen| seen == name) {
            out.push(name.to_owned());
        }
    }
    Ok(out)
}

/// `selection_inputs`: the selector's account (`Selection.inputs`) under Python's names, with the
/// node placement beside it under its own (`placement`, `placements`).
fn selection_inputs(selected: &selection::Decision) -> Result<Py, String> {
    let native = to_py(selected)?;
    let mut inputs = selected.account.clone();
    for (name, from) in [
        ("placement", "placement"),
        ("placements", "considered"),
        ("because", "because"),
        ("preferred_runtime", "preferred_runtime"),
        ("preferred_used", "preferred_used"),
    ] {
        inputs.set(name, native.get(from).cloned().unwrap_or(Py::None));
    }
    // The node it was placed on, as it stood (distributed execution, 2026-12-06).
    if selected.node_facts.is_object() {
        inputs.set("node", super::evidence::json_to_py(&selected.node_facts));
    }
    Ok(inputs)
}

/// The start's `selection`: the node placement, and the need, every candidate with its verdict and
/// outcome and any recommendation, as Python records them (`inputs["selection"]`).
fn selection_record(selected: &selection::Decision) -> Result<Py, String> {
    let mut record = to_py(selected)?;
    if let Some(Py::Dict(account)) = selected.account.get("selection") {
        for (name, value) in account {
            record.set(name, value.clone());
        }
    }
    Ok(record)
}

fn runtime_binding(
    identity: &StartIdentity,
    runtime: &str,
    declaration: &str,
) -> Result<ActRecord, String> {
    if runtime.is_empty() || declaration.is_empty() {
        return Err("a participant-default binding needs its runtime and declaration".into());
    }
    Ok(ActRecord {
        id: fresh_operation_id(),
        at: identity.at,
        actor: identity.participant.clone(),
        act: "runtime-bound".into(),
        conversation: Some(identity.conversation.clone()),
        turn: Some(identity.turn.clone()),
        caused_by: Some(identity.request.clone()),
        about: Some(Py::List(vec![Py::str(&identity.request)])),
        because: Some(format!("bound to runtime {runtime} (participant-default)")),
        detail: Some(pyjson::dict([
            ("runtime", Py::str(runtime)),
            ("source", Py::str("participant-default")),
            ("declaration", Py::str(declaration)),
        ])),
        ..ActRecord::default()
    })
}

fn active_from(start: &ActRecord) -> Result<ActiveExecution, String> {
    let detail = match start.detail.as_ref() {
        Some(Py::Dict(fields)) => fields,
        _ => return Err("the composed start has no detail object".into()),
    };
    let persona = detail
        .iter()
        .find(|(key, _)| key == "persona")
        .and_then(|(_, value)| value.as_str())
        .map(str::to_owned);
    Ok(ActiveExecution {
        reference: start
            .execution
            .clone()
            .ok_or("the composed start has no execution")?,
        participant: start.actor.clone(),
        conversation: start.conversation.clone(),
        runtime: start.runtime.clone(),
        persona,
        for_expectation: start.caused_by.clone(),
    })
}

/// What a start that never ran had asked for (`requested`): Python's four, and the execution node
/// the request named, as a refusal before selection records it.
fn requested(start: &ActRecord) -> Py {
    let detail = start.detail.as_ref();
    let mut out = pyjson::dict([
        (
            "runtime",
            detail
                .and_then(|detail| detail.get("requested_runtime"))
                .cloned()
                .unwrap_or(Py::None),
        ),
        (
            "model",
            detail
                .and_then(|detail| detail.get("requested_model"))
                .cloned()
                .unwrap_or(Py::None),
        ),
        (
            "effort",
            detail
                .and_then(|detail| detail.get("requested_effort"))
                .cloned()
                .unwrap_or(Py::None),
        ),
        (
            "requires",
            detail
                .and_then(|detail| detail.get("requires"))
                .cloned()
                .unwrap_or_else(|| Py::List(Vec::new())),
        ),
    ]);
    if let Some(node) = detail
        .and_then(|detail| detail.get("requested_node"))
        .filter(|node| node.truthy())
    {
        out.set("node", node.clone());
    }
    out
}

fn fresh_operation_id() -> String {
    let uuid =
        crate::session_grant::uuid4().unwrap_or_else(|_| format!("{:032x}", now().to_bits()));
    format!("opr-{}", uuid.replace('-', ""))
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

fn to_py(value: &impl serde::Serialize) -> Result<Py, String> {
    let text = serde_json::to_string(value)
        .map_err(|error| format!("native production evidence is not JSON: {error}"))?;
    pyjson::loads(&text).ok_or_else(|| "native production evidence is not Python JSON".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mars::{LOCAL, NodeOffer};
    use serde_json::json;

    fn request(workspace: PathBuf) -> Request {
        Request {
            identity: StartIdentity {
                id: "opr-native-production".into(),
                at: 1_796_300_000.0,
                participant: "ent-agent".into(),
                conversation: "ent-conversation".into(),
                turn: "ent-turn".into(),
                request: "opr-request".into(),
                execution: "exe-native-production".into(),
                runtime: String::new(),
                because: "native production selection".into(),
            },
            decision: StartDecision {
                authority: pyjson::dict([
                    ("scope", Py::str("worker")),
                    ("organising", Py::List(Vec::new())),
                ]),
                reused: false,
                continuity: Vec::new(),
                requested_runtime: Some("claude".into()),
                requested_model: None,
                selected_model: None,
                requested_effort: None,
                selected_effort: None,
                effective_model: None,
                provider: None,
                runtime_chosen_by_caller: true,
                runtime_source: Some("request".into()),
                runtime_binding: Some("opr-request".into()),
                model_chosen_by_caller: false,
                selection_inputs: pyjson::dict([]),
                selection_because: "pending native selection".into(),
            },
            context: StartContext::default(),
            selection: selection::Request {
                runtime: Some("claude".into()),
                ..selection::Request::default()
            },
            declared_workspace: None,
            local_workspace: Some(workspace),
            execution_mode: None,
            request_by_owner: true,
            grant: GrantContext::Ordinary,
            delivered: vec!["ent-governance".into()],
            bridge: "mentis-mcp".into(),
            corpus: "corpus-native".into(),
            record: "brain".into(),
            via: "http://127.0.0.1:8760".into(),
            project: None,
            meta: Map::new(),
            open_timeout: Duration::from_secs(20),
            cleanup_timeout: Duration::from_secs(2),
            continuity_previous: crate::mars::continuity::Previous::default(),
            resumed_from: false,
            after_start_steps: Vec::new(),
            provenance: Default::default(),
        }
    }

    fn offer() -> NodeOffer {
        NodeOffer {
            node: LOCAL.into(),
            generation: 7,
            facts: None,
            backends: vec![json!({
                "id": "claude",
                "available": true,
                "capabilities": ["call_mentis_tools"],
                "contract": {"execution_modes": {
                    "default": "sandboxed",
                    "modes": {"sandboxed": {"state": "supported", "mechanism": "workspace-write"}}
                }}
            })],
            capacity: json!({"claude": {"state": "available"}}),
            backends_error: None,
            capacity_error: None,
        }
    }

    #[test]
    fn one_owner_selects_and_builds_the_start_grant_mcp_and_open_spec() {
        let workspace =
            std::env::temp_dir().join(format!("mentis-native-production-{}", std::process::id()));
        std::fs::create_dir_all(&workspace).unwrap();
        let grants = NativeGrants::default();
        let mut request = request(workspace.clone());
        request.context.persona = Some("ent-persona".into());
        let prepared = compose(&[offer()], &grants, request).unwrap();
        assert_eq!(prepared.placement.node, LOCAL);
        assert_eq!(prepared.placement.runtime, "claude");
        assert_eq!(prepared.start.runtime.as_deref(), Some("claude"));
        assert_eq!(prepared.run.placement, prepared.placement);
        assert_eq!(prepared.run.cwd, prepared.workspace);
        assert_eq!(prepared.run.mcp_servers.len(), 1);
        // A request that says nothing about it carries the default exclusions (DEFAULT_EXCLUDE).
        assert_eq!(prepared.run.meta["mars/options"], json!({"exclude": DEFAULT_EXCLUDE}));
        assert!(prepared.run.meta["mars/mcp"].is_object());
        assert_eq!(
            active_from(&prepared.start).unwrap().persona.as_deref(),
            Some("ent-persona")
        );
        let detail = prepared.start.detail.as_ref().unwrap();
        assert_eq!(
            detail.get("workspace").and_then(Py::as_str),
            Some(prepared.workspace.as_str())
        );
        assert_eq!(
            detail.get("selected_runtime").and_then(Py::as_str),
            Some("claude")
        );
        drop(prepared);
        std::fs::remove_dir_all(workspace).unwrap();
    }

    #[test]
    fn before_start_evidence_keeps_the_authored_constraints() {
        let workspace = std::env::temp_dir();
        let grants = NativeGrants::default();
        let mut authored_request = request(workspace);
        authored_request.context.requires = vec!["call_mentis_tools".into()];
        let prepared = compose(&[offer()], &grants, authored_request).unwrap();
        assert_eq!(
            requested(&prepared.start),
            pyjson::dict([
                ("runtime", Py::str("claude")),
                ("model", Py::None),
                ("effort", Py::None),
                ("requires", Py::List(vec![Py::str("call_mentis_tools")])),
            ])
        );
        assert!(prepared.replacement_allowed);

        let grants = NativeGrants::default();
        let mut fixed = request(std::env::temp_dir());
        fixed.selection.node = Some(LOCAL.into());
        let fixed = compose(&[offer()], &grants, fixed).unwrap();
        assert!(
            !fixed.replacement_allowed,
            "a node the request fixed is never substituted"
        );
    }

    #[test]
    fn a_drain_hold_retains_the_exact_start_without_its_capability() {
        let grants = NativeGrants::default();
        let prepared = compose(&[offer()], &grants, request(std::env::temp_dir())).unwrap();
        let drain = super::super::drain::DrainSnapshot {
            id: "drain-native".into(),
            since: 1_796_300_300.0,
            by: "ent-owner".into(),
            reason: "deployment".into(),
            phase: super::super::drain::Phase::Stopping,
            expires_at: 1_796_300_900.0,
            lasts: Duration::from_secs(600),
            extended: 0,
            held_starts: 1,
            children_admitted: 0,
        };
        let hold = hold_record(&prepared.start, &drain, Some("the words"), None).unwrap();
        assert_eq!(hold.act, super::super::holds::HELD);
        assert_eq!(hold.caused_by, prepared.start.caused_by);
        let dispatch = hold.detail.unwrap().get("dispatch").cloned().unwrap();
        assert_eq!(dispatch.get("runtime").and_then(Py::as_str), Some("claude"));
        assert_eq!(
            dispatch.get("expectation").and_then(Py::as_str),
            Some("opr-request")
        );
        assert!(
            !dispatch.dumps().contains("capability"),
            "an inert durable hold never stores its dropped door secret"
        );
        assert!(dispatch.get("deadline_s").is_none(), "no deadline was said");
    }

    /// `dispatch[].deadline_s` reaches MARS as `mars/limits.hard_s` (`agents_perform`), only
    /// where a positive number was said, and a held start keeps it as said for its release.
    #[test]
    fn a_said_deadline_is_the_sessions_hard_limit_and_a_hold_keeps_it() {
        let grants = NativeGrants::default();
        let said = |deadline: Option<Py>| super::super::handoff::CallerSaid {
            deadline_s: deadline,
            ..Default::default()
        };
        let prepared = compose(&[offer()], &grants, request(std::env::temp_dir()))
            .unwrap()
            .with_said_deadline(&said(Some(Py::int(120))));
        assert_eq!(prepared.run.meta["mars/limits"], json!({"hard_s": 120.0}));
        assert_eq!(prepared.said_deadline, Some(Py::int(120)));
        let drain = super::super::drain::DrainSnapshot {
            id: "drain-native".into(),
            since: 1_796_300_300.0,
            by: "ent-owner".into(),
            reason: "deployment".into(),
            phase: super::super::drain::Phase::Draining,
            expires_at: 1_796_300_900.0,
            lasts: Duration::from_secs(600),
            extended: 0,
            held_starts: 1,
            children_admitted: 0,
        };
        let hold =
            hold_record(&prepared.start, &drain, None, prepared.said_deadline.as_ref()).unwrap();
        let dispatch = hold.detail.unwrap().get("dispatch").cloned().unwrap();
        assert_eq!(dispatch.get("deadline_s"), Some(&Py::int(120)));

        for (deadline, hard_s) in [
            (None, None),
            (Some(Py::None), None),
            (Some(Py::int(0)), None),
            (Some(Py::int(-5)), None),
            (Some(Py::str("120")), None),
            (Some(Py::Bool(false)), None),
            (Some(Py::Bool(true)), Some(json!({"hard_s": 1.0}))),
            (Some(Py::Float(2.5)), Some(json!({"hard_s": 2.5}))),
            (Some(Py::Float(f64::INFINITY)), None),
        ] {
            // One grant per execution: each case composes under its own registry.
            let grants = NativeGrants::default();
            let prepared = compose(&[offer()], &grants, request(std::env::temp_dir()))
                .unwrap()
                .with_said_deadline(&said(deadline.clone()));
            assert_eq!(
                prepared.run.meta.get("mars/limits").cloned(),
                hard_s,
                "deadline_s {deadline:?}"
            );
        }
    }
}

#[cfg(test)]
mod exclusion_tests {
    use super::*;
    use mentis_record::pyjson::Py;

    fn said(value: Py) -> Py {
        Py::Dict(vec![("exclude_config".into(), value)])
    }

    #[test]
    fn a_request_that_says_nothing_gets_the_default_and_one_that_names_gets_exactly_that() {
        assert_eq!(exclusions(None).unwrap(), DEFAULT_EXCLUDE.map(String::from).to_vec());
        assert_eq!(exclusions(Some(&Py::Dict(vec![]))).unwrap().len(), DEFAULT_EXCLUDE.len());
        assert!(exclusions(Some(&said(Py::List(vec![])))).unwrap().is_empty());
        let named = said(Py::List(vec![Py::str("project_instructions"), Py::str("memory"), Py::str("memory")]));
        assert_eq!(exclusions(Some(&named)).unwrap(), vec!["project_instructions", "memory"]);
    }

    #[test]
    fn an_unknown_name_or_a_non_list_is_refused() {
        assert!(exclusions(Some(&said(Py::str("memory")))).is_err());
        let wrong = said(Py::List(vec![Py::str("plugins")]));
        assert!(exclusions(Some(&wrong)).unwrap_err().contains("plugins"));
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    /// The window a prompt is judged against is the catalogue's for the model the run is sent
    /// to, by id or alias, and nothing is invented where the catalogue says nothing.
    #[test]
    fn the_context_window_is_the_catalogue_s_for_the_model_sent_to() {
        let backend = serde_json::json!({"id": "codex", "modelCatalogue": {"models": [
            {"id": "llama3.2", "contextWindow": 4096, "aliases": ["local-small"]},
            {"id": "gpt-5", "contextWindow": 400000.0},
            {"id": "unsaid"},
        ]}});
        assert_eq!(context_window(&backend, Some("llama3.2")), Some(4096));
        assert_eq!(context_window(&backend, Some("local-small")), Some(4096));
        assert_eq!(context_window(&backend, Some("gpt-5")), Some(400_000));
        assert_eq!(context_window(&backend, Some("unsaid")), None);
        assert_eq!(context_window(&backend, Some("absent")), None);
        assert_eq!(context_window(&backend, None), None);
        assert_eq!(context_window(&serde_json::json!({"id": "x"}), Some("llama3.2")), None);
    }

    /// A local model is judged at the context it is SERVED at, when MARS reports it.
    #[test]
    fn a_local_model_is_judged_at_its_served_context() {
        let capacity = serde_json::json!({"local": {"backend": "local", "local": {"servers": [
            {"name": "ollama", "models": [
                {"id": "qwen2.5:7b", "contextLength": 32768, "contextLoaded": 4096},
                {"id": "idle", "contextLength": 8192, "contextLoaded": null}]},
            {"name": "lmstudio", "reachable": false}]}}});
        assert_eq!(served_context(&capacity, "local", Some("qwen2.5:7b")), Some(4096));
        assert_eq!(served_context(&capacity, "local", Some("idle")), None, "not loaded: not served");
        assert_eq!(served_context(&capacity, "codex", Some("qwen2.5:7b")), None);
        assert_eq!(served_context(&capacity, "local", None), None);
        assert_eq!(served_context(&serde_json::json!({}), "local", Some("qwen2.5:7b")), None);
    }
}
