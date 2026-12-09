//! Contract-complete run-end records derived from retained native ACP evidence.
//!
//! This does not post a reply and never claims completion. A successful caller first commits or
//! identifies the one reply Turn, then supplies it here. Unknown provider/model/effort observations
//! stay explicit `null` with reasons; they are not inferred from what was requested. Tool evidence
//! retains id/title/status metadata, native workers, and open-at-end state, and reasoning text is
//! counted rather than recorded. Full usage and telemetry parity matches Python's dispatch oracle.

use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::ActRecord;
use serde_json::{Map, Value};

use super::{DeliveryState, NativeOutcome, TimedUpdate};

const WORKER_FACTS: &[&str] = &[
    "description",
    "requested_model",
    "agent_type",
    "agent_id",
    "model",
    "elapsed_s",
    "duration_ms",
    "tool_calls",
    "context_tokens",
    "event",
    "count",
];

const TURN_USAGE_FACTS: &[&str] = &[
    "tokens",
    "tokens_cover",
    "by_model",
    "cost",
    "context",
    "how",
];

#[derive(Clone, Debug)]
pub struct EndIdentity {
    actor: String,
    conversation: String,
    request_turn: String,
    request: String,
    start: String,
    started_at: Option<f64>,
    instance: String,
    runtime: String,
    node: String,
    requested_model: Py,
    selected_model: Py,
    effective_model: Py,
    requested_effort: Py,
    selected_effort: Py,
    provider: Py,
    field_sources: Py,
    routing: Option<Py>,
    timing: Option<Py>,
    returned_artifacts: Vec<String>,
    respond_unclaimed: Option<Py>,
    /// When the dispatcher had the run's outcome back (`timing.ended`, Python's
    /// `clock.mark("ended")` after `agents_perform` returns): before the end act's own instant.
    ended_at: Option<f64>,
    after_start_steps: Vec<(String, Py)>,
}

#[derive(Clone, Debug)]
pub struct Boundary {
    pub id: String,
    pub at: f64,
}

pub fn collected_text(outcome: &NativeOutcome) -> String {
    Measured::from(outcome).text
}

impl EndIdentity {
    pub fn from_start(start: &ActRecord) -> Result<Self, String> {
        if start.act != "execution-started" || start.id.is_empty() {
            return Err("native end evidence needs its execution-started act".into());
        }
        let detail = object(start.detail.as_ref(), "execution-started detail")?;
        let node = match get(detail, "node") {
            None | Some(Py::None) => super::LOCAL.into(),
            Some(Py::Str(node)) if !node.is_empty() => node.clone(),
            Some(_) => return Err("execution-started detail.node must be a node name".into()),
        };
        let requested_model = get(detail, "requested_model").cloned().unwrap_or(Py::None);
        let selected_model = get(detail, "selected_model")
            .cloned()
            .unwrap_or_else(|| requested_model.clone());
        let effective_model = get(detail, "effective_model")
            .cloned()
            .filter(|v| !matches!(v, Py::None))
            .unwrap_or_else(|| selected_model.clone());
        let requested_effort = get(detail, "requested_effort").cloned().unwrap_or(Py::None);
        let selected_effort = get(detail, "selected_effort")
            .cloned()
            .unwrap_or_else(|| requested_effort.clone());
        let provider = get(detail, "provider").cloned().unwrap_or(Py::None);
        let field_sources = extract_field_sources(detail);
        let routing = get(detail, "routing").filter(|v| v.truthy()).cloned();
        let timing = get(detail, "timing")
            .filter(|v| matches!(v, Py::Dict(_)))
            .cloned();
        let started_at = (start.at.is_finite() && start.at > 0.0).then_some(start.at);
        Ok(EndIdentity {
            actor: required(&start.actor, "start.actor")?.into(),
            conversation: required_opt(start.conversation.as_deref(), "start.conversation")?.into(),
            request_turn: required_opt(start.turn.as_deref(), "start.turn")?.into(),
            request: required_opt(start.caused_by.as_deref(), "start.caused_by")?.into(),
            start: start.id.clone(),
            started_at,
            instance: required_opt(start.execution.as_deref(), "start.execution")?.into(),
            runtime: required_opt(start.runtime.as_deref(), "start.runtime")?.into(),
            node,
            requested_model,
            selected_model,
            effective_model,
            requested_effort,
            selected_effort,
            provider,
            field_sources,
            routing,
            timing,
            returned_artifacts: Vec::new(),
            respond_unclaimed: None,
            ended_at: None,
            after_start_steps: Vec::new(),
        })
    }

    pub fn with_returned_artifacts(mut self, artifacts: Vec<String>) -> Self {
        self.returned_artifacts = artifacts;
        self
    }

    pub fn with_after_start_steps(mut self, steps: Vec<(String, Py)>) -> Self {
        self.after_start_steps = steps;
        self
    }

    pub fn with_ended_at(mut self, ended_at: f64) -> Self {
        self.ended_at = ended_at.is_finite().then_some(ended_at);
        self
    }

    pub fn with_respond_unclaimed(mut self, unclaimed: Option<Py>) -> Self {
        self.respond_unclaimed = unclaimed;
        self
    }

    pub fn returned(
        &self,
        boundary: Boundary,
        reply_turn: impl Into<String>,
        response_owner: impl Into<String>,
        outcome: &NativeOutcome,
        continuity: Option<&super::continuity::Decision>,
    ) -> Result<ActRecord, String> {
        let reply_turn = reply_turn.into();
        let response_owner = response_owner.into();
        if boundary.id.is_empty() || !boundary.at.is_finite() {
            return Err("a native returned boundary needs its id and finite clock".into());
        }
        if reply_turn.is_empty() || response_owner.is_empty() {
            return Err("result-returned needs its reply Turn and response owner".into());
        }
        if !reported_done(outcome) {
            return Err(
                "a native outcome that was not supplied and reported done ends as delivery-failed"
                    .into(),
            );
        }
        self.matches(outcome)?;
        let measured = Measured::from(outcome);
        let said = measured.text.trim();
        let started = is_started(outcome);
        let usage = outcome_usage(outcome);
        let tooling = tooling_summary(outcome);
        let (obs_model, obs_model_how, obs_model_why_not) =
            observed_model_facts(&usage, tooling.as_ref());
        let (obs_effort, obs_effort_why_not) = observed_effort_facts();
        let obs_provider = self.observed_provider(&obs_model);
        let ev = self.build_runtime_evidence(outcome, boundary.at, tooling, continuity);
        let incomplete = incomplete_of(&ev);
        let notes = build_notes(&self.runtime, outcome.session.as_deref(), started);
        let stopped_notes: Vec<Py> = notes
            .iter()
            .filter(|n| {
                n.as_str()
                    .is_some_and(|s| s.starts_with("process stopped by Mentis"))
            })
            .cloned()
            .collect();
        let is_respond = response_owner == "respond";
        let inspected = super::outcome::inspect(said);
        let unclaimed = if is_respond {
            self.respond_unclaimed.clone()
        } else if inspected.claim.is_none() {
            inspected
                .unclaimed
                .map(|u| dict([("kind", Py::str(u.kind)), ("why", Py::str(u.why))]))
        } else {
            None
        };
        let exit_unapplied = if is_respond {
            inspected.claim.map(|c| {
                dict([
                    ("kind", Py::str("respond-owned")),
                    ("reply_turn", Py::str(&reply_turn)),
                    ("result", Py::str(&c.result)),
                    ("summary", Py::str(&c.summary)),
                    (
                        "why",
                        Py::str(
                            "the exit outcome claim was not applied because an accepted respond owns this run's answer and outcome; the exit text is retained as evidence",
                        ),
                    ),
                ])
            })
        } else {
            None
        };
        let (collected_py, collected_chars) = if measured.text.is_empty() {
            (Py::None, Py::None)
        } else {
            (
                Py::str(&measured.text),
                Py::int(measured.text.chars().count()),
            )
        };

        let mut detail = Py::Dict(Vec::new());
        if let Some(unclaimed) = unclaimed {
            detail.set("outcome_unclaimed", unclaimed);
        }
        if !stopped_notes.is_empty() {
            detail.set("process_stopped", Py::List(stopped_notes));
        }
        if let Some(inc) = incomplete {
            detail.set("incomplete", inc);
            detail.set("returned_incomplete", Py::Bool(true));
        }
        if let Some(dropped) = events_dropped(outcome) {
            detail.set("events_dropped", dropped);
        }
        if is_respond && !said.is_empty() {
            detail.set("final_text", collected_py.clone());
            detail.set(
                "final_text_why",
                Py::str(
                    "the run printed this at exit after it had already answered through `respond`; it is kept as evidence of how the run ended and is NOT a second answer",
                ),
            );
        }
        detail.set("requested_model", self.requested_model.clone());
        detail.set("requested_effort", self.requested_effort.clone());
        detail.set("reasoning_items", Py::int(measured.reasoning_items));
        detail.set("tool_calls", Py::List(measured.tool_calls.clone()));
        detail.set("tool_calls_observable", Py::Bool(started));
        observed_facts(&self.instance, outcome, &mut detail);
        if let Some(audit) = audit_facts(outcome) {
            detail.set("audit", audit);
        }
        if !matches!(&ev, Py::Dict(fields) if fields.is_empty()) {
            detail.set("runtime_evidence", ev);
        }
        detail.set(
            "timing",
            timing_facts(
                self.timing.as_ref(),
                &self.after_start_steps,
                &measured,
                outcome,
                self.ended_at.unwrap_or(boundary.at),
            ),
        );
        if let Some(continuity) = continuity {
            for (key, value) in super::continuity::returned_facts(continuity, outcome) {
                detail.set(key, value);
            }
        } else if let Some(session) = runtime_session_facts(outcome, &self.runtime) {
            detail.set("runtime_session", session);
        }
        detail.set("observed_model", obs_model);
        detail.set("observed_model_how", obs_model_how);
        detail.set("observed_model_why_not", obs_model_why_not);
        detail.set("observed_effort", obs_effort);
        detail.set("observed_effort_why_not", obs_effort_why_not);
        detail.set(
            "session_ref",
            outcome
                .session
                .as_deref()
                .filter(|s| !s.is_empty())
                .map_or(Py::None, Py::str),
        );
        detail.set("observed_provider", obs_provider);
        detail.set(
            "observed_provider_how",
            Py::str(
                "looked up in the local catalogue by the observed model slug; no runtime reports the provider that served a run",
            ),
        );
        for (k, v) in &usage {
            if matches!(v, Value::Number(_) | Value::String(_) | Value::Bool(_)) {
                detail.set(k, json_to_py(v));
            }
        }
        apply_usage_facts(&mut detail, &usage, &measured);
        detail.set("run", Py::str(&self.start));
        detail.set("request", Py::str(&self.request));
        detail.set("request_turn", Py::str(&self.request_turn));
        detail.set("reply_turn", Py::str(&reply_turn));
        detail.set("response_owner", Py::str(&response_owner));
        detail.set("collected_text", collected_py);
        detail.set("collected_text_format", Py::str("work-outcome-reported-v1"));
        detail.set("collected_text_chars", collected_chars);
        detail.set("terminal", Py::str("reported_done"));
        detail.set(
            "exit_code",
            backend_exit_code(outcome).map_or(Py::None, Py::int),
        );
        detail.set("timed_out", Py::Bool(false));
        detail.set("error", Py::None);
        detail.set("notes", Py::List(notes));
        detail.set(
            "returned_artifacts",
            Py::List(self.returned_artifacts.iter().map(Py::str).collect()),
        );
        if let Some(exit_unapplied) = exit_unapplied {
            detail.set("exit_outcome_unapplied", exit_unapplied);
        }

        let because = if is_respond {
            "the run reported; it had already answered, so this records how it ended and what it last said"
        } else {
            "the run reported and this is what it said"
        };

        Ok(ActRecord {
            id: boundary.id,
            at: boundary.at,
            actor: self.actor.clone(),
            act: "result-returned".into(),
            conversation: Some(self.conversation.clone()),
            turn: Some(reply_turn),
            execution: Some(self.instance.clone()),
            runtime: Some(self.runtime.clone()),
            caused_by: Some(self.start.clone()),
            because: Some(because.into()),
            detail: Some(detail),
            ..ActRecord::default()
        })
    }

    pub fn failed(
        &self,
        boundary: Boundary,
        outcome: &NativeOutcome,
        continuity: Option<&super::continuity::Decision>,
    ) -> Result<ActRecord, String> {
        self.failed_with_answer(boundary, None, None, outcome, continuity)
    }

    pub fn failed_answered(
        &self,
        boundary: Boundary,
        reply_turn: impl Into<String>,
        response_owner: impl Into<String>,
        outcome: &NativeOutcome,
        continuity: Option<&super::continuity::Decision>,
    ) -> Result<ActRecord, String> {
        self.failed_with_answer(
            boundary,
            Some(reply_turn.into()),
            Some(response_owner.into()),
            outcome,
            continuity,
        )
    }

    fn failed_with_answer(
        &self,
        boundary: Boundary,
        reply_turn: Option<String>,
        response_owner: Option<String>,
        outcome: &NativeOutcome,
        continuity: Option<&super::continuity::Decision>,
    ) -> Result<ActRecord, String> {
        if boundary.id.is_empty() || !boundary.at.is_finite() {
            return Err("a native failed boundary needs its id and finite clock".into());
        }
        self.matches(outcome)?;
        let measured = Measured::from(outcome);
        let said = measured.text.trim();
        let started = is_started(outcome);
        let usage = outcome_usage(outcome);
        let tooling = tooling_summary(outcome);
        let terminal = failed_terminal(outcome);
        let timed_out = is_timed_out(outcome);
        let exit_code = backend_exit_code(outcome);
        let error_str = failed_error_string(outcome, terminal);
        let notes = build_notes(&self.runtime, outcome.session.as_deref(), started);
        let ev = self.build_runtime_evidence(outcome, boundary.at, tooling, continuity);
        let inspected = super::outcome::inspect(said);
        let unclaimed = if reply_turn.is_some() {
            self.respond_unclaimed.clone()
        } else {
            inspected
                .unclaimed
                .map(|u| dict([("kind", Py::str(u.kind)), ("why", Py::str(u.why))]))
        };
        let exit_unapplied = if let Some(ans) = reply_turn.as_deref() {
            inspected.claim.map(|c| {
                dict([
                    ("kind", Py::str("respond-owned")),
                    ("reply_turn", Py::str(ans)),
                    ("result", Py::str(&c.result)),
                    ("summary", Py::str(&c.summary)),
                    (
                        "why",
                        Py::str(
                            "the exit outcome claim was not applied because an accepted respond owns this run's answer and outcome; the exit text is retained as evidence",
                        ),
                    ),
                ])
            })
        } else {
            None
        };
        let terminated = self.terminated_by_facts(outcome, &measured, boundary.at);
        let classified = option_failure(&ev, &self.field_sources);
        let (collected_py, collected_chars) = if measured.text.is_empty() {
            (Py::None, Py::None)
        } else {
            (
                Py::str(&measured.text),
                Py::int(measured.text.chars().count()),
            )
        };

        let mut detail = dict([
            ("run", Py::str(&self.start)),
            ("request", Py::str(&self.request)),
            ("request_turn", Py::str(&self.request_turn)),
            (
                "reply_turn",
                reply_turn.as_deref().map_or(Py::None, Py::str),
            ),
            (
                "response_owner",
                response_owner.as_deref().map_or(Py::None, Py::str),
            ),
            ("collected_text", collected_py),
            ("collected_text_format", Py::str("work-outcome-reported-v1")),
            ("collected_text_chars", collected_chars),
            ("terminal", Py::str(terminal)),
            ("exit_code", exit_code.map_or(Py::None, Py::int)),
            ("timed_out", Py::Bool(timed_out)),
            ("error", error_str.as_deref().map_or(Py::None, Py::str)),
            ("notes", Py::List(notes)),
            (
                "returned_artifacts",
                Py::List(self.returned_artifacts.iter().map(Py::str).collect()),
            ),
        ]);
        if let Some(exit_unapplied) = exit_unapplied {
            detail.set("exit_outcome_unapplied", exit_unapplied);
        }
        if let Some(unclaimed) = unclaimed {
            detail.set("outcome_unclaimed", unclaimed);
        }
        if let Some((term_dict, _)) = &terminated {
            detail.set("terminated_by", term_dict.clone());
        }
        if let Some(dropped) = events_dropped(outcome) {
            detail.set("events_dropped", dropped);
        }
        detail.set("requested_effort", self.requested_effort.clone());
        detail.set("reasoning_items", Py::int(measured.reasoning_items));
        detail.set(
            "selected",
            dict([
                ("runtime", Py::str(&self.runtime)),
                ("model", self.selected_model.clone()),
                ("effort", self.selected_effort.clone()),
            ]),
        );
        detail.set("field_sources", self.field_sources.clone());
        if let Some(routing) = &self.routing {
            detail.set("routing", routing.clone());
        }
        if let Some(classified) = classified {
            detail.set("failure_classification", Py::str(classified));
        }
        if let Some(audit) = audit_facts(outcome) {
            detail.set("audit", audit);
        }
        if !matches!(&ev, Py::Dict(fields) if fields.is_empty()) {
            detail.set("runtime_evidence", ev);
        }
        if !measured.tool_calls.is_empty() {
            detail.set("tool_calls", Py::List(measured.tool_calls.clone()));
        }
        observed_facts(&self.instance, outcome, &mut detail);
        apply_usage_facts(&mut detail, &usage, &measured);
        detail.set(
            "timing",
            timing_facts(
                self.timing.as_ref(),
                &self.after_start_steps,
                &measured,
                outcome,
                self.ended_at.unwrap_or(boundary.at),
            ),
        );
        if let Some(continuity) = continuity {
            for (key, value) in super::continuity::returned_facts(continuity, outcome) {
                detail.set(key, value);
            }
        } else if let Some(session) = runtime_session_facts(outcome, &self.runtime) {
            detail.set("runtime_session", session);
        }

        let exit_repr = exit_code.map_or_else(|| "None".to_owned(), |code| code.to_string());
        let mut why = format!("terminal '{terminal}', exit {exit_repr}");
        if let Some(err) = &error_str {
            why.push_str(": ");
            why.push_str(err);
        } else if said.is_empty() {
            why.push_str(", nothing reported");
        }
        if let Some((_, words)) = &terminated {
            why.push_str("; ");
            why.push_str(words);
        }
        let causes = mentis_ops::evidence::terminal_causes(Some(&why), &detail, &self.start);
        if !causes.is_empty() {
            detail.set("causes", Py::List(causes));
        }

        Ok(ActRecord {
            id: boundary.id,
            at: boundary.at,
            actor: self.actor.clone(),
            act: "delivery-failed".into(),
            conversation: Some(self.conversation.clone()),
            turn: Some(self.request_turn.clone()),
            execution: Some(self.instance.clone()),
            runtime: Some(self.runtime.clone()),
            caused_by: Some(self.start.clone()),
            because: Some(why),
            detail: Some(detail),
            ..ActRecord::default()
        })
    }

    fn matches(&self, outcome: &NativeOutcome) -> Result<(), String> {
        if outcome.instance != self.instance
            || outcome.placement.runtime != self.runtime
            || outcome.placement.node != self.node
        {
            Err("native outcome identity does not match its durable start".into())
        } else {
            Ok(())
        }
    }

    fn observed_provider(&self, obs_model: &Py) -> Py {
        let Some(model) = obs_model.as_str().filter(|s| !s.is_empty()) else {
            return Py::None;
        };
        if self.effective_model.as_str() == Some(model)
            || self.selected_model.as_str() == Some(model)
            || self.requested_model.as_str() == Some(model)
        {
            self.provider.clone()
        } else {
            Py::None
        }
    }

    fn build_runtime_evidence(
        &self,
        outcome: &NativeOutcome,
        ended_at: f64,
        tooling: Option<Py>,
        continuity: Option<&super::continuity::Decision>,
    ) -> Py {
        let mut evidence = Vec::new();
        if let Some(sr) = stop_reason_of(outcome) {
            evidence.push(("stop_reason".into(), Py::str(sr)));
        }
        if let Some((ekind, emsg)) = resolved_error(outcome) {
            evidence.push(("error_kind".into(), Py::str(&ekind)));
            evidence.push(("error".into(), Py::str(&emsg)));
        }
        if let Some(code) = backend_exit_code(outcome) {
            evidence.push(("backend_exit_code".into(), Py::int(code)));
        }
        if let Some(tail) = stderr_tail(outcome) {
            evidence.push(("stderr_tail".into(), Py::str(tail)));
        }
        if let Some(session) = outcome.session.as_deref().filter(|s| !s.is_empty()) {
            evidence.push(("session_id".into(), Py::str(session)));
        }
        if let Some(consent) = consent_applied(outcome) {
            evidence.push(("consent_applied".into(), consent));
        }
        if let Some(tooling) = tooling {
            evidence.push(("tooling".into(), tooling));
        }
        if let Some(config) = runtime_config_facts(outcome) {
            evidence.push(("runtime_config".into(), config));
        }
        if let Some(bg) = background_of(outcome) {
            evidence.push(("background".into(), bg));
        }
        if let Some(ws) = workspace_of(outcome) {
            evidence.push(("workspace".into(), ws));
        }
        // Python's `RunResult.started_at` / `finished_at`: when this run's perform began and when
        // it had finished with MARS. The start's own instant only where the outcome kept none.
        if let Some(started_at) = outcome.clock.started.or(self.started_at) {
            evidence.push(("started_at".into(), Py::Float(started_at)));
            evidence.push((
                "finished_at".into(),
                Py::Float(outcome.clock.finished.unwrap_or(ended_at)),
            ));
        }
        if let Some(seconds) = retry_after_s(outcome) {
            evidence.push(("retry_after_s".into(), Py::Float(seconds)));
            evidence.push(("resets_at".into(), Py::Float(ended_at + seconds)));
        }
        if let Some((opt, offered)) = rejected_option(outcome) {
            evidence.push(("option".into(), Py::str(opt)));
            if let Some(offered) = offered {
                evidence.push(("offered".into(), Py::List(offered)));
            }
        }
        if let Some(rs) = runtime_session_facts(outcome, &self.runtime) {
            evidence.push(("runtime_session".into(), rs));
        }
        if let Some(resumed) = resumed_evidence(outcome, continuity) {
            evidence.push(("resumed".into(), resumed));
        }
        if let Some(mcp) = mcp_summary(outcome) {
            evidence.push(("mcp".into(), mcp));
        }
        if let Some(denied) = denied_actions(outcome) {
            evidence.push(("denied".into(), denied));
        }
        if let Some(conflict) = mcp_conflict(outcome) {
            evidence.push(("mcp_conflict".into(), conflict));
        }
        if let Some(audit) = audit_facts(outcome) {
            evidence.push(("audit".into(), audit));
        }
        Py::Dict(evidence)
    }

    fn terminated_by_facts(
        &self,
        outcome: &NativeOutcome,
        measured: &Measured,
        ended_at: f64,
    ) -> Option<(Py, String)> {
        let (ekind, _) = resolved_error(outcome)?;
        if ekind != "backend_exited" {
            return None;
        }
        let start_idx = measured.raw_calls.len().saturating_sub(3);
        let mut matched: Option<(&ToolCallItem, Vec<String>)> = None;
        for call in &measured.raw_calls[start_idx..] {
            if !matches!(call.status.as_deref(), Some("pending" | "in_progress")) {
                continue;
            }
            let (redacted_title, _) = super::permissions::redact(&call.title);
            let names = killed_names(&redacted_title);
            let hit = hits_runtime(&names, &self.runtime);
            if !hit.is_empty() {
                matched = Some((call, hit));
            }
        }
        let (call, hit) = matched?;
        let (redacted_title, _) = super::permissions::redact(&call.title);
        let command_trunc: String = redacted_title.chars().take(300).collect();
        let names_words = hit
            .iter()
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let cmd_words = command_trunc.replace('\n', " / ");
        let words = format!(
            "likely ended by its own command: it was running `{cmd_words}`, which stops every {names_words} process by name, when its runtime (a {names_words} process) exited; the record holds the command, not its effect. Given the same way, the work may do it again unless it stops only the processes it started (by pid)"
        );
        let found = dict([
            ("execution", Py::str(&self.instance)),
            ("runtime", Py::str(&self.runtime)),
            ("act", Py::None),
            ("actor", Py::None),
            ("command", Py::str(&command_trunc)),
            ("at", Py::Float(ended_at)),
            ("names", Py::List(hit.iter().map(Py::str).collect())),
            ("self", Py::Bool(true)),
            ("seconds_before_exit", Py::Float(0.0)),
            (
                "attribution",
                Py::str(
                    "a recorded command that terminates processes by a name this runtime's process has, run shortly before it exited; the record holds the command, not its effect on this process",
                ),
            ),
        ]);
        Some((found, words))
    }
}

fn extract_field_sources(detail: &[(String, Py)]) -> Py {
    if let Some(Py::Dict(fields)) = get(detail, "field_sources") {
        return Py::Dict(fields.clone());
    }
    if let Some(Py::Dict(prov)) =
        get(detail, "field_provenance").or_else(|| get(detail, "field_binding"))
    {
        let mut sources = Vec::new();
        for (k, v) in prov {
            if let Some(s) = v.get("source").and_then(Py::as_str) {
                sources.push((k.clone(), Py::str(s)));
            }
        }
        return Py::Dict(sources);
    }
    Py::Dict(Vec::new())
}

/// Python's `RunResult.started`: an agent session opened for this run.
/// DELIVERY OBSERVABILITY on the run's end (A-1, O3): the digest of the prompt handed to MARS,
/// kept in memory beside its `prompt-sent` receipt (so a failed receipt write still shows what
/// was sent), and what the run retrieved through Mentis's tools, as the worker door answered it.
fn observed_facts(execution: &str, outcome: &NativeOutcome, detail: &mut Py) {
    if let Some(sent) = outcome.sent.as_ref() {
        detail.set("sent_digest", json_to_py(sent));
    }
    detail.set("retrieval", crate::retrieval::take(execution));
}

pub(crate) fn is_started(outcome: &NativeOutcome) -> bool {
    outcome.opened.is_some()
        || outcome.session.as_deref().is_some_and(|s| !s.is_empty())
        || outcome.delivery.state == DeliveryState::Supplied
}

/// WHAT A RUN'S EVENT BOUNDS DROPPED, when either did, so it is never silent again.
///
/// `retained` counts updates left out of the evidence sample past [`super::NATIVE_EVENT_RETAINED`];
/// those were still folded, so the answer is whole and only the raw sample is partial. `channel`
/// counts updates the front's native queue dropped before the run ever read them
/// ([`super::NATIVE_EVENT_CHANNEL`]): those ARE lost, text included.
fn events_dropped(outcome: &NativeOutcome) -> Option<Py> {
    if outcome.retention_truncated == 0 && outcome.channel_truncated == 0 {
        return None;
    }
    let mut fields = vec![
        ("kept".into(), Py::int(outcome.updates.len())),
        ("folded".into(), Py::int(outcome.folded.observed())),
    ];
    if outcome.retention_truncated > 0 {
        fields.push((
            "retained".into(),
            Py::int(usize::try_from(outcome.retention_truncated).unwrap_or(usize::MAX)),
        ));
        fields.push((
            "retained_why".into(),
            Py::str(
                "past the evidence sample's bound; these updates were folded into what the run said, so only the raw sample is partial",
            ),
        ));
    }
    if outcome.channel_truncated > 0 {
        fields.push((
            "channel".into(),
            Py::int(usize::try_from(outcome.channel_truncated).unwrap_or(usize::MAX)),
        ));
        fields.push((
            "channel_why".into(),
            Py::str(
                "the native event queue was full when they arrived; these updates never reached the run and what they said is lost",
            ),
        ));
    }
    Some(Py::Dict(fields))
}

fn build_notes(runtime: &str, session_id: Option<&str>, started: bool) -> Vec<Py> {
    let first = match session_id.filter(|s| !s.is_empty()) {
        Some(sid) => format!("MARS backend {runtime}, session {sid}"),
        None => format!("MARS backend {runtime}"),
    };
    let mut notes = vec![Py::str(first)];
    if !started {
        notes.push(Py::str("no agent session opened"));
    }
    notes.push(Py::str(
        "`reported` is the agent's own claim and is not evidence that the work happened; verify the artifact",
    ));
    notes
}

fn stop_reason_of(outcome: &NativeOutcome) -> Option<&str> {
    outcome
        .answer
        .as_ref()
        .and_then(|a| {
            a.pointer("/result/stopReason")
                .or_else(|| a.pointer("/result/stop_reason"))
                .or_else(|| a.get("stopReason"))
                .or_else(|| a.get("stop_reason"))
        })
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// WHETHER THE RUN REPORTED (`terminal == "reported_done"`): supplied, no error, and the turn
/// ended its own way (`end_turn`). A turn that stopped otherwise -- cancelled, out of tokens,
/// refused -- did not report, whatever it had said by then.
pub(crate) fn reported_done(outcome: &NativeOutcome) -> bool {
    outcome.delivery.state == DeliveryState::Supplied && failed_terminal(outcome) == "reported_done"
}

fn is_timed_out(outcome: &NativeOutcome) -> bool {
    resolved_error(outcome).is_some_and(|(kind, _)| kind.contains("timeout"))
}

fn failed_terminal(outcome: &NativeOutcome) -> &str {
    if let Some((kind, _)) = resolved_error(outcome) {
        if kind == "interrupted" || kind == "stale_placement" {
            return "interrupted";
        }
        if kind == "cancelled" {
            return "cancelled";
        }
        if kind.contains("timeout") {
            return "stopped_at_deadline";
        }
        return "failed";
    }
    if let Some(sr) = stop_reason_of(outcome) {
        if sr == "end_turn" {
            if outcome.delivery.state == DeliveryState::Supplied {
                return "reported_done";
            }
            return "failed";
        }
        return sr;
    }
    "failed"
}

fn failed_error_string(outcome: &NativeOutcome, terminal: &str) -> Option<String> {
    if let Some((ekind, emsg)) = resolved_error(outcome) {
        let detail = if emsg.is_empty() {
            "MARS gave no detail"
        } else {
            &emsg
        };
        return Some(format!("{ekind}: {detail}"));
    }
    if terminal != "reported_done"
        && let Some(sr) = stop_reason_of(outcome)
        && sr != "end_turn"
    {
        return Some(format!("the turn ended with stop reason '{sr}'"));
    }
    None
}

fn resolved_error(outcome: &NativeOutcome) -> Option<(String, String)> {
    let error = outcome.error.as_ref()?;
    let mars = error_mars_data(outcome);
    let code = error
        .raw
        .as_ref()
        .and_then(|raw| raw.pointer("/error/code").or_else(|| raw.get("code")))
        .and_then(Value::as_i64);
    let kind = if code == Some(-32000) {
        "auth_required".to_owned()
    } else if let Some(k) = mars
        .and_then(|m| m.get("kind"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        k.to_owned()
    } else {
        kind_word(&error.kind)
    };
    let mut message = error.message.clone();
    if code != Some(-32000)
        && let Some(actions) = mars
            .and_then(|m| m.get("deniedActions"))
            .and_then(Value::as_array)
    {
        let mut denied_words = Vec::new();
        for item in actions {
            if let Some(obj) = item.as_object()
                && let Some(action) = obj.get("action").and_then(Value::as_str)
                && !action.is_empty()
            {
                let mut words = action.to_owned();
                if let Some(cmd) = obj.get("command").and_then(Value::as_str) {
                    let trimmed = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !trimmed.is_empty() {
                        let snippet: String = trimmed.chars().take(120).collect();
                        let ellipsis = if trimmed.chars().count() > 120 {
                            "..."
                        } else {
                            ""
                        };
                        words.push_str(&format!(" `{snippet}{ellipsis}`"));
                    }
                }
                if !denied_words.contains(&words) {
                    denied_words.push(words);
                }
            }
        }
        if !denied_words.is_empty() {
            let suffix = format!(" (refused: {})", denied_words.join(", "));
            if !message.ends_with(&suffix) {
                message.push_str(&suffix);
            }
        }
    }
    Some((kind, message))
}

fn error_mars_data(outcome: &NativeOutcome) -> Option<&Map<String, Value>> {
    let raw = outcome.error.as_ref()?.raw.as_ref()?;
    raw.pointer("/error/data/mars")
        .or_else(|| raw.pointer("/data/mars"))
        .or_else(|| raw.pointer("/error/data"))
        .or_else(|| raw.get("data"))
        .and_then(Value::as_object)
}

fn backend_exit_code(outcome: &NativeOutcome) -> Option<i64> {
    let mars = error_mars_data(outcome)?;
    let val = mars.get("exitCode")?;
    if val.is_boolean() {
        return None;
    }
    val.as_i64()
}

fn stderr_tail(outcome: &NativeOutcome) -> Option<String> {
    let mars = error_mars_data(outcome)?;
    let tail = mars.get("stderrTail")?.as_str()?;
    if tail.trim().is_empty() {
        return None;
    }
    let chars: Vec<char> = tail.chars().collect();
    let start = chars.len().saturating_sub(2000);
    let bounded: String = chars[start..].iter().collect();
    let (redacted, _) = super::permissions::redact(&bounded);
    Some(redacted)
}

fn retry_after_s(outcome: &NativeOutcome) -> Option<f64> {
    let raw = outcome.error.as_ref()?.raw.as_ref()?;
    let val = raw
        .pointer("/error/data/mars/retryAfterSeconds")
        .or_else(|| raw.pointer("/data/mars/retryAfterSeconds"))
        .or_else(|| raw.pointer("/error/data/retryAfterSeconds"))
        .or_else(|| raw.pointer("/data/retryAfterSeconds"))?;
    if val.is_boolean() {
        return None;
    }
    val.as_f64().filter(|s| s.is_finite() && *s > 0.0)
}

fn rejected_option(outcome: &NativeOutcome) -> Option<(&str, Option<Vec<Py>>)> {
    let mars = error_mars_data(outcome)?;
    let opt = mars.get("option")?.as_str()?;
    if !matches!(opt, "model" | "effort") {
        return None;
    }
    let offered = mars.get("offered").and_then(Value::as_array).map(|arr| {
        arr.iter()
            .map(|v| match v {
                Value::String(s) => Py::str(s),
                other => Py::str(other.to_string()),
            })
            .collect::<Vec<_>>()
    });
    Some((opt, offered))
}

fn denied_actions(outcome: &NativeOutcome) -> Option<Py> {
    let from_answer = get_meta(&outcome.answer)
        .and_then(|m| m.get("mars/denied"))
        .and_then(Value::as_array);
    let from_error = error_mars_data(outcome)
        .and_then(|m| m.get("deniedActions"))
        .and_then(Value::as_array);
    let actions = from_answer.or(from_error)?;
    let mut out = Vec::new();
    for item in actions.iter().take(20) {
        if let Some(obj) = item.as_object() {
            let mut kept = Vec::new();
            for (k, v) in obj {
                if let Some(s) = v.as_str()
                    && !s.is_empty()
                {
                    let key_trunc: String = k.chars().take(40).collect();
                    let val_trunc: String = s.chars().take(500).collect();
                    kept.push((key_trunc, Py::str(val_trunc)));
                }
            }
            if !kept.is_empty() {
                out.push(Py::Dict(kept));
            }
        }
    }
    (!out.is_empty()).then_some(Py::List(out))
}

fn mcp_conflict(outcome: &NativeOutcome) -> Option<Py> {
    let (ekind, _) = resolved_error(outcome)?;
    if ekind != "mcp_conflict" {
        return None;
    }
    let mut kept = Vec::new();
    if let Some(mars) = error_mars_data(outcome) {
        for key in ["reason", "backend", "server", "file", "field"] {
            if let Some(s) = mars.get(key).and_then(Value::as_str)
                && !s.is_empty()
            {
                let val_trunc: String = s.chars().take(500).collect();
                kept.push((key.to_owned(), Py::str(val_trunc)));
            }
        }
    }
    if kept.is_empty() {
        kept.push(("reason".into(), Py::str("not reported")));
    }
    Some(Py::Dict(kept))
}

fn consent_applied(outcome: &NativeOutcome) -> Option<Py> {
    let meta = get_meta(&outcome.opened)?;
    let consent = meta.get("mars/consent")?.as_object()?;
    Some(json_to_py(&Value::Object(consent.clone())))
}

fn resumed_evidence(
    outcome: &NativeOutcome,
    continuity: Option<&super::continuity::Decision>,
) -> Option<Py> {
    let asked = continuity.is_some_and(|c| c.asked);
    let said = get_meta(&outcome.opened).and_then(|m| m.get("mars/resumed"));
    if !asked && said.is_none() {
        return None;
    }
    if let Some(obj) = said.and_then(Value::as_object) {
        let resumed = obj.get("resumed").and_then(Value::as_bool) == Some(true);
        let why = obj.get("why").and_then(Value::as_str).unwrap_or("");
        Some(dict([
            ("asked", Py::Bool(true)),
            ("resumed", Py::Bool(resumed)),
            ("why", Py::str(why)),
        ]))
    } else if asked {
        Some(dict([
            ("asked", Py::Bool(true)),
            ("resumed", Py::Bool(false)),
            ("why", Py::str("MARS did not say it resumed the session")),
        ]))
    } else {
        None
    }
}

fn background_of(outcome: &NativeOutcome) -> Option<Py> {
    let raw = get_meta(&outcome.answer)?
        .get("mars/background")?
        .as_array()?;
    let out: Vec<Py> = raw
        .iter()
        .filter(|item| item.is_object())
        .map(json_to_py)
        .collect();
    (!out.is_empty()).then_some(Py::List(out))
}

fn workspace_of(outcome: &NativeOutcome) -> Option<Py> {
    let raw = get_meta(&outcome.answer)?
        .get("mars/workspace")?
        .as_array()?;
    let out: Vec<Py> = raw
        .iter()
        .filter(|item| item.is_object())
        .map(json_to_py)
        .collect();
    (!out.is_empty()).then_some(Py::List(out))
}

/// Mentis's own tooling record for the run (`result.tooling`): absent until its session opened.
fn tooling_summary(outcome: &NativeOutcome) -> Option<Py> {
    outcome.tooling.as_ref().map(json_to_py)
}

/// MARS's report of the session's runtime configuration (`_meta["mars/runtime_config"]` on the
/// session's opening answer): the profile, what was applied, what the runtime could not isolate,
/// and any per-invocation exclusions asked for. A session that opened with no report says so.
fn runtime_config_facts(outcome: &NativeOutcome) -> Option<Py> {
    outcome.opened.as_ref()?;
    match get_meta(&outcome.opened).and_then(|meta| meta.get("mars/runtime_config")) {
        Some(report) if report.is_object() => Some(json_to_py(report)),
        _ => Some(dict([
            ("reported", Py::Bool(false)),
            ("why", Py::str("this MARS did not report the session's runtime configuration")),
        ])),
    }
}

fn mcp_summary(outcome: &NativeOutcome) -> Option<Py> {
    // Python sets it once the session opened (`summary(meta.get("mars/mcp"), spec.mcp)`): every
    // dispatched run is given its `mentis` server, so a MARS that reports nothing is said as that.
    outcome.opened.as_ref()?;
    let Some(raw) = get_meta(&outcome.opened)
        .and_then(|meta| meta.get("mars/mcp"))
        .and_then(Value::as_object)
    else {
        return Some(dict([
            ("reported", Py::Bool(false)),
            (
                "why",
                Py::str("this MARS did not report the session's MCP servers"),
            ),
        ]));
    };
    let rows = |key: &str, fields: &[&str]| -> Py {
        let mut out = Vec::new();
        if let Some(arr) = raw.get(key).and_then(Value::as_array) {
            for item in arr {
                if let Some(obj) = item.as_object() {
                    let mut row = Vec::new();
                    for f in fields {
                        if let Some(v) = obj.get(*f)
                            && !v.is_null()
                        {
                            row.push(((*f).to_owned(), json_to_py(v)));
                        }
                    }
                    out.push(Py::Dict(row));
                }
            }
        }
        Py::List(out)
    };
    let mut out = vec![
        ("reported".into(), Py::Bool(true)),
        (
            "enforcement".into(),
            raw.get("enforcement").map_or(Py::None, json_to_py),
        ),
        (
            "given".into(),
            rows(
                "given",
                &["name", "source", "scope", "how", "mentis", "note"],
            ),
        ),
        (
            "excluded".into(),
            rows(
                "excluded",
                &[
                    "name",
                    "scope",
                    "file",
                    "reason",
                    "detail",
                    "replaced_by_client",
                ],
            ),
        ),
        (
            "unavailable".into(),
            rows("unavailable", &["name", "scope", "file", "why"]),
        ),
    ];
    if let Some(also) = raw.get("also_loaded_by_runtime").and_then(Value::as_str) {
        out.push(("also_loaded_by_runtime".into(), Py::str(also)));
    }
    Some(Py::Dict(out))
}

fn option_failure(evidence: &Py, sources: &Py) -> Option<String> {
    let option = evidence.get("option").and_then(Py::as_str)?;
    if !matches!(option, "model" | "effort") {
        return None;
    }
    if sources.get(option).and_then(Py::as_str) != Some("tier") {
        return None;
    }
    Some(format!("{option}_unavailable/catalogue_changed"))
}

fn incomplete_of(evidence: &Py) -> Option<Py> {
    let background: Vec<Py> = evidence
        .get("background")
        .and_then(Py::as_list)
        .map(|items| {
            items
                .iter()
                .filter(|item| matches!(item, Py::Dict(_)))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut uncommitted = Vec::new();
    let mut unverified = Vec::new();
    if let Some(workspaces) = evidence.get("workspace").and_then(Py::as_list) {
        for w in workspaces {
            if !matches!(w, Py::Dict(_)) {
                continue;
            }
            if w.get("truncated_probe").is_some_and(Py::truthy) {
                let reason = w
                    .get("reason")
                    .and_then(Py::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("limit");
                unverified.push(dict([(
                    "why",
                    Py::str(format!("MARS stopped checking work trees ({reason})")),
                )]));
                continue;
            }
            if w.get("error").is_some_and(Py::truthy) && w.get("edited").is_some_and(Py::truthy) {
                let err_str = w
                    .get("error")
                    .and_then(Py::as_str)
                    .unwrap_or_default()
                    .to_owned();
                unverified.push(dict([
                    ("root", w.get("root").cloned().unwrap_or(Py::None)),
                    ("why", Py::str(err_str)),
                ]));
                continue;
            }
            let Some(root) = w.get("root").filter(|r| r.truthy()).cloned() else {
                continue;
            };
            let Some(dirty_list) = w
                .get("dirty")
                .and_then(Py::as_list)
                .filter(|d| !d.is_empty())
            else {
                continue;
            };
            let edited_opt = w.get("edited").and_then(Py::as_list);
            let mut dirty: Vec<Py> = match edited_opt {
                None => dirty_list.to_vec(),
                Some(edited) => dirty_list
                    .iter()
                    .filter(|line| {
                        line.as_str()
                            .is_some_and(|s| is_edited_porcelain_line(s, edited))
                    })
                    .cloned()
                    .collect(),
            };
            if dirty.is_empty()
                && edited_opt.is_some_and(|e| !e.is_empty())
                && w.get("truncated").is_some_and(Py::truthy)
            {
                dirty = dirty_list.to_vec();
            }
            if !dirty.is_empty() {
                let mut row = vec![
                    ("root".into(), root),
                    ("head".into(), w.get("head").cloned().unwrap_or(Py::None)),
                    ("dirty".into(), Py::List(dirty)),
                ];
                if w.get("truncated").is_some_and(Py::truthy) {
                    row.push(("truncated".into(), Py::Bool(true)));
                }
                uncommitted.push(Py::Dict(row));
            }
        }
    }
    if background.is_empty() && uncommitted.is_empty() && unverified.is_empty() {
        return None;
    }
    let mut out = vec![
        ("background".into(), Py::List(background)),
        ("uncommitted".into(), Py::List(uncommitted)),
    ];
    if !unverified.is_empty() {
        out.push(("unverified".into(), Py::List(unverified)));
    }
    Some(Py::Dict(out))
}

fn is_edited_porcelain_line(line: &str, edited: &[Py]) -> bool {
    let rest: String = line.chars().skip(3).collect();
    let sides: Vec<&str> = if rest.contains(" -> ") {
        rest.split(" -> ").collect()
    } else {
        vec![rest.as_str()]
    };
    let paths: Vec<String> = sides
        .into_iter()
        .map(|s| s.trim().trim_matches('"').replace('\\', "/"))
        .filter(|s| !s.is_empty())
        .collect();
    let names: Vec<String> = edited
        .iter()
        .filter_map(Py::as_str)
        .map(|e| e.replace('\\', "/"))
        .collect();
    let fold = |s: &str| -> String {
        if cfg!(windows) {
            s.to_lowercase()
        } else {
            s.to_owned()
        }
    };
    for p in &paths {
        let fp = fold(p);
        for e in &names {
            let fe = fold(e);
            if fp == fe || (p.ends_with('/') && fe.starts_with(&fp)) {
                return true;
            }
        }
    }
    false
}

/// The enum's serde word (snake_case), as Python's `error_kind` reads: `auth_required`,
/// `backend_unavailable`, never a debug rendering.
fn kind_word(kind: &super::NativeErrorKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{kind:?}").to_lowercase())
}

fn get_meta(value: &Option<Value>) -> Option<&serde_json::Map<String, Value>> {
    let val = value.as_ref()?;
    val.pointer("/result/_meta")
        .or_else(|| val.pointer("/_meta"))
        .or_else(|| val.pointer("/result/field_meta"))
        .or_else(|| val.pointer("/field_meta"))
        .and_then(Value::as_object)
}

fn outcome_usage(outcome: &NativeOutcome) -> Map<String, Value> {
    // THE WIRE'S OWN FOLD where the run had one, over every usage_update it sent -- not only the
    // bounded 128-event sample `outcome.updates` holds. Mirrors `Measured::from`'s choice: an
    // outcome built by hand (tests, fixtures) has no live fold, so rebuild one from the sample.
    let folded_usage = if outcome.folded.observed() > 0 {
        outcome.folded.usage().cloned()
    } else {
        let mut folded = Folded::default();
        for update in &outcome.updates {
            folded.observe(update);
        }
        folded.usage
    };
    let mut usage = Map::new();
    let found_update = if let Some(folded) = folded_usage {
        usage = folded;
        true
    } else {
        false
    };
    if !found_update
        && let Some(ans_usage) = outcome
            .answer
            .as_ref()
            .and_then(|a| a.get("usage"))
            .and_then(Value::as_object)
    {
        for (k, v) in ans_usage {
            usage.insert(k.clone(), v.clone());
        }
    }
    if let Some(meta) = get_meta(&outcome.answer)
        && let Some(raw_turn) = meta.get("mars/usage").and_then(Value::as_object)
    {
        let mut turn = Map::new();
        for key in TURN_USAGE_FACTS {
            if let Some(val) = raw_turn.get(*key)
                && !val.is_null()
            {
                turn.insert((*key).to_owned(), val.clone());
            }
        }
        if !turn.is_empty() {
            usage.insert("turn".into(), Value::Object(turn));
        }
    }
    usage
}

fn apply_usage_facts(detail: &mut Py, usage: &Map<String, Value>, measured: &Measured) {
    for (key, name) in [("used", "context_used"), ("size", "context_size")] {
        if let Some(val) = usage.get(key)
            && val.is_number()
        {
            detail.set(name, json_to_py(val));
        }
    }
    let turn = usage.get("turn").and_then(Value::as_object);
    let cost = turn
        .and_then(|t| t.get("cost"))
        .and_then(Value::as_object)
        .or_else(|| usage.get("cost").and_then(Value::as_object));
    if let Some(cost) = cost
        && let Some(amount) = cost.get("amount")
        && amount.is_number()
    {
        let mut fields = vec![("amount".into(), json_to_py(amount))];
        if let Some(currency) = cost.get("currency").and_then(Value::as_str) {
            fields.push(("currency".into(), Py::str(currency)));
        }
        detail.set("cost", Py::Dict(fields));
    }
    if let Some(turn) = turn {
        if let Some(tokens) = turn.get("tokens").and_then(Value::as_object)
            && !tokens.is_empty()
        {
            detail.set("tokens", json_to_py(&Value::Object(tokens.clone())));
            if let Some(cover) = turn.get("tokens_cover").and_then(Value::as_str) {
                detail.set("tokens_cover", Py::str(cover));
            }
        }
        if let Some(by_model) = turn.get("by_model").and_then(Value::as_array)
            && !by_model.is_empty()
        {
            let rows: Vec<Py> = by_model
                .iter()
                .filter(|v| v.is_object())
                .take(20)
                .map(json_to_py)
                .collect();
            if !rows.is_empty() {
                detail.set("tokens_by_model", Py::List(rows));
            }
        }
    }
    if !measured.native_workers.is_empty() {
        detail.set("native_workers", Py::List(measured.native_workers.clone()));
    }
}

fn observed_model_facts(usage: &Map<String, Value>, tooling: Option<&Py>) -> (Py, Py, Py) {
    if let Some(m) = usage
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return (Py::str(m), Py::str("reported by the provider"), Py::None);
    }
    if let Some(model_obj) = tooling.and_then(|t| t.get("model"))
        && model_obj.get("by").and_then(Py::as_str) != Some("mentis")
        && let Some(id) = model_obj
            .get("id")
            .and_then(Py::as_str)
            .filter(|s| !s.is_empty())
    {
        return (Py::str(id), Py::str("declared by MARS"), Py::None);
    }
    (
        Py::None,
        Py::None,
        Py::str("MARS reported no model for this run"),
    )
}

fn observed_effort_facts() -> (Py, Py) {
    (
        Py::None,
        Py::str("MARS does not report the effort that ran"),
    )
}

fn runtime_session_facts(outcome: &NativeOutcome, runtime: &str) -> Option<Py> {
    let resume = get_meta(&outcome.answer)
        .and_then(|m| m.get("mars/resume"))
        .and_then(Value::as_object)
        .filter(|r| {
            r.get("token")
                .and_then(Value::as_str)
                .is_some_and(|t| !t.is_empty())
        })
        .or_else(|| {
            get_meta(&outcome.opened)
                .and_then(|m| m.get("mars/resume"))
                .and_then(Value::as_object)
                .filter(|r| {
                    r.get("token")
                        .and_then(Value::as_str)
                        .is_some_and(|t| !t.is_empty())
                })
        })?;
    let token = resume.get("token").and_then(Value::as_str)?;
    let supported = resume.get("supported").and_then(Value::as_bool) != Some(false);
    Some(pyjson::dict([
        ("token", Py::str(token)),
        ("backend", Py::str(runtime)),
        ("supported", Py::Bool(supported)),
    ]))
}

fn audit_facts(outcome: &NativeOutcome) -> Option<Py> {
    let audit = get_meta(&outcome.answer)
        .and_then(|m| m.get("mars/audit").or_else(|| m.get("audit")))
        .or_else(|| {
            get_meta(&outcome.opened).and_then(|m| m.get("mars/audit").or_else(|| m.get("audit")))
        })?;
    Some(json_to_py(audit))
}

fn timing_facts(
    start_timing: Option<&Py>,
    after_start_steps: &[(String, Py)],
    measured: &Measured,
    outcome: &NativeOutcome,
    ended_at: f64,
) -> Py {
    let mut timing = match start_timing {
        Some(Py::Dict(fields)) => Py::Dict(fields.clone()),
        _ => Py::Dict(Vec::new()),
    };
    if !after_start_steps.is_empty() {
        let mut steps = match timing.get("steps") {
            Some(Py::Dict(steps)) => steps.clone(),
            _ => Vec::new(),
        };
        steps.extend(after_start_steps.iter().cloned());
        timing.set("steps", Py::Dict(steps));
    }
    timing.set("ended", Py::Float(ended_at));
    // The boundary's instants, as Python's `agents_perform` and `MarsExecution` name them.
    for (name, at) in [
        ("perform_called", outcome.clock.perform_called),
        ("connected", outcome.clock.connected),
        ("session_opened", outcome.clock.session_opened),
    ] {
        if let Some(at) = at {
            timing.set(name, Py::Float(at));
        }
    }
    // MARS's own spans are read where Python reads them: on the session's opening answer.
    let mars_timing = get_meta(&outcome.opened)
        .and_then(|m| m.get("mars/timing"))
        .and_then(Value::as_object);
    if let Some(raw_mars) = mars_timing {
        let mut filtered = Vec::new();
        for (k, v) in raw_mars {
            if matches!(v, Value::Number(_) | Value::String(_)) {
                filtered.push((k.clone(), json_to_py(v)));
            }
        }
        timing.set("mars", Py::Dict(filtered));
    }
    if let Some(sent) = outcome.delivery.sent_at {
        timing.set("prompt_sent", Py::Float(sent));
    }
    if let Some(first) = measured.first_update {
        timing.set("first_event", Py::Float(first));
    }
    if let Some(last) = measured.last_update {
        timing.set("last_event", Py::Float(last));
    }
    timing
}

#[derive(Clone, Debug)]
struct ToolCallItem {
    id: String,
    title: String,
    kind: Option<String>,
    status: Option<String>,
    locations: Vec<Py>,
    name: Option<String>,
    parent: Option<String>,
    worker: Option<Py>,
    worker_done: bool,
    open_at_end: bool,
}

/// The fold of a run's session updates, advanced as each one arrives.
///
/// WHY IT IS NOT COMPUTED FROM [`NativeOutcome::updates`]: that list is a BOUNDED SAMPLE
/// ([`super::NATIVE_EVENT_RETAINED`]) kept so one long run cannot grow the dispatcher's memory
/// without limit. What the agent SAID must never depend on that bound. Until this fold existed it
/// did: `collected_text`, the tool calls, the reasoning count and `timing.first_event`/`last_event`
/// were all replayed from the retained sample, so a tool-heavy turn whose stream passed the bound
/// had the whole rest of its answer dropped -- recorded as a clean `reported_done` ending mid-word,
/// with `last_event` reading as the moment the bound was reached rather than the run's last chunk
/// (`Homelab 3d Printing Ideas and Experiments`, execution 256cefdc, 2026-12-03: 555 characters
/// kept of 14,510 output tokens). Folding each update as it arrives keeps the answer whole however
/// many updates a run sends; only the raw sample is still bounded, and what it dropped is recorded
/// (`events_dropped`).
#[derive(Clone, Debug, Default)]
pub struct Folded {
    /// How many updates have been folded. Zero means nothing was folded on the wire, and an
    /// outcome's retained sample is folded instead (hand-built outcomes, and tests).
    observed: u64,
    text: String,
    said_text: bool,
    said_message: Option<String>,
    tool_since_text: bool,
    reasoning_items: usize,
    tool_calls: Vec<ToolCallItem>,
    first_update: Option<f64>,
    last_update: Option<f64>,
    /// The last `usage_update` folded, the same "last one wins" rule Python applies
    /// (`mentis/execution/mars.py:1022`) -- but over every update a run sent, not only the
    /// bounded sample.
    usage: Option<Map<String, Value>>,
}

impl Folded {
    /// How many updates were folded.
    pub fn observed(&self) -> u64 {
        self.observed
    }

    /// The last `usage_update` folded, if any arrived.
    pub fn usage(&self) -> Option<&Map<String, Value>> {
        self.usage.as_ref()
    }

    /// One `session/update` as it arrived, retained or not.
    pub fn observe(&mut self, update: &TimedUpdate) {
        self.observed += 1;
        if self.first_update.is_none() {
            self.first_update = Some(update.at);
        }
        self.last_update = Some(update.at);
        let payload = update
            .message
            .pointer("/params/update")
            .unwrap_or(&update.message);
        let session_update = payload
            .get("sessionUpdate")
            .or_else(|| payload.get("session_update"))
            .and_then(Value::as_str);
        match session_update {
            Some("agent_message_chunk") => {
                let content = payload.get("content");
                let is_text = content
                    .and_then(|c| c.get("type"))
                    .and_then(Value::as_str)
                    .is_none_or(|t| t == "text");
                if is_text
                    && let Some(chunk) = content.and_then(|c| c.get("text")).and_then(Value::as_str)
                    && !chunk.is_empty()
                {
                    let message_id = payload
                        .get("messageId")
                        .or_else(|| payload.get("message_id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let should_break = if !self.said_text || self.text.is_empty() {
                        false
                    } else if message_id.is_some() || self.said_message.is_some() {
                        message_id != self.said_message
                    } else {
                        self.tool_since_text
                    };
                    if should_break
                        && self.text.chars().last().is_some_and(|c| !c.is_whitespace())
                        && chunk.chars().next().is_some_and(|c| !c.is_whitespace())
                    {
                        self.text.push_str("\n\n");
                    }
                    self.text.push_str(chunk);
                    self.said_text = true;
                    self.said_message = message_id;
                    self.tool_since_text = false;
                }
            }
            Some("agent_thought_chunk") => self.reasoning_items += 1,
            Some("tool_call") => {
                self.tool_since_text = true;
                record_tool_update(payload, &mut self.tool_calls);
            }
            Some("tool_call_update") => {
                record_tool_update(payload, &mut self.tool_calls);
            }
            Some("usage_update") => {
                if let Some(obj) = payload.as_object() {
                    let mut usage = Map::new();
                    for (k, v) in obj {
                        if !matches!(
                            k.as_str(),
                            "sessionUpdate" | "session_update" | "_meta" | "field_meta"
                        ) {
                            usage.insert(k.clone(), v.clone());
                        }
                    }
                    self.usage = Some(usage);
                }
            }
            _ => {}
        }
    }
}

struct Measured {
    text: String,
    reasoning_items: usize,
    tool_calls: Vec<Py>,
    native_workers: Vec<Py>,
    raw_calls: Vec<ToolCallItem>,
    first_update: Option<f64>,
    last_update: Option<f64>,
}

impl Measured {
    fn from(outcome: &NativeOutcome) -> Self {
        // THE WIRE'S OWN FOLD where the run had one; otherwise the retained sample, which is all
        // an outcome built by hand (tests, fixtures) has.
        if outcome.folded.observed > 0 {
            return Self::finish(outcome.folded.clone());
        }
        let mut folded = Folded::default();
        for update in &outcome.updates {
            folded.observe(update);
        }
        Self::finish(folded)
    }

    fn finish(folded: Folded) -> Self {
        let Folded {
            text,
            reasoning_items,
            tool_calls: mut tool_calls_map,
            first_update,
            last_update,
            ..
        } = folded;
        for call in &mut tool_calls_map {
            if matches!(
                call.status.as_deref(),
                None | Some("pending" | "in_progress")
            ) {
                call.open_at_end = true;
            }
        }

        let mut tool_calls = Vec::new();
        let mut native_workers = Vec::new();
        for call in &tool_calls_map {
            let (redacted_title, title_redacted) = super::permissions::redact(&call.title);
            let mut fields = vec![
                ("id".into(), Py::str(&call.id)),
                ("title".into(), Py::str(&redacted_title)),
                (
                    "kind".into(),
                    call.kind.as_deref().map_or(Py::None, Py::str),
                ),
                (
                    "status".into(),
                    call.status.as_deref().map_or(Py::None, Py::str),
                ),
                ("locations".into(), Py::List(call.locations.clone())),
            ];
            if let Some(name) = &call.name {
                fields.push(("name".into(), Py::str(name)));
            }
            if let Some(parent) = &call.parent {
                fields.push(("parent".into(), Py::str(parent)));
            }
            if let Some(worker) = &call.worker {
                fields.push(("worker".into(), worker.clone()));
            }
            if call.worker_done {
                fields.push(("worker_done".into(), Py::Bool(true)));
            }
            if call.open_at_end {
                fields.push(("open_at_end".into(), Py::Bool(true)));
            }
            if title_redacted {
                fields.push(("redacted".into(), Py::Bool(true)));
            }
            tool_calls.push(Py::Dict(fields));

            if let Some(Py::Dict(worker)) = &call.worker {
                let calls_seen = tool_calls_map
                    .iter()
                    .filter(|c| c.parent.as_deref() == Some(call.id.as_str()))
                    .count();
                let mut worker_fields = vec![
                    ("call".into(), Py::str(&call.id)),
                    ("title".into(), Py::str(&redacted_title)),
                    (
                        "status".into(),
                        call.status.as_deref().map_or(Py::None, Py::str),
                    ),
                ];
                if call.open_at_end {
                    worker_fields.push(("open_at_end".into(), Py::Bool(true)));
                }
                if let Some(parent) = &call.parent {
                    worker_fields.push(("parent".into(), Py::str(parent)));
                }
                for (k, v) in worker {
                    worker_fields.push((k.clone(), v.clone()));
                }
                worker_fields.push(("calls_seen".into(), Py::int(calls_seen)));
                native_workers.push(Py::Dict(worker_fields));
            }
        }
        if native_workers.len() > 50 {
            native_workers.truncate(50);
        }

        Measured {
            text,
            reasoning_items,
            tool_calls,
            native_workers,
            raw_calls: tool_calls_map,
            first_update,
            last_update,
        }
    }
}

fn record_tool_update(payload: &Value, tool_calls_map: &mut Vec<ToolCallItem>) {
    let tool_id = payload
        .get("toolCallId")
        .or_else(|| payload.get("tool_call_id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if tool_id.is_empty() {
        return;
    }
    let pos = match tool_calls_map.iter().position(|c| c.id == tool_id) {
        Some(i) => i,
        None => {
            tool_calls_map.push(ToolCallItem {
                id: tool_id.to_owned(),
                title: String::new(),
                kind: None,
                status: None,
                locations: Vec::new(),
                name: None,
                parent: None,
                worker: None,
                worker_done: false,
                open_at_end: false,
            });
            tool_calls_map.len() - 1
        }
    };
    let meta = payload
        .get("_meta")
        .or_else(|| payload.get("field_meta"))
        .and_then(Value::as_object);
    let mars = meta
        .and_then(|m| m.get("mars/tool"))
        .and_then(Value::as_object);
    let claude = meta
        .and_then(|m| m.get("claudeCode"))
        .and_then(Value::as_object);
    let name = mars
        .and_then(|m| m.get("name"))
        .or_else(|| claude.and_then(|c| c.get("toolName")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let parent = mars
        .and_then(|m| m.get("parent"))
        .or_else(|| claude.and_then(|c| c.get("parentToolUseId")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let raw_worker = mars
        .and_then(|m| m.get("worker"))
        .and_then(Value::as_object);

    {
        let call = &mut tool_calls_map[pos];
        if let Some(t) = payload.get("title").and_then(Value::as_str)
            && (!t.is_empty() || call.title.is_empty())
        {
            call.title = t.to_owned();
        }
        if let Some(k) = payload
            .get("kind")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            call.kind = Some(k.to_owned());
        }
        if let Some(s) = payload
            .get("status")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            call.status = Some(s.to_owned());
        }
        if let Some(locs) = payload.get("locations").and_then(Value::as_array) {
            call.locations = locs
                .iter()
                .filter_map(Value::as_object)
                .filter_map(|loc| {
                    let path = loc.get("path")?.as_str()?;
                    let mut fields = vec![("path".into(), Py::str(path))];
                    if let Some(line) = loc.get("line")
                        && !line.is_null()
                    {
                        fields.push(("line".into(), json_to_py(line)));
                    }
                    Some(Py::Dict(fields))
                })
                .collect();
        }
        if let Some(n) = name {
            call.name = Some(n);
        }
        if let Some(p) = parent {
            call.parent = Some(p);
        }
        if let Some(w) = raw_worker {
            let existing = call.worker.get_or_insert_with(|| Py::Dict(Vec::new()));
            for key in WORKER_FACTS {
                if let Some(v) = w.get(*key)
                    && matches!(v, Value::String(_) | Value::Number(_))
                {
                    existing.set(key, json_to_py(v));
                }
            }
        }
    }

    let completed_agent_id = tool_calls_map[pos]
        .worker
        .as_ref()
        .filter(|w| w.get("event").and_then(Py::as_str) == Some("completed"))
        .and_then(|w| w.get("agent_id"))
        .and_then(Py::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if let Some(agent_id) = completed_agent_id {
        let start_pos = tool_calls_map.iter().position(|c| {
            c.id != tool_id
                && c.worker
                    .as_ref()
                    .and_then(|w| w.get("event"))
                    .and_then(Py::as_str)
                    == Some("started")
                && c.worker
                    .as_ref()
                    .and_then(|w| w.get("agent_id"))
                    .and_then(Py::as_str)
                    == Some(agent_id.as_str())
        });
        if let Some(s_pos) = start_pos {
            let start_id = tool_calls_map[s_pos].id.clone();
            tool_calls_map[s_pos].status = Some("completed".into());
            tool_calls_map[s_pos].worker_done = true;
            tool_calls_map[pos].worker = None;
            tool_calls_map[pos].parent = Some(start_id);
            return;
        }
    }

    if let Some(worker) = tool_calls_map[pos].worker.as_ref() {
        let event = worker.get("event").and_then(Py::as_str);
        if matches!(event, Some("started" | "launched"))
            && tool_calls_map[pos].status.as_deref() != Some("failed")
            && !tool_calls_map[pos].worker_done
        {
            tool_calls_map[pos].status = Some("in_progress".into());
        }
    }
}

fn killed_names(command: &str) -> Vec<String> {
    if command.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    let lower = command.to_ascii_lowercase();
    for seg in command.split(['|', ';', '&', '\n']) {
        let seg_lower = seg.to_ascii_lowercase();
        if seg_lower.contains("taskkill") {
            let tokens: Vec<&str> = seg.split_whitespace().collect();
            let mut i = 0;
            while i < tokens.len() {
                let tok_lower = tokens[i].to_ascii_lowercase();
                if matches!(tok_lower.as_str(), "/im" | "-im" | "//im" | "--im")
                    && i + 1 < tokens.len()
                {
                    found.push(tokens[i + 1].to_owned());
                    i += 2;
                    continue;
                }
                i += 1;
            }
        }
    }
    for seg in command.split(['|', ';', '\n']) {
        let seg_lower = seg.to_ascii_lowercase();
        if (seg_lower.contains("stop-process")
            || seg_lower.contains("spps")
            || seg_lower.contains("kill"))
            && let Some(idx) = seg_lower.find("-name")
        {
            let after = seg[idx + 5..].trim_start();
            if let Some(arg) = extract_name_list(after) {
                found.push(arg);
            }
        }
        if (seg_lower.contains("pkill") || seg_lower.contains("killall"))
            && let Some(cmd_pos) = seg_lower
                .find("pkill")
                .or_else(|| seg_lower.find("killall"))
        {
            let rest = &seg[cmd_pos..];
            for tok in rest.split_whitespace().skip(1) {
                if !tok.starts_with('-') {
                    found.push(tok.to_owned());
                    break;
                }
            }
        }
    }
    if (lower.contains("get-process") || lower.contains("gps"))
        && !lower.contains("where-object")
        && !lower.contains("? {")
        && !lower.contains("?{")
        && (lower.contains("stop-process") || lower.contains("spps") || lower.contains(".kill("))
    {
        for line in command.lines() {
            let line_lower = line.to_ascii_lowercase();
            if let Some(pos) = line_lower
                .find("get-process")
                .or_else(|| line_lower.find("gps"))
            {
                let kw_len = if line_lower[pos..].starts_with("get-process") {
                    11
                } else {
                    3
                };
                let mut after = line[pos + kw_len..].trim_start();
                if after.to_ascii_lowercase().starts_with("-name") {
                    after = after[5..].trim_start();
                }
                if let Some(arg) = extract_name_list(after) {
                    found.push(arg);
                }
            }
        }
    }
    if lower.contains("wmic")
        && lower.contains("process")
        && (lower.contains("delete") || lower.contains("terminate"))
        && let Some(pos) = lower.find("name")
        && let Some(eq) = command[pos..].find('=')
    {
        let after = command[pos + eq + 1..].trim_start();
        if let Some(arg) = extract_name_list(after) {
            found.push(arg);
        }
    }
    if lower.contains("win32_process")
        && lower.contains("terminate")
        && let Some(pos) = lower.find("name")
        && let Some(eq) = command[pos..].find('=')
    {
        let after = command[pos + eq + 1..].trim_start();
        if let Some(arg) = extract_name_list(after) {
            found.push(arg);
        }
    }

    let mut out = Vec::new();
    for raw in found {
        for part in raw.split(',') {
            let norm = normalize_proc_name(part);
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    out
}

fn extract_name_list(s: &str) -> Option<String> {
    let s = s.trim_start_matches(['"', '\'']);
    let mut end = 0;
    let bytes = s.as_bytes();
    while end < bytes.len() {
        let b = bytes[end];
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'*' | b'-' | b',') {
            end += 1;
        } else {
            break;
        }
    }
    (end > 0).then(|| s[..end].to_owned())
}

fn normalize_proc_name(name: &str) -> String {
    let trimmed = name
        .trim()
        .trim_matches(['"', '\'', ')', '('])
        .to_ascii_lowercase();
    trimmed.strip_suffix(".exe").unwrap_or(&trimmed).to_owned()
}

fn hits_runtime(names: &[String], runtime: &str) -> Vec<String> {
    let images: &[&str] = match runtime.to_ascii_lowercase().as_str() {
        "claude" => &["node", "claude"],
        "codex" => &["node", "codex", "codex-acp"],
        "gemini" => &["node", "gemini"],
        "kimi-k3" => &["node", "kimi"],
        "antigravity" => &["agy", "antigravity"],
        "local" => &["python", "pythonw"],
        _ => &[],
    };
    names
        .iter()
        .filter(|pat| images.iter().any(|img| wildcard_match(pat, img)))
        .cloned()
        .collect()
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    if pattern == text {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*')
        && !prefix.contains('*')
    {
        return text.starts_with(prefix);
    }
    false
}

pub(crate) fn json_to_py(value: &Value) -> Py {
    match value {
        Value::Null => Py::None,
        Value::Bool(b) => Py::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Py::int(i)
            } else if let Some(u) = n.as_u64() {
                Py::int(u)
            } else if let Some(f) = n.as_f64() {
                Py::Float(f)
            } else {
                Py::Int(n.to_string())
            }
        }
        Value::String(s) => Py::str(s),
        Value::Array(arr) => Py::List(arr.iter().map(json_to_py).collect()),
        Value::Object(obj) => Py::Dict(
            obj.iter()
                .map(|(k, v)| (k.clone(), json_to_py(v)))
                .collect(),
        ),
    }
}

fn required<'a>(value: &'a str, name: &str) -> Result<&'a str, String> {
    if value.is_empty() {
        Err(format!("{name} is required"))
    } else {
        Ok(value)
    }
}

fn required_opt<'a>(value: Option<&'a str>, name: &str) -> Result<&'a str, String> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{name} is required"))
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

#[cfg(test)]
mod tests {

    use serde_json::json;

    use super::*;
    use crate::mars::{DeliveryEvidence, NativeError, NativeErrorKind, Placement, TimedUpdate};

    fn start() -> ActRecord {
        ActRecord {
            id: "opr-start".into(),
            actor: "ent-participant".into(),
            act: "execution-started".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-request-turn".into()),
            execution: Some("exe-native".into()),
            runtime: Some("codex".into()),
            caused_by: Some("opr-work".into()),
            detail: Some(dict([
                ("requested_model", Py::str("gpt")),
                ("requested_effort", Py::str("high")),
                ("node", Py::str("node-a")),
            ])),
            ..ActRecord::default()
        }
    }

    fn outcome(state: DeliveryState) -> NativeOutcome {
        NativeOutcome {
            instance: "exe-native".into(),
            placement: Placement {
                node: "node-a".into(),
                runtime: "codex".into(),
                generation: 1,
            },
            session: Some("session-a".into()),
            opened: Some(json!({"sessionId": "session-a"})),
            updates: vec![
                TimedUpdate {
                    at: 10.0,
                    message: json!({"params": {"update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": "hello "}
                    }}}),
                },
                TimedUpdate {
                    at: 11.0,
                    message: json!({"params": {"update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "content": {"type": "text", "text": "private"}
                    }}}),
                },
                TimedUpdate {
                    at: 12.0,
                    message: json!({"params": {"update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "call-a", "title": "Read"
                    }}}),
                },
                TimedUpdate {
                    at: 13.0,
                    message: json!({"params": {"update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": "world"}
                    }}}),
                },
            ],
            folded: Default::default(),
            answer: Some(json!({"result": {"stopReason": "end_turn"}})),
            delivery: DeliveryEvidence {
                state,
                reservation: Some(json!({"id": "reservation"})),
                detail: None,
                acknowledged: true,
                sent_at: Some(11.0),
                acknowledged_at: Some(12.0),
                acknowledged_by: None,
            },
            error: None,
            cleanup_error: None,
            acknowledged: true,
            channel_truncated: 0,
            retention_truncated: 0,
            tooling: None,
            sent: None,
            clock: Default::default(),
        }
    }

    #[test]
    fn a_native_failure_records_runtime_evidence_for_selection_holds() {
        let identity = EndIdentity::from_start(&start()).unwrap();
        let mut auth = outcome(DeliveryState::Failed);
        auth.error = Some(NativeError {
            kind: NativeErrorKind::AuthRequired,
            phase: "prompt",
            message: "Authentication required".into(),
            raw: Some(json!({"error": {"code": -32000, "message": "Authentication required"}})),
        });
        let failed = identity
            .failed(
                Boundary {
                    id: "opr-auth".into(),
                    at: 20.0,
                },
                &auth,
                None,
            )
            .unwrap();
        let detail = object(failed.detail.as_ref(), "detail").unwrap();
        let evidence = get(detail, "runtime_evidence").expect("runtime_evidence");
        assert_eq!(
            evidence.get("error_kind").and_then(Py::as_str),
            Some("auth_required")
        );
        assert_eq!(
            evidence.get("session_id").and_then(Py::as_str),
            Some("session-a")
        );
        assert_eq!(
            failed.because.as_deref(),
            Some("terminal 'failed', exit None: auth_required: Authentication required")
        );
        assert_eq!(
            get(detail, "error").and_then(Py::as_str),
            Some("auth_required: Authentication required")
        );
        assert!(
            get(detail, "failure_classification").is_none(),
            "failure_classification is only set for tier option_failure"
        );

        let mut limited = outcome(DeliveryState::Failed);
        limited.error = Some(NativeError {
            kind: NativeErrorKind::RateLimited,
            phase: "prompt",
            message: "rate limited".into(),
            raw: Some(json!({"error": {"message": "rate limited",
                                       "data": {"mars": {"kind": "rate_limited"},
                                                "retryAfterSeconds": 90}}})),
        });
        let failed = identity
            .failed(
                Boundary {
                    id: "opr-quota".into(),
                    at: 30.0,
                },
                &limited,
                None,
            )
            .unwrap();
        let detail = object(failed.detail.as_ref(), "detail").unwrap();
        let evidence = get(detail, "runtime_evidence").expect("runtime_evidence");
        assert_eq!(
            evidence.get("error_kind").and_then(Py::as_str),
            Some("rate_limited")
        );
        assert_eq!(
            evidence.get("resets_at"),
            Some(&Py::Float(120.0)),
            "resets_at is the absolute time Python's `_resets_at` computes"
        );
        let causes = get(detail, "causes").and_then(Py::as_list).unwrap();
        assert_eq!(causes.len(), 1);
        assert_eq!(causes[0].get("kind").and_then(Py::as_str), Some("runtime"));
        assert_eq!(
            causes[0].get("recorded_by").and_then(Py::as_str),
            Some("mentis")
        );

        let quiet = identity
            .failed(
                Boundary {
                    id: "opr-quiet".into(),
                    at: 31.0,
                },
                &{
                    let mut outcome = outcome(DeliveryState::Failed);
                    // No session ever opened (an opened one says at least what MCP it was given).
                    outcome.session = None;
                    outcome.opened = None;
                    outcome.answer = None;
                    outcome
                },
                None,
            )
            .unwrap();
        let detail = object(quiet.detail.as_ref(), "detail").unwrap();
        assert!(
            get(detail, "runtime_evidence").is_none(),
            "an empty evidence set is omitted, as Python omits it"
        );
    }

    #[test]
    fn full_execution_telemetry_parity_for_returned_and_failed() {
        let identity = EndIdentity::from_start(&start()).unwrap();
        let mut rich = outcome(DeliveryState::Supplied);
        rich.updates = vec![
            TimedUpdate {
                at: 10.0,
                message: json!({"params": {"update": {
                    "sessionUpdate": "agent_thought_chunk",
                    "content": {"type": "text", "text": "planning"}
                }}}),
            },
            TimedUpdate {
                at: 10.5,
                message: json!({"params": {"update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-worker-1",
                    "title": "Launch Subagent",
                    "status": "in_progress",
                    "_meta": {
                        "mars/tool": {
                            "worker": {
                                "event": "started",
                                "agent_id": "worker-abc",
                                "agent_type": "researcher",
                                "description": "research things"
                            }
                        }
                    }
                }}}),
            },
            TimedUpdate {
                at: 11.0,
                message: json!({"params": {"update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-child-1",
                    "title": "Read File",
                    "status": "completed",
                    "_meta": {
                        "mars/tool": {
                            "parent": "call-worker-1"
                        }
                    }
                }}}),
            },
            TimedUpdate {
                at: 12.0,
                message: json!({"params": {"update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-worker-done",
                    "title": "Worker Done",
                    "status": "completed",
                    "_meta": {
                        "mars/tool": {
                            "worker": {
                                "event": "completed",
                                "agent_id": "worker-abc"
                            }
                        }
                    }
                }}}),
            },
            TimedUpdate {
                at: 12.5,
                message: json!({"params": {"update": {
                    "sessionUpdate": "usage_update",
                    "model": "claude-3-opus",
                    "used": 2048,
                    "size": 200000
                }}}),
            },
            TimedUpdate {
                at: 13.0,
                message: json!({"params": {"update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "all done"}
                }}}),
            },
        ];
        rich.answer = Some(json!({
            "result": {
                "stopReason": "end_turn",
                "_meta": {
                    "mars/usage": {
                        "tokens": {"input": 100, "output": 50},
                        "tokens_cover": "main_conversation_only",
                        "by_model": [{"model": "claude-3-opus", "tokens": {"input": 100, "output": 50}}],
                        "cost": {"amount": 0.015, "currency": "USD"},
                        "context": {"used": 2048, "size": 200000}
                    },
                    "mars/resume": {
                        "token": "tok-123",
                        "supported": true
                    }
                }
            }
        }));
        // MARS's own spans arrive on the session's opening answer: the one place they are read.
        rich.opened = Some(json!({
            "sessionId": "session-a",
            "_meta": {"mars/timing": {"server_duration_ms": 1500}}
        }));

        let returned = identity
            .returned(
                Boundary {
                    id: "opr-ret-rich".into(),
                    at: 14.0,
                },
                "ent-reply-1",
                "dispatch-completion",
                &rich,
                None,
            )
            .unwrap();

        let detail = object(returned.detail.as_ref(), "detail").unwrap();
        assert_eq!(
            get(detail, "observed_model").and_then(Py::as_str),
            Some("claude-3-opus")
        );
        assert_eq!(
            get(detail, "observed_model_how").and_then(Py::as_str),
            Some("reported by the provider")
        );
        assert_eq!(get(detail, "context_used"), Some(&Py::int(2048)));
        assert_eq!(get(detail, "context_size"), Some(&Py::int(200000)));
        assert_eq!(
            get(detail, "tokens_cover").and_then(Py::as_str),
            Some("main_conversation_only")
        );
        let tokens = get(detail, "tokens").expect("tokens object");
        assert_eq!(tokens.get("input"), Some(&Py::int(100)));
        assert_eq!(tokens.get("output"), Some(&Py::int(50)));
        let cost = get(detail, "cost").expect("cost object");
        assert_eq!(cost.get("amount"), Some(&Py::Float(0.015)));
        assert_eq!(cost.get("currency").and_then(Py::as_str), Some("USD"));

        let tool_calls = get(detail, "tool_calls").and_then(Py::as_list).unwrap();
        assert_eq!(tool_calls.len(), 3);
        let workers = get(detail, "native_workers").and_then(Py::as_list).unwrap();
        assert_eq!(workers.len(), 1);
        let worker_entry = match &workers[0] {
            Py::Dict(fields) => fields,
            _ => panic!("worker entry not dict"),
        };
        assert_eq!(
            get(worker_entry, "call").and_then(Py::as_str),
            Some("call-worker-1")
        );
        assert_eq!(
            get(worker_entry, "status").and_then(Py::as_str),
            Some("completed")
        );
        assert_eq!(
            get(worker_entry, "agent_id").and_then(Py::as_str),
            Some("worker-abc")
        );
        assert_eq!(
            get(worker_entry, "calls_seen"),
            Some(&Py::int(2)),
            "both the child call and the worker completion report have parent == call-worker-1"
        );

        let session = get(detail, "runtime_session").expect("runtime_session");
        assert_eq!(session.get("token").and_then(Py::as_str), Some("tok-123"));
        assert_eq!(session.get("backend").and_then(Py::as_str), Some("codex"));

        let timing = get(detail, "timing").expect("timing");
        assert_eq!(timing.get("ended"), Some(&Py::Float(14.0)));
        assert!(timing.get("mars").is_some());

        let mut rich_failed = rich;
        rich_failed.error = Some(NativeError {
            kind: NativeErrorKind::RateLimited,
            phase: "prompt",
            message: "rate limit reached".into(),
            raw: Some(
                json!({"error": {"message": "rate limit reached", "data": {"retryAfterSeconds": 45}}}),
            ),
        });
        let failed = identity
            .failed(
                Boundary {
                    id: "opr-fail-rich".into(),
                    at: 15.0,
                },
                &rich_failed,
                None,
            )
            .unwrap();
        let fail_detail = object(failed.detail.as_ref(), "detail").unwrap();
        let selected = get(fail_detail, "selected").expect("selected");
        assert_eq!(selected.get("runtime").and_then(Py::as_str), Some("codex"));
        assert_eq!(get(fail_detail, "context_used"), Some(&Py::int(2048)));
        assert!(get(fail_detail, "tool_calls").is_some());
        assert!(get(fail_detail, "native_workers").is_some());
        let runtime_ev = get(fail_detail, "runtime_evidence").expect("runtime_evidence");
        assert_eq!(
            runtime_ev.get("error_kind").and_then(Py::as_str),
            Some("rate_limited")
        );
        assert_eq!(runtime_ev.get("resets_at"), Some(&Py::Float(60.0)));
    }

    /// WHAT THE RUN SAID COMES FROM THE FOLD, NOT THE SAMPLE, and what the sample dropped is
    /// recorded. The sample holds only the opening of this answer; the fold holds all of it, and
    /// `events_dropped` says how many updates were left out and whether any were lost outright.
    #[test]
    fn a_runs_answer_comes_from_its_fold_and_what_was_dropped_is_recorded() {
        let identity = EndIdentity::from_start(&start()).unwrap();
        let mut truncated = outcome(DeliveryState::Supplied);
        for (at, text) in [(10.0, "hello "), (11.0, "world"), (12.0, " and the rest.")] {
            truncated.folded.observe(&TimedUpdate {
                at,
                message: json!({"params": {"update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": text}
                }}}),
            });
        }
        truncated.updates.truncate(1); // the sample stopped at "hello "
        truncated.retention_truncated = 2;
        truncated.channel_truncated = 1;

        let returned = identity
            .returned(
                Boundary {
                    id: "opr-returned".into(),
                    at: 14.0,
                },
                "ent-reply-turn",
                "dispatch-completion",
                &truncated,
                None,
            )
            .unwrap();
        let detail = object(returned.detail.as_ref(), "detail").unwrap();
        assert_eq!(
            get(detail, "collected_text").and_then(Py::as_str),
            Some("hello world and the rest."),
            "the answer is the fold of every update, not of the retained sample"
        );
        let timing = object(get(detail, "timing"), "timing").unwrap();
        assert_eq!(
            get(timing, "last_event"),
            Some(&Py::Float(12.0)),
            "last_event is the run's last update, not the moment the sample filled"
        );
        let dropped = object(get(detail, "events_dropped"), "events_dropped").unwrap();
        assert_eq!(get(dropped, "retained"), Some(&Py::int(2usize)));
        assert_eq!(get(dropped, "channel"), Some(&Py::int(1usize)));
        assert_eq!(get(dropped, "folded"), Some(&Py::int(3usize)));
        assert_eq!(get(dropped, "kept"), Some(&Py::int(1usize)));

        // A run that dropped nothing says nothing about it.
        let clean = identity
            .returned(
                Boundary {
                    id: "opr-returned".into(),
                    at: 14.0,
                },
                "ent-reply-turn",
                "dispatch-completion",
                &outcome(DeliveryState::Supplied),
                None,
            )
            .unwrap();
        assert!(
            get(
                object(clean.detail.as_ref(), "detail").unwrap(),
                "events_dropped"
            )
            .is_none()
        );
    }

    /// USAGE COMES FROM THE FOLD TOO, not from a reverse scan of the bounded sample. A
    /// `usage_update` past the sample's bound must still be the one recorded, the same way
    /// `a_runs_answer_comes_from_its_fold_and_what_was_dropped_is_recorded` proves it for text
    /// (pmrev finding, 2026-12-03: `outcome_usage` still scanned `outcome.updates` alone).
    #[test]
    fn a_runs_usage_comes_from_its_fold_not_the_sample() {
        let identity = EndIdentity::from_start(&start()).unwrap();
        let mut truncated = outcome(DeliveryState::Supplied);
        truncated.folded.observe(&TimedUpdate {
            at: 10.0,
            message: json!({"params": {"update": {
                "sessionUpdate": "usage_update",
                "used": 1000,
                "size": 200000,
                "turn": {"cost": {"amount": 0.01, "currency": "USD"}}
            }}}),
        });
        truncated.folded.observe(&TimedUpdate {
            at: 11.0,
            message: json!({"params": {"update": {
                "sessionUpdate": "usage_update",
                "used": 90000,
                "size": 200000,
                "turn": {"cost": {"amount": 0.42, "currency": "USD"}}
            }}}),
        });
        truncated.updates.truncate(0); // the sample never saw either usage_update

        let returned = identity
            .returned(
                Boundary {
                    id: "opr-returned".into(),
                    at: 14.0,
                },
                "ent-reply-turn",
                "dispatch-completion",
                &truncated,
                None,
            )
            .unwrap();
        let detail = object(returned.detail.as_ref(), "detail").unwrap();
        assert_eq!(
            get(detail, "context_used"),
            Some(&Py::int(90000usize)),
            "usage is the fold's last usage_update, not the sample's (which saw none)"
        );
        assert_eq!(get(detail, "context_size"), Some(&Py::int(200000usize)));
        let cost = object(get(detail, "cost"), "cost").unwrap();
        assert_eq!(get(cost, "amount"), Some(&Py::Float(0.42)));
    }

    #[test]
    fn native_outcome_becomes_measured_returned_or_failed_evidence() {
        let identity = EndIdentity::from_start(&start()).unwrap();
        let returned = identity
            .returned(
                Boundary {
                    id: "opr-returned".into(),
                    at: 14.0,
                },
                "ent-reply-turn",
                "dispatch-completion",
                &outcome(DeliveryState::Supplied),
                None,
            )
            .unwrap();
        assert_eq!(returned.act, "result-returned");
        let detail = object(returned.detail.as_ref(), "detail").unwrap();
        assert_eq!(
            get(detail, "collected_text").and_then(Py::as_str),
            Some("hello world")
        );
        let mut cancelled = outcome(DeliveryState::Unconfirmed);
        cancelled.error = Some(NativeError {
            kind: NativeErrorKind::Cancelled,
            phase: "prompt",
            message: "owner stopped the run".into(),
            raw: None,
        });
        let cancelled = identity
            .failed(
                Boundary {
                    id: "opr-cancelled".into(),
                    at: 16.0,
                },
                &cancelled,
                None,
            )
            .unwrap();
        assert_eq!(
            get(
                object(cancelled.detail.as_ref(), "detail").unwrap(),
                "terminal"
            )
            .and_then(Py::as_str),
            Some("cancelled")
        );
        assert!(
            cancelled
                .because
                .as_deref()
                .unwrap()
                .starts_with("terminal 'cancelled', exit None: cancelled: owner stopped the run")
        );

        let mut wrong_node = outcome(DeliveryState::Supplied);
        wrong_node.placement.node = "node-b".into();
        assert!(
            identity
                .returned(
                    Boundary {
                        id: "opr-wrong-node".into(),
                        at: 17.0,
                    },
                    "ent-reply-turn",
                    "dispatch-completion",
                    &wrong_node,
                    None,
                )
                .unwrap_err()
                .contains("identity")
        );
        assert_eq!(get(detail, "reasoning_items"), Some(&Py::int(1)));
        assert_eq!(
            get(detail, "tool_calls")
                .and_then(Py::as_list)
                .unwrap()
                .len(),
            1
        );

        let failed = identity
            .failed(
                Boundary {
                    id: "opr-failed".into(),
                    at: 15.0,
                },
                &outcome(DeliveryState::Failed),
                None,
            )
            .unwrap();
        assert_eq!(failed.act, "delivery-failed");
        assert_eq!(failed.turn.as_deref(), Some("ent-request-turn"));
        let detail = object(failed.detail.as_ref(), "detail").unwrap();
        assert_eq!(
            get(detail, "request").and_then(Py::as_str),
            Some("opr-work")
        );
        assert_eq!(
            get(detail, "collected_text").and_then(Py::as_str),
            Some("hello world")
        );
        assert_eq!(get(detail, "terminal").and_then(Py::as_str), Some("failed"));
    }
}
