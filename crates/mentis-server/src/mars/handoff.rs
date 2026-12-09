//! Record-derived composition at the native production hand-off.
//!
//! The hand-off names one durable expectation. Launch infrastructure is supplied by the server,
//! while every fact that can change placement, authority, workspace, or execution mode comes from
//! [`super::admission`] and is fenced again by the durable start.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py};
use mentis_record::write::Writer;
use serde_json::{Map, Value};

use crate::front::native_grants::NativeGrants;

use super::NodeOffer;
use super::admission::{self, Authored};
use super::production::{self, GrantContext, PreparedDispatch};
use super::prompt;
use super::selection;
use super::start::{StartContext, StartDecision, StartIdentity};

/// Server-owned launch inputs. None of these may choose policy or placement.
pub struct Environment<'a> {
    pub root: &'a Path,
    pub workspace: &'a Path,
    pub offers: &'a [NodeOffer],
    pub history: Option<&'a selection::History>,
    pub grants: &'a NativeGrants,
    pub bridge: &'a str,
    pub via: &'a str,
    pub project: Option<&'a str>,
    pub meta: Map<String, Value>,
    pub open_timeout: Duration,
    pub cleanup_timeout: Duration,
    /// True only for the record's explicit resume path, never an inferred retry.
    pub resumed_from: Option<&'a str>,
    /// The runs this process holds live, as the owner's capacity policy counts them.
    pub live: Vec<super::capacity_policy::Live>,
}

/// What the caller of a dispatch says beside the request it names (`dispatch_soon`'s
/// keywords). None of it can change placement, authority, workspace or mode: those are the
/// record's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CallerSaid {
    /// Why the start says it was dispatched.
    pub because: Option<String>,
    /// The words the run is told as its task, where they are more than the request's post (what
    /// the same person already has being carried, a choice's own words).
    pub work: Option<String>,
    /// What governing and recorded material is matched against, where it is not those words.
    pub question: Option<String>,
    /// The ask's `dispatch[].deadline_s`, as sent (`dispatch_soon`'s `deadline_s`): absent when
    /// the author named none. Only [`CallerSaid::hard_s`] reads it as a limit.
    pub deadline_s: Option<Py>,
}

impl CallerSaid {
    /// The run's `mars/limits.hard_s`, as `agents_perform` reads `deadline_s`: a positive `int`
    /// or `float` (a `bool` is an `int` there, so `true` is one second); anything else, or none,
    /// sets no deadline. A value no finite float holds sets none either (Python's `float()` of it
    /// raised before the session opened).
    pub fn hard_s(&self) -> Option<f64> {
        let seconds = match self.deadline_s.as_ref()? {
            Py::Bool(true) => 1.0,
            Py::Int(digits) => digits.parse::<f64>().ok()?,
            Py::Float(value) => *value,
            _ => return None,
        };
        (seconds.is_finite() && seconds > 0.0).then_some(seconds)
    }

    fn said(value: Option<&String>) -> Option<&str> {
        value
            .map(String::as_str)
            .filter(|words| !words.trim().is_empty())
    }
}

pub struct Prepared {
    pub authored: Authored,
    /// What was composed as governing this run, for its delivery record. Always composed: a
    /// dispatch whose governance could not be composed is refused (delivery-fix F5).
    pub governance: Option<super::governance::Composed>,
    pub prompt: prompt::Composition,
    pub dispatch: PreparedDispatch,
}

/// The instants the caller holds from before the hand-off began (`detail.timing`, as Python's
/// dispatch clock names them): when the dispatch was asked for, when it began, and when the
/// execution nodes' offers had been read. Epoch seconds; absent where the caller has none.
#[derive(Clone, Copy, Debug, Default)]
pub struct Asked {
    pub triggered_at: Option<f64>,
    pub dispatch_began: Option<f64>,
    pub offers_read: Option<f64>,
}

/// Compose a fresh native run from the request's current durable facts.
pub fn compose(
    writer: &Writer,
    expectation: impl Into<String>,
    environment: Environment<'_>,
) -> Result<Prepared, String> {
    compose_timed(writer, expectation, environment, Asked::default())
}

/// [`compose`], with the caller's own instants recorded in the start's `timing`.
pub fn compose_timed(
    writer: &Writer,
    expectation: impl Into<String>,
    environment: Environment<'_>,
    asked: Asked,
) -> Result<Prepared, String> {
    let said = CallerSaid::default();
    compose_said(writer, expectation, environment, asked, &said)
}

/// [`compose_timed`], with what the caller says of this dispatch.
pub fn compose_said(
    writer: &Writer,
    expectation: impl Into<String>,
    environment: Environment<'_>,
    asked: Asked,
    said: &CallerSaid,
) -> Result<Prepared, String> {
    compose_with_objects(writer, expectation, environment, asked, said, None)
}

/// [`compose_said`], with what the engine said of the object references the request's asking
/// Turns carry, read before any job (`objectref::prepare`).
pub fn compose_with_objects(
    writer: &Writer,
    expectation: impl Into<String>,
    environment: Environment<'_>,
    asked: Asked,
    said: &CallerSaid,
    objects: Option<crate::objectref::Prepared>,
) -> Result<Prepared, String> {
    let composing = now();
    let authored = admission::read_with_objects(writer, environment.root, expectation, objects.clone())?;
    let admission_read = now();
    if authored.resumed_from.as_deref() != environment.resumed_from {
        return Err("the native continuation hand-off does not match the record's unconsumed work-resumed act".into());
    }
    let previous = super::continuity::previous(
        writer,
        &authored.expectation,
        &authored.participant,
        environment.offers,
    )?;
    let run = fresh_id("opr")?;
    let execution = crate::session_grant::uuid4()
        .map_err(|error| format!("a native execution id could not be made: {error}"))?;
    let (declared_workspace, work_node) = placed_where(&authored)?;
    let grant = authored
        .managed
        .clone()
        .map_or(GrantContext::Ordinary, GrantContext::Managed);
    let recorded_default = (authored.runtime_source.as_deref() == Some("participant-default"))
        .then(|| {
            Some((
                authored.runtime.clone()?,
                authored.runtime_declaration.clone().unwrap_or_default(),
                authored.runtime_binding.clone(),
            ))
        })
        .flatten();
    let fresh_default = authored.runtime_default.as_ref().and_then(|declared| {
        Some((
            declared.runtime.clone()?,
            declared.declaration.clone(),
            None,
        ))
    });
    // A RECORDED default that is the reviewed work's runtime has yielded already; a fresh one is
    // judged first, and yields only if it could have bound (`resolve_runtime`, `yield_to_review`).
    let yields = |runtime: &String| {
        authored.review_default_yields && authored.avoid_runtime.as_ref() == Some(runtime)
    };
    let recorded_yields = recorded_default
        .as_ref()
        .is_some_and(|(runtime, _, _)| yields(runtime));
    let preference = if recorded_yields {
        None
    } else {
        recorded_default.or(fresh_default)
    };
    let fixed_runtime = if authored.runtime_source.as_deref() == Some("participant-default") {
        None
    } else {
        authored.runtime.clone()
    };
    let yielded_recorded_default =
        authored.runtime_source.as_deref() == Some("participant-default") && preference.is_none();
    let initial_runtime_source = if yielded_recorded_default {
        Some("auto".into())
    } else {
        authored.runtime_source.clone()
    };
    let initial_runtime_binding = if yielded_recorded_default {
        None
    } else {
        authored.runtime_binding.clone()
    };
    // THE WORK'S TIER ROUTING NOW (`dispatch.routing_now`, the default tier filled): selection
    // reads the need and the tier from it, and composition adds what selection decided of it.
    let routed = super::provenance::routing_now(
        writer,
        &authored.expectation,
        authored.routing.as_ref(),
        authored.persona.as_deref(),
        authored.repository.as_ref(),
    )?;
    let (need, work_requirements) = need_of(&routed);
    // THE START SAYS THEM as selection read them: the recorded ones, or what an older record's
    // routing implies (`work_req`).
    let requirements = work_requirements.clone();
    let mut request = production::Request {
        identity: StartIdentity {
            id: run,
            at: now(),
            participant: authored.participant.clone(),
            conversation: authored.conversation.clone(),
            turn: authored.turn.clone(),
            request: authored.expectation.clone(),
            execution,
            runtime: String::new(),
            // Why the caller says it dispatches this; else what the record says of a restart or
            // a resumption; else Python's own words for a start nobody gave a reason for
            // (`dispatch._started`).
            because: match (
                CallerSaid::said(said.because.as_ref()),
                authored.restarted.as_ref(),
                authored.resume_words.as_ref(),
            ) {
                (Some(because), _, _) => because.to_owned(),
                (None, Some(restarted), _) => restarted.because.clone(),
                (None, None, Some(resumed)) => resumed.because.clone(),
                (None, None, None) => "this work was dispatched here".into(),
            },
        },
        decision: StartDecision {
            authority: authored.authority.clone(),
            reused: false,
            // A NEW EXECUTION HANDLE, as Python's summon says of one it did not reuse. Whether the
            // runtime SESSION continues an earlier one is the end act's `continuity`.
            continuity: vec!["started fresh".into()],
            requested_runtime: fixed_runtime.clone(),
            requested_model: authored.model.clone(),
            selected_model: None,
            requested_effort: authored.effort.clone(),
            selected_effort: None,
            effective_model: None,
            provider: None,
            runtime_chosen_by_caller: fixed_runtime.is_some(),
            runtime_source: initial_runtime_source.clone(),
            runtime_binding: initial_runtime_binding,
            model_chosen_by_caller: authored.model.is_some(),
            selection_inputs: Py::Dict(Vec::new()),
            selection_because: "pending native node and runtime selection".into(),
        },
        context: StartContext {
            admission: Some(authored.projection.clone()),
            persona: authored.persona.clone(),
            requires: authored.requires.clone(),
            routing: Some(routed.clone()),
            requirements,
            requested_node: authored.node.clone(),
            ..StartContext::default()
        },
        selection: selection::Request {
            node: authored.node.clone(),
            runtime: fixed_runtime,
            avoid_runtime: authored.avoid_runtime.clone(),
            preferred_runtime: preference.as_ref().map(|(runtime, _, _)| runtime.clone()),
            preference_basis: preference
                .as_ref()
                .map(|(_, declaration, _)| declaration.clone()),
            preference_existing_binding: preference.and_then(|(_, _, binding)| binding),
            requires: enforced_requires(
                &authored.requires,
                authored.consent_asks,
                authored.execution_mode.as_ref(),
            ),
            repository: declared_workspace.clone(),
            consent_workspaces: authored.consent_workspaces.clone(),
            work_node,
            model: authored.model.clone(),
            effort: authored.effort.clone(),
            need: Some(need),
            tier: routed
                .get("required_tier")
                .and_then(Py::as_str)
                .map(str::to_owned),
            tier_sources: routed
                .get("tier_sources")
                .and_then(Py::as_list)
                .into_iter()
                .flatten()
                .filter_map(Py::as_str)
                .map(str::to_owned)
                .collect(),
            requirements: work_requirements
                .and_then(|requirements| serde_json::from_str(&requirements.dumps()).ok()),
            standing: authored.standing.clone(),
            holds: authored.quota_holds.clone(),
            auth_holds: authored.auth_holds.clone(),
            capacity_policy: authored.capacity_policy.clone(),
            live: environment.live.clone(),
            evidence: authored.evidence.clone(),
            exploratory: authored.exploratory,
            prefer: previous.placement.clone(),
            review: authored.review.then(|| selection::Review {
                said: authored.review_said.clone(),
                author: authored.avoid_runtime.clone(),
                yields: authored.review_default_yields,
                yielded: yielded_recorded_default,
                source: initial_runtime_source.clone(),
            }),
            ..selection::Request::default()
        },
        declared_workspace,
        local_workspace: Some(PathBuf::from(environment.workspace)),
        execution_mode: authored.execution_mode.clone(),
        request_by_owner: authored.by_owner,
        grant,
        // What the prompt delivers, filled in once it is composed (after the start's instant).
        delivered: Vec::new(),
        bridge: environment.bridge.to_owned(),
        corpus: serving_brain(&authored, writer)?,
        record: environment.root.to_string_lossy().into_owned(),
        via: environment.via.to_owned(),
        project: environment.project.map(str::to_owned),
        meta: environment.meta,
        open_timeout: environment.open_timeout,
        cleanup_timeout: environment.cleanup_timeout,
        continuity_previous: previous,
        resumed_from: environment.resumed_from.is_some(),
        after_start_steps: Vec::new(),
        provenance: super::provenance::said(writer, authored.constraints.as_ref())?,
    };
    // WHAT WAS BOUND, for a refusal after it (`requested` on `delivery-failed`).
    let bound = Bound {
        source: request.decision.runtime_source.clone(),
        routing: request.context.routing.clone(),
    };
    let selection_started = now();
    let selected = match production::select_dispatch(
        environment.offers,
        &request.selection,
        environment.history,
    ) {
        Ok(selected) => selected,
        Err(refusal) => {
            let _ = record_before_start_failure(
                writer,
                &authored,
                Some(&bound),
                "selection-or-summon",
                &refusal,
            );
            return Err(refusal);
        }
    };
    // WHERE THE TIME WENT BEFORE THE START (`detail.timing`): Python's names where the instant
    // means the same thing, and this dispatcher's own steps under `steps`. The run's end adds the
    // boundary's and MARS's (`evidence::timing_facts`).
    let began = asked.dispatch_began.unwrap_or(composing);
    let mut steps = Vec::new();
    if let Some(at) = asked.offers_read {
        steps.push(("offers_read".to_owned(), Py::Float(at)));
    }
    steps.push(("admission_read".to_owned(), Py::Float(admission_read)));
    let selection_done = now();
    // THE START'S OWN INSTANT, taken once its decisions are made, as Python marks
    // `started_recorded` and then records the act (`dispatch._started_act`). The native start is
    // committed later, at the first-send gate, with this instant.
    let started_recorded = super::later(selection_done);
    request.identity.at = super::later(started_recorded);
    // COMPOSITION, after the start's instant as in Python (`composition_began`, `composed`; the
    // lifecycle adds `payload_built` once consent is in the payload). It reads only the admitted
    // request, so its place changes nothing it says. Native composition renders governing
    // material in the same pass: there is no separate condensation step to time. These steps go
    // to the end act, as Python's do (they come after its start was recorded).
    let composition_began = super::later(request.identity.at);
    let mut after_start = vec![("composition_began".to_owned(), Py::Float(composition_began))];
    if let Some(widened) = authored.workflow_widened.as_deref() {
        let because = format!("PermissionError: {widened}");
        let _ =
            record_before_start_failure(writer, &authored, None, "workflow-authority", &because);
        return Err(because);
    }
    // REQUIRED INFORMATION HOLDS THE START (delivery correction A-4): an item the work was handed
    // as `required` that its run cannot read refuses this start, recorded and retryable. Asked
    // at every start and continuation, since admission reads it each time (A-6).
    if let Some(missing) = authored.required_missing.as_deref() {
        return Err(refuse_start(
            writer,
            &authored,
            None,
            "required-information",
            &format!("PermissionError: {missing}"),
        ));
    }
    // THE CALLER'S WORDS stand for the request's post on a first run only: a resumed or a
    // restarted run is told the record's words for that, and a managed exchange its own
    // question. Admission's facts, and the fence the start re-reads, are untouched.
    let first = authored.resumed_from.is_none()
        && authored.restarted.is_none()
        && authored.managed.is_none();
    let work = CallerSaid::said(said.work.as_ref()).filter(|_| first);
    let question = CallerSaid::said(said.question.as_ref())
        .filter(|_| authored.managed.is_none())
        .or(work);
    let told = |words: Option<&str>| match words {
        Some(words) => {
            let mut told = authored.clone();
            told.work = words.to_owned();
            Cow::Owned(told)
        }
        None => Cow::Borrowed(&authored),
    };
    // WHAT GOVERNS THE RUN, composed once: the prompt says it, the grant names it and the delivery
    // record keeps it. A composition that fails refuses the start (delivery-fix F5): nothing is
    // sent, the reason is recorded under the request, and its next dispatch is a fresh run. The
    // governing material is never rendered some other way, without the levels it was placed at.
    let governance = match super::governance::compose(
        writer,
        environment.root,
        &told(question),
        objects.as_ref(),
    ) {
        Ok(composed) => {
            if let Some(why) = composed.knowledge_unread.as_deref() {
                eprintln!(
                    "native dispatch of {}: what the Brain knows about this work is not in its prompt ({why})",
                    authored.expectation
                );
            }
            composed
        }
        Err(why) => {
            return Err(refuse_start(
                writer,
                &authored,
                Some(&bound),
                COMPOSITION,
                &format!(
                    "what governs this work could not be composed, so the run was not started: {why}"
                ),
            ));
        }
    };
    // WHAT IT MAY READ, offered for what the composition delivered, not the admission's read.
    let mut prompted = told(work);
    prompted.to_mut().offered = governance.offered.clone();
    prompted.to_mut().objects = governance.objects.clone();
    prompted.to_mut().offered_refs = governance.offered_refs.clone();
    // WHAT NOBODY HAS ESTABLISHED THIS RUNTIME CAN DO is told to the run asked to do it, after
    // what it may read and before its permissions, as Python tells it (#1268).
    if let Some(note) = unconfirmed_note(&selected) {
        prompted.to_mut().offered.push_str(&note);
    }
    // WHERE IT RUNS AND HOW IT REACHES MENTIS, now that the node is chosen (delivery correction
    // A1/R2): capability, said in "# What this run may do" apart from its authority.
    prompted.to_mut().runs_on = prompt::runs_on(Some(&selected.placement.node), environment.via);
    let prompt = match prompt::compose_with(&prompted, &governance) {
        Ok(prompt) => prompt,
        Err(error) => {
            let _ = record_before_start_failure(
                writer,
                &authored,
                Some(&bound),
                "selection-or-summon",
                &error,
            );
            return Err(error);
        }
    };
    // WHAT THIS RUN IS PLANNED TO BE GIVEN, for its start (observability only: nothing of the
    // prompt is built from it).
    let observed = super::observe::Observed {
        delivered: prompt.delivered.clone(),
        full: Some(prompt.full_manifest.clone()),
        continuation: prompt.continuation_manifest.clone(),
        plan: Some(super::observe::delivery_plan(
            &governance,
            &prompted,
            question.unwrap_or(authored.work.as_str()),
            &prompt,
        )),
    };
    let composed = super::later(composition_began);
    after_start.push(("composed".to_owned(), Py::Float(composed)));
    request.delivered = prompt.delivered.clone();
    request.after_start_steps = after_start;
    request.context.timing = Some(pyjson::dict([
        (
            "triggered_at",
            Py::Float(asked.triggered_at.unwrap_or(began)),
        ),
        ("dispatch_began", Py::Float(began)),
        ("steps", Py::Dict(steps)),
        ("selection_started", Py::Float(selection_started)),
        ("selection_done", Py::Float(selection_done)),
        ("started_recorded", Py::Float(started_recorded)),
    ]));
    let disciplines = delivered_disciplines(&authored);
    let resolving_execution_mode = request.execution_mode.is_some();
    let dispatch = match production::compose_decided(
        environment.offers,
        environment.grants,
        request,
        selected,
    ) {
        Ok(dispatch) => dispatch
            .with_disciplines(disciplines)
            .with_said_work(said.work.clone())
            .with_task(prompt.task.clone())
            .with_observed(observed)
            .with_said_deadline(said),
        Err(error) => {
            let (stage, because) =
                if resolving_execution_mode && super::mode::is_resolution_refusal(&error) {
                    ("execution-mode", format!("PermissionError: {error}"))
                } else {
                    ("selection-or-summon", error.clone())
                };
            let _ = record_before_start_failure(writer, &authored, Some(&bound), stage, &because);
            return Err(error);
        }
    };
    if let Some(refusal) = dispatch.node_refusal(writer)? {
        let _ = record_before_start_failure(
            writer,
            &authored,
            Some(&bound),
            "selection-or-summon",
            &refusal,
        );
        return Err(refusal);
    }
    Ok(Prepared {
        authored,
        governance: Some(governance),
        prompt,
        dispatch,
    })
}

/// The capabilities the work requires that the chosen runtime is not established to have
/// (`selection.inputs["unconfirmed"]`), as the run is told them.
fn unconfirmed_note(selected: &selection::Decision) -> Option<String> {
    let runtime = &selected.placement.runtime;
    let key = super::chooser::key_of(&selected.placement.node, runtime);
    let unsure: Vec<&str> = selected
        .account
        .get("unconfirmed")?
        .get(&key)?
        .as_list()?
        .iter()
        .filter_map(Py::as_str)
        .collect();
    (!unsure.is_empty()).then(|| {
        format!(
            "\n\n---\nThis work needs {}, and whether this runtime ({runtime}) can do that has \
             not been established. Try it. If you cannot, say so plainly and do not report the \
             work as done; a reviewer records the verdict as incomplete with `lacks` naming what \
             was missing.",
            unsure.join(", ")
        )
    })
}

/// What a run of this work needs of a model (`dispatch.need_of`), and the requirements that say
/// so: the recorded ones, with review and authority-sensitive work forced and the Workflow's
/// default and an advisory tier as floors; for work recorded before requirements existed, exactly
/// the tier it resolves to.
fn need_of(routed: &Py) -> (super::model::Need, Option<Py>) {
    let recorded = routed.get("requirements").filter(|r| r.is_dict());
    let work = recorded
        .cloned()
        .or_else(|| crate::requirements::from_routing(Some(routed)));
    let forced: Vec<&str> = ["review", "authority_sensitive"]
        .into_iter()
        .filter(|name| routed.get(name).is_some_and(Py::truthy))
        .collect();
    let text = |name: &str| routed.get(name).and_then(Py::as_str);
    let need = if recorded.is_some() {
        let need = crate::requirements::need(
            recorded,
            &forced,
            &[
                ("workflow_default", text("workflow_default_tier")),
                ("advisory", text("advisory_tier")),
            ],
        );
        super::model::Need {
            level: need.level,
            open: need.open,
            soft: need.soft,
            sources: need.sources,
        }
    } else {
        let mut sources: Vec<String> = routed
            .get("tier_sources")
            .and_then(Py::as_list)
            .into_iter()
            .flatten()
            .filter_map(Py::as_str)
            .map(str::to_owned)
            .collect();
        if sources.is_empty() {
            sources.push("default".into());
        }
        let mut need = text("required_tier")
            .and_then(super::chooser::need_of_tier)
            .or_else(|| super::chooser::need_of_tier("coding"))
            .expect("the default tier is a tier");
        need.soft = sources.iter().any(|source| source == "default");
        need.sources = sources;
        need
    };
    (need, work)
}

/// The Disciplines the run is delivered, with the tools each names (`tooling.for_run`).
fn delivered_disciplines(authored: &Authored) -> Vec<super::tooling::Discipline> {
    authored
        .governing
        .iter()
        .filter(|component| component.governs && component.kind == "discipline")
        .map(|component| {
            let body: serde_json::Value =
                serde_json::from_str(&component.body.dumps()).unwrap_or_default();
            super::tooling::Discipline {
                id: component.id.clone(),
                name: body.get("name").cloned().unwrap_or_default(),
                tools: body
                    .get("tools")
                    .and_then(serde_json::Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
            }
        })
        .collect()
}

/// What selection requires of a runtime: what the request requires, and, where the work's
/// consent asks or refuses anything, a runtime that enforces it (`chooser::ENFORCE_CONSENT`,
/// R1.1: never one MARS reports runs tools of its own unasked), for a named runtime and an
/// automatic choice alike. The owner's own unrestricted host execution asks nothing, so it
/// needs none.
pub(crate) fn enforced_requires(
    requires: &[String],
    consent_asks: bool,
    execution_mode: Option<&super::mode::Selection>,
) -> Vec<String> {
    let mut requires = requires.to_vec();
    let host_by_owner =
        execution_mode.is_some_and(|selection| selection.mode == super::mode::UNRESTRICTED_HOST);
    let enforce = super::chooser::ENFORCE_CONSENT;
    if consent_asks && !host_by_owner && !requires.iter().any(|name| name == enforce) {
        requires.push(enforce.to_owned());
    }
    requires
}

/// The runtime binding and tier routing a refusal after binding records.
pub(crate) struct Bound {
    source: Option<String>,
    routing: Option<Py>,
}

/// The stage a start refused because what governs it could not be composed is recorded at.
pub(crate) const COMPOSITION: &str = "composition";

/// REFUSE THIS START WITH A RECORDED REASON (delivery-fix F5, and the hold for required
/// information that cannot be read): nothing is sent; a `delivery-failed` before any execution
/// started is written under the request, naming `stage` and saying `reason` (its `because` and
/// its detail's `reason`), as every other before-start refusal is; and the request stays
/// retryable, since that failure spends the hand-off and its next dispatch is a fresh run. What
/// it returns is the dispatch's error: the reason, and, where the record refused the failure,
/// that it was not recorded.
pub(crate) fn refuse_start(
    writer: &Writer,
    authored: &Authored,
    bound: Option<&Bound>,
    stage: &str,
    reason: &str,
) -> String {
    match record_before_start_failure(writer, authored, bound, stage, reason) {
        Ok(_) => reason.to_owned(),
        Err(why) => format!("{reason} (the refusal was not recorded: {why})"),
    }
}

fn record_before_start_failure(
    writer: &Writer,
    authored: &Authored,
    bound: Option<&Bound>,
    stage: &str,
    error: &str,
) -> Result<mentis_record::write::Appended, String> {
    let failure_id = fresh_id("opr")?;
    let requested = pyjson::dict([
        (
            "runtime",
            authored.runtime.clone().map_or(Py::None, Py::str),
        ),
        ("model", authored.model.clone().map_or(Py::None, Py::str)),
        ("effort", authored.effort.clone().map_or(Py::None, Py::str)),
        (
            "requires",
            Py::List(authored.requires.iter().cloned().map(Py::str).collect()),
        ),
    ]);
    let mut requested = requested;
    if let Some(node) = authored.node.as_deref() {
        requested.set("node", Py::str(node));
    }
    if let Some(bound) = bound {
        requested.set("runtime_source", Py::opt_str(bound.source.as_deref()));
        if let Some(routing) = bound.routing.as_ref() {
            requested.set("routing", routing.clone());
        }
    }
    let record = super::failure::record(
        super::failure::FailureIdentity {
            id: failure_id,
            at: now(),
            participant: authored.participant.clone(),
            conversation: authored.conversation.clone(),
            turn: authored.turn.clone(),
            request: authored.expectation.clone(),
        },
        stage,
        error,
        requested,
        None,
        String::new(),
    )?;
    super::failure::BeforeStartFailure::new(writer.clone(), authored.expectation.clone(), record)
        .commit()
}

fn serving_brain(authored: &Authored, writer: &Writer) -> Result<String, String> {
    match authored.managed.as_ref() {
        Some(frozen) => frozen
            .get("brain")
            .and_then(Py::as_str)
            .filter(|brain| !brain.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "the managed request does not name its serving Brain".into()),
        None => Ok(writer.corpus_id().to_owned()),
    }
}

/// The repository directory the run is placed by, and the node it is kept on: the request's own
/// repository; else where the Work it continues is (`admission::WorkPlace`, distaccept E-15).
fn placed_where(
    authored: &admission::Authored,
) -> Result<(Option<String>, Option<selection::WorkNode>), String> {
    if let Some(own) = declared_workspace(authored.repository.as_ref())? {
        return Ok((Some(own), None));
    }
    Ok(match &authored.inherited {
        None => (None, None),
        Some(admission::WorkPlace::Declared { repository, .. }) => {
            (declared_workspace(Some(repository))?, None)
        }
        Some(admission::WorkPlace::Ran {
            workspace,
            node,
            run,
        }) => (
            Some(workspace.clone()),
            Some(selection::WorkNode {
                node: node.clone(),
                why: format!(
                    "the Work this continues last ran in {workspace:?} on execution node {node} \
                     (run {run}): its continuation runs there"
                ),
            }),
        ),
    })
}

fn declared_workspace(repository: Option<&Py>) -> Result<Option<String>, String> {
    let value = match repository {
        None | Some(Py::None | Py::Bool(false)) => None,
        Some(Py::Str(path)) => Some(path.clone()),
        Some(Py::Dict(_)) => repository
            .and_then(|value| value.get("path"))
            .and_then(Py::as_str)
            .map(str::to_owned),
        Some(_) => None,
    };
    if value.as_deref() == Some("") {
        return Err("the request declares an empty repository directory".into());
    }
    Ok(value)
}

fn fresh_id(prefix: &str) -> Result<String, String> {
    let uuid = crate::session_grant::uuid4()
        .map_err(|error| format!("a native record id could not be made: {error}"))?;
    Ok(format!("{prefix}-{}", uuid.replace('-', "")))
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

#[cfg(test)]
mod enforce_tests {
    use super::*;

    #[test]
    fn work_whose_consent_asks_requires_a_runtime_that_enforces_it_unless_the_owner_chose_host() {
        let base = vec!["build_ui".to_owned()];
        assert_eq!(
            enforced_requires(&base, true, None),
            ["build_ui", "enforce_consent"]
        );
        assert_eq!(enforced_requires(&base, false, None), ["build_ui"]);
        let mode = |name: &str| super::super::mode::Selection {
            mode: name.into(),
            ack: None,
            selected_by: None,
            request: "exp".into(),
            by_owner: true,
        };
        assert_eq!(
            enforced_requires(&base, true, Some(&mode("unrestricted-host"))),
            ["build_ui"]
        );
        assert_eq!(
            enforced_requires(&base, true, Some(&mode("sandboxed"))),
            ["build_ui", "enforce_consent"]
        );
        let already = vec!["enforce_consent".to_owned()];
        assert_eq!(enforced_requires(&already, true, None), ["enforce_consent"]);
    }
}
