//! Record-only runtime-session continuity for native production dispatch.
//!
//! A continuation may prefer the placement that produced its latest resumable session, but the
//! opaque token is not sent until selection and initial consent have produced the exact new basis.
//! The end record retains both MARS's new token and whether an attempted resume actually happened.

use std::path::Path;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Writer};
use mentis_record::{Flow, Param};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::permissions::Consent;
use super::{NativeOutcome, NodeOffer, Placement};

#[derive(Clone, Debug)]
pub struct Previous {
    pub placement: Option<Placement>,
    held: Option<Py>,
    why: String,
}

impl Default for Previous {
    fn default() -> Self {
        Self {
            placement: None,
            held: None,
            why: "no earlier run of this work".into(),
        }
    }
}

impl Previous {
    /// Python's runtime-contract boundary: only an explicit `unsupported` declaration suppresses
    /// an attempt. Unverified and unavailable runtimes are still asked and MARS reports truth.
    pub fn apply_contract(mut self, backend: &Value) -> Self {
        let capability = backend.pointer("/contract/capabilities/native_resume");
        if capability
            .and_then(|value| value.get("state"))
            .and_then(Value::as_str)
            == Some("unsupported")
        {
            let evidence = capability
                .and_then(|value| value.get("evidence"))
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty());
            self.held = None;
            self.why = format!(
                "fresh session: the runtime has no native resume (MARS capability contract{}); the continuation is given the record-derived context",
                evidence.map_or(String::new(), |value| format!(": {value}"))
            );
        }
        self
    }
}

#[derive(Clone, Debug)]
pub struct Decision {
    pub basis: Py,
    pub continuation: bool,
    pub asked: bool,
    pub decided: String,
}

/// The holds written on a request after its newest run started (`dependency::hold`).
pub const INVALIDATING_HOLDS: &str = "SELECT id, detail FROM operational WHERE caused_by = ?1 \
     AND act = 'work-awaited' AND seq > ?2 ORDER BY seq";

pub fn previous(
    writer: &Writer,
    expectation: &str,
    participant: &str,
    offers: &[NodeOffer],
) -> Result<Previous, String> {
    let expectation = expectation.to_owned();
    let participant = participant.to_owned();
    let mut previous = writer
        .run(move |tx| {
            let mut start: Option<(String, String, String, Py, i64)> = None;
            tx.query(
                "SELECT id, actor, runtime, detail, seq FROM operational WHERE caused_by = ?1 \
                 AND act = 'execution-started' ORDER BY at DESC, seq DESC LIMIT 1",
                &[Param::Text(&expectation)],
                &mut |row| {
                    let detail = row
                        .value(3)?
                        .text()
                        .and_then(pyjson::loads)
                        .unwrap_or_else(|| Py::Dict(Vec::new()));
                    start = Some((
                        row.value(0)?.text().unwrap_or_default().to_owned(),
                        row.value(1)?.text().unwrap_or_default().to_owned(),
                        row.value(2)?.text().unwrap_or_default().to_owned(),
                        detail,
                        row.value(4)?.integer().unwrap_or(0),
                    ));
                    Ok(Flow::Stop)
                },
            )?;
            let Some((run, actor, runtime, detail, started_seq)) = start else {
                return Ok((None, None, String::from("no earlier run of this work")));
            };
            // A HOLD SAYING ITS EXECUTION CONTEXT WAS INVALIDATED since that run
            // (`dependency::hold`, context invalidated): the work goes on in a fresh session,
            // composed from the record as it is now, never in the session that held the invalid
            // context.
            let mut invalidated: Option<String> = None;
            tx.query(
                INVALIDATING_HOLDS,
                &[Param::Text(&expectation), Param::Integer(started_seq)],
                &mut |row| {
                    let detail = row.value(1)?.text().and_then(pyjson::loads);
                    if detail
                        .as_ref()
                        .and_then(|d| d.get("context"))
                        .and_then(Py::as_str)
                        == Some("invalidated")
                    {
                        invalidated = Some(row.value(0)?.text().unwrap_or_default().to_owned());
                        return Ok(Flow::Stop);
                    }
                    Ok(Flow::Continue)
                },
            )?;
            if let Some(hold) = invalidated {
                return Ok((
                    None,
                    None,
                    format!("its execution context was invalidated ({hold})"),
                ));
            }
            if actor != participant {
                return Ok((
                    None,
                    None,
                    String::from("the earlier run was another participant's"),
                ));
            }
            let mut held = None;
            tx.query(
                "SELECT detail FROM operational WHERE caused_by = ?1 AND act = 'result-returned' \
                 ORDER BY seq",
                &[Param::Text(&run)],
                &mut |row| {
                    held = row
                        .value(0)?
                        .text()
                        .and_then(pyjson::loads)
                        .and_then(|detail| detail.get("runtime_session").cloned());
                    Ok(Flow::Continue)
                },
            )?;
            let Some(held @ Py::Dict(_)) = held else {
                return Ok((
                    None,
                    None,
                    String::from("the earlier run left no runtime session"),
                ));
            };
            if held
                .get("token")
                .and_then(Py::as_str)
                .is_none_or(str::is_empty)
            {
                return Ok((
                    None,
                    None,
                    String::from("the earlier run left no runtime session"),
                ));
            }
            if held.get("supported") == Some(&Py::Bool(false)) {
                return Ok((
                    None,
                    None,
                    String::from("MARS said that runtime session cannot be resumed"),
                ));
            }
            let node = detail
                .get("node")
                .and_then(Py::as_str)
                .unwrap_or(super::LOCAL)
                .to_owned();
            Ok((Some((node, runtime)), Some(held), String::new()))
        })
        .map_err(|error| format!("native continuity could not read the earlier run: {error}"))?;
    let placement = previous.0.take().and_then(|(node, runtime)| {
        offers
            .iter()
            .find(|offer| offer.node == node)
            .filter(|offer| {
                offer.backends.iter().any(|backend| {
                    backend.get("id").and_then(Value::as_str) == Some(runtime.as_str())
                })
            })
            .map(|offer| Placement {
                node,
                runtime,
                generation: offer.generation,
            })
    });
    Ok(Previous {
        placement,
        held: previous.1,
        why: previous.2,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn decide(
    start: &mut ActRecord,
    run_meta: &mut Map<String, Value>,
    previous: Previous,
    resumed_from: bool,
    workspace: &str,
    consent: &Consent,
) -> Result<Decision, String> {
    let participant = start.actor.clone();
    let backend = start.runtime.clone();
    let conversation = start.conversation.clone().unwrap_or_default();
    let detail = start
        .detail
        .as_mut()
        .ok_or("native continuity needs the complete start detail")?;
    let basis = basis(
        &participant,
        backend.as_deref(),
        &conversation,
        detail,
        workspace,
        consent,
    )?;
    let mut asked = false;
    let decided = if !resumed_from {
        "not a continuation of the same work".to_owned()
    } else if let Some(held) = previous.held.as_ref() {
        match mismatch(held, &basis) {
            Some(why) => format!("fresh session: {why}"),
            None => {
                let token = held
                    .get("token")
                    .and_then(Py::as_str)
                    .ok_or("the earlier runtime session has no token")?;
                run_meta.insert("mars/resume".into(), json!({"token": token}));
                asked = true;
                "same work, participant, runtime and terms".to_owned()
            }
        }
    } else {
        previous.why
    };
    let note = if asked {
        Some("continuation asked: MARS is asked to resume the runtime session this work's previous run left; whether it did is recorded on this run's end (`continuity`)".to_owned())
    } else if resumed_from {
        Some(format!(
            "a fresh runtime session: {}",
            decided.strip_prefix("fresh session: ").unwrap_or(&decided)
        ))
    } else {
        None
    };
    // AFTER WHAT THE START ALREADY SAYS OF ITS EXECUTION HANDLE (Python: the summon's notes, then
    // the session's): the session note is added, never put in their place.
    let mut notes = match detail.get("continuity") {
        Some(Py::List(held)) => held.clone(),
        _ => Vec::new(),
    };
    notes.extend(note.into_iter().map(Py::str));
    detail.set("continuity", Py::List(notes));
    Ok(Decision {
        basis,
        continuation: resumed_from,
        asked,
        decided,
    })
}

pub fn returned_facts(decision: &Decision, outcome: &NativeOutcome) -> Vec<(&'static str, Py)> {
    let opened_meta = outcome.opened.as_ref().and_then(record_meta);
    let answer_meta = outcome.answer.as_ref().and_then(record_meta);
    let resume = answer_meta
        .and_then(|meta| meta.get("mars/resume"))
        .filter(|resume| {
            resume
                .get("token")
                .and_then(Value::as_str)
                .is_some_and(|token| !token.is_empty())
        })
        .or_else(|| {
            opened_meta
                .and_then(|meta| meta.get("mars/resume"))
                .filter(|resume| {
                    resume
                        .get("token")
                        .and_then(Value::as_str)
                        .is_some_and(|token| !token.is_empty())
                })
        });
    let mut facts = Vec::new();
    if let Some(resume) = resume
        && let Some(token) = resume.get("token").and_then(Value::as_str)
    {
        let mut session = decision.basis.clone();
        session.set("token", Py::str(token));
        session.set("backend", Py::str(&outcome.placement.runtime));
        session.set(
            "supported",
            Py::Bool(resume.get("supported").and_then(Value::as_bool) != Some(false)),
        );
        if let Some(fields) = resume.as_object() {
            for (key, value) in fields {
                if !matches!(key.as_str(), "token" | "backend" | "supported")
                    && let Some(value) = json_py(value)
                {
                    session.set(key, value);
                }
            }
        }
        facts.push(("runtime_session", session));
    }
    if decision.continuation {
        let resumed = opened_meta.and_then(|meta| meta.get("mars/resumed"));
        let (did_resume, why) = if !decision.asked {
            (false, decision.decided.as_str())
        } else if let Some(resumed_obj) = resumed.filter(|value| value.is_object()) {
            (
                resumed_obj
                    .get("resumed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                resumed_obj
                    .get("why")
                    .and_then(Value::as_str)
                    .filter(|why| !why.is_empty())
                    .unwrap_or(&decision.decided),
            )
        } else {
            (false, "MARS did not say it resumed the session")
        };
        facts.push((
            "continuity",
            pyjson::dict([
                ("asked", Py::Bool(decision.asked)),
                ("resumed", Py::Bool(did_resume)),
                ("why", Py::str(why)),
                ("decided", Py::str(&decision.decided)),
            ]),
        ));
    }
    facts
}

fn record_meta(value: &Value) -> Option<&Value> {
    value
        .pointer("/result/_meta")
        .or_else(|| value.pointer("/_meta"))
        .or_else(|| value.pointer("/result/field_meta"))
        .or_else(|| value.pointer("/field_meta"))
}

fn basis(
    participant: &str,
    backend: Option<&str>,
    conversation: &str,
    detail: &Py,
    workspace: &str,
    consent: &Consent,
) -> Result<Py, String> {
    let admission = detail
        .get("dispatch_admission")
        .cloned()
        .unwrap_or(Py::None);
    let authority = detail.get("authority").cloned().unwrap_or(Py::None);
    let managed = admission
        .get("managed_context")
        .filter(|value| value.truthy())
        .map(|frozen| {
            let asking = frozen.get("asking");
            pyjson::dict([
                (
                    "context_digest",
                    frozen.get("context_digest").cloned().unwrap_or(Py::None),
                ),
                (
                    "policy_version",
                    frozen.get("policy_version").cloned().unwrap_or(Py::None),
                ),
                (
                    "asking_turn",
                    asking
                        .and_then(|value| value.get("turn"))
                        .cloned()
                        .unwrap_or(Py::None),
                ),
                (
                    "asking_revision",
                    asking
                        .and_then(|value| value.get("revision"))
                        .cloned()
                        .unwrap_or(Py::None),
                ),
                (
                    "parts_digest",
                    asking
                        .and_then(|value| value.get("parts_digest"))
                        .cloned()
                        .unwrap_or(Py::None),
                ),
            ])
        });
    let model = detail
        .get("effective_model")
        .or_else(|| detail.get("selected_model"))
        .cloned()
        .unwrap_or(Py::None);
    let directories = sorted_strings(consent.workspaces.iter().map(|path| normalized(path)));
    let authority = pyjson::dict([
        ("scope", authority.get("scope").cloned().unwrap_or(Py::None)),
        ("organising", sorted_py_strings(authority.get("organising"))),
        ("permitted", sorted_py_strings(authority.get("permitted"))),
    ]);
    let consent_basis = pyjson::dict([
        ("mode", Py::str(&consent.mode)),
        (
            "workspaces",
            Py::List(sorted_strings(consent.workspaces.iter().cloned())),
        ),
        (
            "categories",
            Py::List(sorted_strings(consent.categories.iter().cloned())),
        ),
        (
            "tools",
            Py::List(sorted_strings(consent.tools.iter().cloned())),
        ),
        ("research", Py::Bool(consent.research)),
    ]);
    let holding = admission
        .get("governing_components")
        .and_then(Py::as_list)
        .into_iter()
        .flatten()
        .filter_map(|component| component.get("id").and_then(Py::as_str))
        .map(str::to_owned);
    let mut holding = holding.collect::<Vec<_>>();
    holding.sort();
    holding.dedup();
    let digest = Sha256::digest(holding.join("|").as_bytes());
    let governing = digest[..5]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    // The Workflow-change line the run was told, "" for a Workflow that never changed.
    let workflow = Py::str(
        admission
            .get("workflow_line")
            .and_then(Py::as_str)
            .unwrap_or(""),
    );
    // `address.context`, with a managed request's context digest appended as Python's dispatch
    // appends it (`address.context + "#" + managed["context_digest"]`).
    let mut context = format!("{conversation}#{governing}");
    if let Some(digest) = managed
        .as_ref()
        .and_then(|managed| managed.get("context_digest"))
        .and_then(Py::as_str)
    {
        context.push('#');
        context.push_str(digest);
    }
    let mut fields = vec![
        ("participant".into(), Py::str(participant)),
        ("backend".into(), Py::opt_str(backend)),
        ("model".into(), model),
        ("context".into(), Py::str(context)),
        ("workspace".into(), Py::str(normalized(workspace))),
        ("directories".into(), Py::List(directories)),
        ("authority".into(), Py::str(signature(&authority))),
        ("consent".into(), Py::str(signature(&consent_basis))),
        ("workflow".into(), Py::str(signature(&workflow))),
    ];
    if let Some(managed) = managed {
        fields.push(("managed_context".into(), managed));
    }
    Ok(Py::Dict(fields))
}

fn mismatch(held: &Py, now: &Py) -> Option<&'static str> {
    for (key, words) in [
        ("participant", "a different participant"),
        ("backend", "a different runtime"),
        ("model", "a different model"),
        ("workspace", "a different workspace"),
        ("directories", "different additional directories"),
        ("context", "the governing material changed"),
        ("managed_context", "the managed request context changed"),
        ("workflow", "the Workflow changed"),
        ("authority", "what the work may do changed"),
        ("consent", "the run consent changed"),
    ] {
        if held.get(key) != now.get(key) {
            return Some(words);
        }
    }
    None
}

fn signature(value: &Py) -> String {
    let sorted = sorted(value);
    let digest = Sha256::digest(sorted.dumps().as_bytes());
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn sorted(value: &Py) -> Py {
    match value {
        Py::List(items) => Py::List(items.iter().map(sorted).collect()),
        Py::Dict(fields) => {
            let mut fields = fields
                .iter()
                .map(|(key, value)| (key.clone(), sorted(value)))
                .collect::<Vec<_>>();
            fields.sort_by(|left, right| left.0.cmp(&right.0));
            Py::Dict(fields)
        }
        value => value.clone(),
    }
}

fn sorted_py_strings(value: Option<&Py>) -> Py {
    let values = value
        .and_then(Py::as_list)
        .into_iter()
        .flatten()
        .filter_map(Py::as_str)
        .map(str::to_owned);
    Py::List(sorted_strings(values))
}

fn sorted_strings(values: impl Iterator<Item = String>) -> Vec<Py> {
    let mut values = values.collect::<Vec<_>>();
    values.sort();
    values.dedup();
    values.into_iter().map(Py::str).collect()
}

fn normalized(path: &str) -> String {
    let absolute = std::path::absolute(Path::new(path)).unwrap_or_else(|_| Path::new(path).into());
    let mut value = absolute.to_string_lossy().into_owned();
    if cfg!(windows) {
        value.make_ascii_lowercase();
    }
    value
}

fn json_py(value: &Value) -> Option<Py> {
    pyjson::loads(&value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mars::{DeliveryEvidence, DeliveryState, NativeOutcome};
    use mentis_record::pyjson::dict;

    fn start() -> ActRecord {
        ActRecord {
            id: "opr-start".into(),
            actor: "ent-agent".into(),
            act: "execution-started".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-turn".into()),
            execution: Some("exe-run".into()),
            runtime: Some("codex".into()),
            caused_by: Some("opr-request".into()),
            detail: Some(dict([
                (
                    "authority",
                    dict([
                        ("scope", Py::str("worker")),
                        ("organising", Py::List(Vec::new())),
                        ("permitted", Py::List(vec![Py::str("respond")])),
                    ]),
                ),
                ("effective_model", Py::str("gpt-6")),
                ("reused", Py::Bool(false)),
                ("continuity", Py::List(Vec::new())),
                (
                    "dispatch_admission",
                    dict([
                        ("governed", Py::List(vec![Py::str("ent-workflow")])),
                        (
                            "governing_components",
                            Py::List(vec![dict([
                                ("id", Py::str("ent-workflow")),
                                ("body_sha256", Py::str("abcd")),
                            ])]),
                        ),
                        ("managed_context", Py::None),
                    ]),
                ),
            ])),
            ..ActRecord::default()
        }
    }

    fn consent() -> Consent {
        Consent {
            mode: "task".into(),
            workspaces: vec!["C:\\Work\\Repo".into()],
            categories: vec!["test".into(), "build".into()],
            tools: Vec::new(),
            research: false,
        }
    }

    #[test]
    fn matching_continuation_prefers_and_sends_only_the_recorded_token() {
        let mut first = start();
        let initial = decide(
            &mut first,
            &mut Map::new(),
            Previous::default(),
            false,
            "C:\\Work\\Repo",
            &consent(),
        )
        .unwrap();
        let mut held = initial.basis;
        held.set("token", Py::str("opaque-token"));
        held.set("supported", Py::Bool(true));
        let previous = Previous {
            placement: Some(Placement {
                node: "devbox".into(),
                runtime: "codex".into(),
                generation: 9,
            }),
            held: Some(held),
            why: String::new(),
        };
        let mut continued = start();
        let mut meta = Map::new();
        let decision = decide(
            &mut continued,
            &mut meta,
            previous,
            true,
            "C:\\Work\\Repo",
            &consent(),
        )
        .unwrap();
        assert!(decision.asked);
        assert_eq!(meta["mars/resume"], json!({"token": "opaque-token"}));
        assert_eq!(
            continued.detail.as_ref().unwrap().get("reused"),
            Some(&Py::Bool(false))
        );
    }

    #[test]
    fn changed_consent_forces_fresh_and_end_evidence_reports_mars_truth() {
        let mut first = start();
        let initial = decide(
            &mut first,
            &mut Map::new(),
            Previous::default(),
            false,
            "C:\\Work\\Repo",
            &consent(),
        )
        .unwrap();
        let mut held = initial.basis.clone();
        held.set("token", Py::str("opaque-token"));
        let previous = Previous {
            placement: None,
            held: Some(held),
            why: String::new(),
        };
        let mut narrowed = consent();
        narrowed.mode = "deny".into();
        let mut continued = start();
        let mut meta = Map::new();
        let fresh = decide(
            &mut continued,
            &mut meta,
            previous,
            true,
            "C:\\Work\\Repo",
            &narrowed,
        )
        .unwrap();
        assert!(!fresh.asked);
        assert!(meta.get("mars/resume").is_none());
        assert_eq!(fresh.decided, "fresh session: the run consent changed");

        let asked = Decision {
            basis: initial.basis,
            continuation: true,
            asked: true,
            decided: "same work, participant, runtime and terms".into(),
        };
        let outcome = NativeOutcome {
            instance: "exe-run".into(),
            placement: Placement {
                node: "local".into(),
                runtime: "codex".into(),
                generation: 1,
            },
            session: Some("mars-session".into()),
            opened: Some(json!({"result": {"sessionId": "mars-session", "_meta": {
                "mars/resume": {"token": "new-token", "supported": true},
                "mars/resumed": {"resumed": false, "why": "runtime rejected the token"}
            }}})),
            updates: Vec::new(),
            folded: Default::default(),
            answer: None,
            delivery: DeliveryEvidence {
                state: DeliveryState::Supplied,
                reservation: None,
                detail: None,
                acknowledged: true,
                sent_at: Some(1.0),
                acknowledged_at: Some(2.0),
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
        };
        let facts = returned_facts(&asked, &outcome);
        let continuity = facts
            .iter()
            .find(|(key, _)| *key == "continuity")
            .unwrap()
            .1
            .clone();
        assert_eq!(continuity.get("resumed"), Some(&Py::Bool(false)));
        assert_eq!(
            continuity.get("why").and_then(Py::as_str),
            Some("runtime rejected the token")
        );
        let session = facts
            .iter()
            .find(|(key, _)| *key == "runtime_session")
            .unwrap()
            .1
            .clone();
        assert_eq!(session.get("token").and_then(Py::as_str), Some("new-token"));
    }
}
