//! What a native run is told governs it: `mentis_ops::compose` asked for one request, as
//! `dispatch` asks `Conversations.compose` and then `condense` and `render`
//! (`mentis/web/dispatch.py`, "composed" and "condensed").
//!
//! One composition serves three readers, as in Python: the prompt (the rendered text), the run's
//! grant (`delivered`, the governing ids) and the delivery record written when the run has ended
//! (`behavioural_sources`, each with the level it crossed at).

use std::collections::HashMap;
use std::path::Path;

use mentis_ops::OpError;
use mentis_ops::compose::{self, Args, Repository};
use mentis_record::pyjson::{self, Py};
use mentis_record::write::{DeliveryRecord, WriteError, Writer};

use super::admission::Authored;
use crate::artifacts::{InTxn, Rec, Stop};

/// One request's composition, condensed and rendered.
#[derive(Clone, Debug, PartialEq)]
pub struct Composed {
    /// What the run reads: `render(condense(...))`.
    pub rendered: String,
    /// `Composition.governing_ids`: what the run's grant says it was told governs it.
    pub delivered: Vec<String>,
    /// `Composition.sources`, each row with the request it was composed for and its level.
    pub sources: Py,
    /// The `Done when:` of the Workflow step this work was delegated for, when it has one.
    pub done_when: Option<String>,
    /// Why the knowledge channel is not in `rendered`, where the question's material is not
    /// ranked natively yet. Said to whoever reads the run's record; never passed off as nothing.
    pub knowledge_unread: Option<String>,
    /// The composition part of the run's `delivery_plan` (`observe::plan_components`): digests,
    /// sizes, ids, levels and reason codes, no text.
    pub plan: Py,
    /// WHAT THE RUN MAY READ, offered by reference for exactly what it was delivered
    /// (`delivered`), not for the admission's own read of what governs (delivery-fix F5): the
    /// note the prompt says, and the object references told beside it.
    pub offered: String,
    pub objects: String,
    /// The artifact ids `offered` lists (observability: the delivery plan's references).
    pub offered_refs: Vec<String>,
}

impl Composed {
    /// A composition that delivers nothing: a prompt composed with it says no governing
    /// material. Production dispatch never uses it (a composition that fails refuses the start);
    /// it is for callers that compose a prompt's other parts on their own.
    pub fn nothing() -> Self {
        Self {
            rendered: String::new(),
            delivered: Vec::new(),
            sources: Py::List(Vec::new()),
            done_when: None,
            knowledge_unread: None,
            offered: String::new(),
            objects: String::new(),
            offered_refs: Vec::new(),
            plan: Py::Dict(Vec::new()),
        }
    }
}

/// `Conversations.activity_named`: the newest assigning act that says, else the request's own.
pub(crate) fn activity_named(rec: &mut Rec<'_, '_>, expectation: &str) -> Result<Option<Py>, String> {
    let read = |stop: Stop| match stop {
        Stop::Forward(why) => why.to_string(),
        Stop::Write(error) => error.to_string(),
    };
    let mut acts = rec.children(expectation).map_err(read)?;
    // `sorted(..., key=at, reverse=True)`: newest first, equal `at`s in write order.
    acts.sort_by(|x, y| y.at.total_cmp(&x.at));
    let says = |detail: &Py| matches!(detail, Py::Dict(items) if items.iter().any(|(k, _)| k == "activity"));
    if let Some(act) = acts
        .iter()
        .find(|act| act.is("expectation-assigned") && says(&act.detail))
    {
        return Ok(act.detail.get("activity").filter(|a| a.truthy()).cloned());
    }
    let exp = rec.expectation(Some(expectation)).map_err(read)?;
    Ok(exp
        .and_then(|exp| exp.detail.get("activity").cloned())
        .filter(Py::truthy))
}

/// Compose, condense and render for this request. `Err` says why nothing was composed here: a
/// shape the composer does not read yet, or a failed read; the dispatch is then refused
/// (delivery-fix F5), never sent with governing material rendered some other way.
///
/// `objects`: what the engine said of the request's object references (`objectref::prepare`),
/// so the note offering what the run may read is said for what this composition delivered.
pub fn compose(
    writer: &Writer,
    root: &Path,
    authored: &Authored,
    objects: Option<&crate::objectref::Prepared>,
) -> Result<Composed, String> {
    let root = root.to_path_buf();
    let authored = authored.clone();
    let objects = objects.cloned();
    writer
        .run(move |tx| {
            let activity = {
                let mut rec = Rec::new(tx, &root);
                activity_named(&mut rec, &authored.expectation)
            };
            let activity = match activity {
                Ok(activity) => activity,
                Err(why) => return Ok(Err(why)),
            };
            let mut composed = {
                let mut scope = InTxn { tx, n: 0 };
                match composed_in(&mut scope, &root, &authored, activity.as_ref()) {
                    Ok(composed) => composed,
                    Err(why) => return Ok(Err(why.to_string())),
                }
            };
            let mut rec = Rec::new(tx, &root);
            if let Some(objects) = objects.as_ref() {
                rec.objects = Some(objects.readings.clone());
            }
            let (offered, told, offered_refs) = super::admission::told_notes(
                &mut rec,
                &authored.expectation,
                objects.as_ref(),
                composed.delivered.clone(),
            )?;
            composed.offered = offered;
            composed.objects = told;
            composed.offered_refs = offered_refs;
            Ok(Ok(composed))
        })
        .map_err(|error: WriteError| error.to_string())?
}

fn composed_in(
    scope: &mut InTxn<'_, '_>,
    root: &Path,
    authored: &Authored,
    activity: Option<&Py>,
) -> Result<Composed, OpError> {
    // THE WORK TEXT IS THE QUESTION: the request's own words, on a resumed or restarted run too.
    let question = authored.work.as_str();
    let composition = compose::compose_with_files(
        scope,
        &Args {
            conversation: &authored.conversation,
            participant: &authored.participant,
            persona: authored.persona.as_deref(),
            behavioural: &authored.governed,
            question: Some(question),
            activity,
            carrying: Some(&authored.turn),
            request: "",
        },
        root,
    )?;
    let deliveries = compose::condense(
        scope,
        &composition,
        &[],
        Some(question),
        Repository::Declared(authored.repository.as_ref()),
    )?;
    let rendered = compose::render(&composition, &deliveries)?;
    let pieces = compose::render_pieces(&composition, &deliveries)?;
    // `record_delivery`: each row with the request it was composed for, then its level and what
    // it rendered as (`condense.rendered_record`: characters and digest, never the text). Python
    // keys them by (source, scope), so the last delivery of a pair is the one recorded.
    let mut levels: HashMap<(Option<String>, String), Py> = HashMap::new();
    for ((component, delivery), piece) in composition
        .components
        .iter()
        .zip(&deliveries)
        .zip(&pieces)
    {
        let mut row = compose::recorded(delivery);
        row.set("rendered_chars", Py::int(piece.text.chars().count() as i64));
        row.set(
            "rendered_sha256",
            Py::str(super::manifest::sha256_hex(&piece.text)),
        );
        if let Some(group) = piece.group {
            row.set("group", Py::str(group));
        }
        levels.insert(
            (component.source_id.clone(), component.scope.clone()),
            row,
        );
    }
    let plan = super::observe::plan_components(&composition, &deliveries, &pieces);
    let mut sources = Vec::new();
    for (component, mut row) in composition.components.iter().zip(composition.sources()) {
        row.set("for_expectation", Py::str(&authored.expectation));
        if let Some(Py::Dict(level)) =
            levels.get(&(component.source_id.clone(), component.scope.clone()))
        {
            for (name, value) in level {
                row.set(name, value.clone());
            }
        }
        sources.push(row);
    }
    let mut done_when = None;
    for component in &composition.components {
        if component.activity.as_deref().is_none_or(str::is_empty) {
            continue;
        }
        // THE STEP'S OWN, as the component holds it: its text also says the Workflow's own
        // completion (delivery correction C3).
        if let Some(done) = component.step_done_when.as_deref().filter(|d| !d.is_empty()) {
            done_when = Some(done.to_owned());
        }
    }
    Ok(Composed {
        rendered,
        delivered: composition.governing_ids(),
        sources: Py::List(sources),
        done_when,
        knowledge_unread: composition.knowledge_unread,
        plan,
        offered: String::new(),
        objects: String::new(),
        offered_refs: Vec::new(),
    })
}

/// `Conversations.record_delivery` for a native run that started: what crossed, to whom, by what
/// means, from where, and how much of each. One record, written once the run has ended.
#[allow(clippy::too_many_arguments)]
pub fn delivery(
    id: String,
    composed: &Composed,
    authored: &Authored,
    execution: &str,
    runtime: Option<&str>,
    resumed_session: bool,
    reported_done: bool,
    at: f64,
) -> DeliveryRecord {
    DeliveryRecord {
        id,
        execution: execution.to_owned(),
        conversation: Some(authored.conversation.clone()),
        participant: Some(authored.participant.clone()),
        runtime: runtime.map(str::to_owned),
        mechanism: if resumed_session {
            "resumed-session"
        } else {
            "dispatch"
        }
        .to_owned(),
        at,
        material: pyjson::Py::List(Vec::new()),
        behavioural_sources: Some(composed.sources.clone()),
        operation_ok: reported_done,
    }
}

const RUN_END: &str = "SELECT execution, runtime, detail FROM operational WHERE id = ?1 LIMIT 1";
/// A managed exchange's context was supplied to this execution: its delivery audit says so, at
/// whatever moment, whatever became of the turn afterwards (`dispatch`'s `managed_supplied`).
const SUPPLIED: &str = "SELECT 1 FROM operational WHERE execution = ?1 \
     AND +act = 'magnet-context-execution' AND json_extract(detail, '$.state') = 'supplied' LIMIT 1";

pub const STATEMENTS: &[&str] = &[RUN_END, SUPPLIED];

/// Write the delivery record of a run whose end act is `end`, reading from that act what the
/// record says of the run: its execution and runtime, whether it reported done, and whether its
/// session was a resumed one (which held this material already and was not sent it again).
///
/// A MANAGED EXCHANGE records one only where its context was supplied, as Python does; an ordinary
/// run's caller has already asked whether its agent session opened. `Ok(false)`: nothing crossed,
/// and nothing was written.
pub fn record_delivery(
    writer: &Writer,
    id: String,
    composed: &Composed,
    authored: &Authored,
    end: &str,
    at: f64,
) -> Result<bool, String> {
    let (composed, authored, end) = (composed.clone(), authored.clone(), end.to_owned());
    writer
        .run(move |tx| {
            let mut found: Option<(Option<String>, Option<String>, Py)> = None;
            tx.query(RUN_END, &[mentis_record::Param::Text(&end)], &mut |row| {
                let text = |column: usize| -> Result<Option<String>, mentis_record::RecordError> {
                    Ok(match row.value(column)? {
                        mentis_record::Value::Text(bytes) => {
                            Some(String::from_utf8_lossy(bytes).into_owned())
                        }
                        _ => None,
                    })
                };
                let detail = text(2)?
                    .and_then(|detail| pyjson::loads(&detail))
                    .unwrap_or(Py::None);
                found = Some((text(0)?, text(1)?, detail));
                Ok(mentis_record::Flow::Stop)
            })?;
            let Some((execution, runtime, detail)) = found else {
                return Err(WriteError::Refused {
                    detail: format!("the run end {end} is not in the record"),
                });
            };
            let Some(execution) = execution else {
                return Err(WriteError::Refused {
                    detail: format!("the run end {end} names no execution"),
                });
            };
            if authored.managed.is_some() {
                let mut supplied = false;
                tx.query(
                    SUPPLIED,
                    &[mentis_record::Param::Text(&execution)],
                    &mut |_| {
                        supplied = true;
                        Ok(mentis_record::Flow::Stop)
                    },
                )?;
                if !supplied {
                    return Ok(false);
                }
            }
            let reported_done =
                detail.get("terminal").and_then(Py::as_str) == Some("reported_done");
            let resumed = detail
                .get("runtime_evidence")
                .and_then(|evidence| evidence.get("resumed"))
                .and_then(|resumed| resumed.get("resumed"))
                == Some(&Py::Bool(true));
            tx.append_delivery(&delivery(
                id,
                &composed,
                &authored,
                &execution,
                runtime.as_deref(),
                resumed,
                reported_done,
                at,
            ))
            .map(|_| true)
        })
        .map_err(|error| format!("the delivery record was not written: {error}"))
}
