//! Transactional admission and delivery audit for a managed Magnet request.
//!
//! The routed snapshot is inert provenance, not authority. Immediately before prompt bytes cross,
//! this module re-reads it and the authored Turn under the one writer, checks the exact run grant,
//! then appends the send-1 reservation in the same transaction as `execution-started`. Later
//! delivery evidence is accepted only when it carries that reservation; `supplied` additionally
//! requires the native transport's acknowledgement of this prompt.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Txn, WriteError, Writer};
use mentis_record::{Flow, Param, sha256_hex};
use serde_json::Value;

use crate::artifacts::{Rec, Stop};
use crate::session_grant;

use super::durable::{StartCheck, StartCommit, StartRefusal};
use super::policy::NativeStartPolicy;
use super::{DeliveryEvidence, DeliveryState};

const ROUTED: &str = "agent-request-routed";
const AUDIT: &str = "magnet-context-execution";
const POLICY: &str = "magnet-ordinary-v1";
/// Point lookup used when accepting delivery evidence. Kept public for the query-plan and
/// tenfold-history guard in the integration test.
pub const RESERVATION_READ: &str = "SELECT 1 FROM operational WHERE id = ?1 AND +act = 'magnet-context-execution' \
     AND execution = ?2 AND caused_by = ?3 AND json_extract(detail, '$.state') = 'reserved' \
     AND json_extract(detail, '$.run') = ?4 AND json_extract(detail, '$.send') = 1 LIMIT 1";
/// Bounded newest-event lookup used to re-establish a selected Perspective at send time.
pub const PERSPECTIVE_EVENT_READ: &str = "SELECT seq, detail FROM operational \
     WHERE act = 'magnet-perspective-event' AND json_extract(detail, '$.magnet') = ?1 \
     AND json_extract(detail, '$.perspective') = ?2 AND json_extract(detail, '$.event') = ?3 \
     ORDER BY seq DESC LIMIT 1";
/// A Topic's authoritative Conversation is its `topic-of` link, not its mutable label.
pub const PERSPECTIVE_HOME_READ: &str = "SELECT link_to FROM entry WHERE link_from = ?1 \
     AND link_relation = 'topic-of' ORDER BY seq LIMIT 1";

pub type DeliveryObserver = Box<dyn FnMut(&DeliveryEvidence) + Send + 'static>;

/// Everything a prepared managed prompt installs at the durable seam.
pub struct ManagedHooks {
    pub check: StartCheck,
    pub after_start: StartCommit,
    pub on_refusal: StartRefusal,
    pub reservation: Value,
    pub on_delivery: DeliveryObserver,
}

#[derive(Clone)]
struct Identity {
    root: PathBuf,
    brain: String,
    request: String,
    turn: String,
    conversation: String,
    run: String,
    execution: String,
    participant: String,
    runtime: String,
    frozen: Py,
    grant: Py,
    payloads: Py,
    reservation_id: String,
}

/// Build the managed hooks from already-frozen routed provenance and the grant that will be in
/// force for this exact run. Construction validates shape only; record truth is checked in `check`.
#[allow(clippy::too_many_arguments)]
pub fn prepare(
    writer: Writer,
    root: impl AsRef<Path>,
    brain: impl Into<String>,
    start: &ActRecord,
    frozen: Py,
    grant: Py,
    prepared_payloads: Py,
    reservation_id: Option<String>,
    policy: NativeStartPolicy,
) -> Result<ManagedHooks, String> {
    let identity = Identity {
        root: root.as_ref().to_path_buf(),
        brain: required_text(brain.into(), "serving Brain")?,
        request: required(start.caused_by.as_deref(), "start.caused_by")?.into(),
        turn: required(start.turn.as_deref(), "start.turn")?.into(),
        conversation: required(start.conversation.as_deref(), "start.conversation")?.into(),
        run: required(Some(start.id.as_str()), "start.id")?.into(),
        execution: required(start.execution.as_deref(), "start.execution")?.into(),
        participant: required(Some(start.actor.as_str()), "start.actor")?.into(),
        runtime: required(start.runtime.as_deref(), "start.runtime")?.into(),
        frozen,
        grant,
        payloads: prepared_payloads,
        reservation_id: reservation_id.unwrap_or_else(fresh_id),
    };
    validate_static(&identity)?;
    let reservation = reservation(&identity)?;

    let checked = identity.clone();
    let check: StartCheck = Box::new(move |tx| {
        policy.managed().admit(tx)?;
        verify(tx, &checked)
    });

    let reserved = identity.clone();
    let after_start: StartCommit = Box::new(move |tx| {
        // `execution-started` was appended immediately before this callback in this transaction.
        audit(
            tx,
            &reserved,
            &reserved.reservation_id,
            "reserved",
            None,
            None,
        )
    });

    let refused_identity = identity.clone();
    let refusal_writer = writer.clone();
    let on_refusal: StartRefusal = Box::new(move |reason| {
        let id = fresh_id();
        let reason = reason.to_owned();
        refusal_writer
            .run(move |tx| audit(tx, &refused_identity, &id, "refused", Some(&reason), None))
            .map_err(|error| format!("managed refusal was not audited: {error}"))
    });

    let observed = identity;
    let expected = reservation.clone();
    let mut prior = std::collections::HashSet::new();
    let on_delivery: DeliveryObserver = Box::new(move |evidence| {
        let mut state = evidence.state;
        if matches!(state, DeliveryState::Sent | DeliveryState::Supplied)
            && (evidence.reservation.as_ref() != Some(&expected)
                || (state == DeliveryState::Supplied && !evidence.acknowledged))
        {
            state = DeliveryState::Unconfirmed;
        }
        let state_name = delivery_name(state);
        if !prior.insert(state_name) {
            return;
        }
        let detail = delivery_detail(evidence, state);
        let reason = evidence.detail.clone();
        // This is deliberately synchronous: when the observer returns successfully, its audit is
        // flushed by the writer. A failure cannot manufacture supplied evidence; startup recovery
        // can still see the committed reservation and the run's retained transport outcome.
        let id = fresh_id();
        let _ = writer.run({
            let observed = observed.clone();
            move |tx| {
                if matches!(state, DeliveryState::Sent | DeliveryState::Supplied)
                    && !reservation_exists(tx, &observed)?
                {
                    return audit(
                        tx,
                        &observed,
                        &id,
                        "unconfirmed",
                        Some("the committed managed reservation could not be confirmed"),
                        Some(detail),
                    );
                }
                audit(
                    tx,
                    &observed,
                    &id,
                    state_name,
                    reason.as_deref(),
                    Some(detail),
                )
            }
        });
    });

    Ok(ManagedHooks {
        check,
        after_start,
        on_refusal,
        reservation,
        on_delivery,
    })
}

fn validate_static(i: &Identity) -> Result<(), String> {
    let context = object(&i.frozen, "managed context")?;
    for (name, expected) in [
        ("turn", i.turn.as_str()),
        ("authored_version", i.turn.as_str()),
        ("conversation", i.conversation.as_str()),
        (
            "author",
            i.frozen.get("author").and_then(Py::as_str).unwrap_or(""),
        ),
        ("policy", POLICY),
    ] {
        if field(context, name).and_then(Py::as_str) != Some(expected) || expected.is_empty() {
            return Err(format!("managed context has the wrong {name}"));
        }
    }
    if field(context, "brain").and_then(Py::as_str) != Some(i.brain.as_str()) {
        return Err("managed context belongs to another serving Brain".into());
    }
    if field(context, "managed_context_version").and_then(integer) != Some(1) {
        return Err("managed context is not version 1".into());
    }
    validate_grant(i)?;
    Ok(())
}

fn validate_grant(i: &Identity) -> Result<(), String> {
    let grant = object(&i.grant, "managed run grant")?;
    for (name, expected) in [
        ("instance", i.execution.as_str()),
        ("expectation", i.request.as_str()),
        ("run", i.run.as_str()),
        ("participant", i.participant.as_str()),
        ("conversation", i.conversation.as_str()),
        ("runtime", i.runtime.as_str()),
    ] {
        if field(grant, name).and_then(Py::as_str) != Some(expected) {
            return Err(format!("managed run grant has the wrong {name}"));
        }
    }
    let scope = field(grant, "scope").and_then(Py::as_str).unwrap_or("");
    let magnet = i.frozen.get("magnet").and_then(Py::as_str).unwrap_or("");
    if scope != "worker" && scope != format!("magnet:{magnet}") {
        return Err("managed run grant has the wrong scope".into());
    }
    Ok(())
}

fn verify(tx: &mut Txn<'_>, i: &Identity) -> Result<(), WriteError> {
    let mut rec = Rec::new(tx, &i.root);
    let routes: Vec<_> = rec
        .on_turn(&i.turn)
        .map_err(read_error)?
        .into_iter()
        .filter(|act| act.is(ROUTED))
        .collect();
    if routes.len() != 1 {
        return Err(refused(
            "the managed Turn does not have one routed snapshot",
        ));
    }
    let route = &routes[0];
    if route.actor.as_deref() != i.frozen.get("author").and_then(Py::as_str)
        || route.conversation.as_deref() != Some(i.conversation.as_str())
        || route
            .detail_get("managed_context_version")
            .map_err(read_error)?
            .and_then(integer)
            != Some(1)
        || route.detail_get("managed_context").map_err(read_error)? != Some(&i.frozen)
    {
        return Err(refused(
            "the routed managed snapshot changed or is inconsistent",
        ));
    }

    let mut without_digest = i.frozen.clone();
    remove(&mut without_digest, "context_digest");
    if i.frozen.get("context_digest").and_then(Py::as_str) != Some(digest(&without_digest).as_str())
    {
        return Err(refused(
            "the managed context digest does not match its snapshot",
        ));
    }
    for (left, right) in [
        ("policy_version", "policy"),
        ("brain_instance", "brain"),
        ("definition_digest", "configuration_digest"),
        ("observed_writer", "writer"),
        ("operation", "op"),
        ("selections", "selector"),
    ] {
        if i.frozen.get(left) != i.frozen.get(right) {
            return Err(refused(format!(
                "managed context aliases {left} and {right} disagree"
            )));
        }
    }
    if i.frozen.get("configuration").map(digest).as_deref()
        != i.frozen.get("configuration_digest").and_then(Py::as_str)
    {
        return Err(refused(
            "the frozen Magnet configuration digest does not match",
        ));
    }
    let asking = i
        .frozen
        .get("asking")
        .ok_or_else(|| refused("managed context has no asking identity"))?;
    if asking.get("turn").and_then(Py::as_str) != Some(i.turn.as_str())
        || asking.get("revision") != i.frozen.get("authored_version")
        || asking.get("parts_digest") != i.frozen.get("authored_parts_digest")
        || asking.get("text_digest") != i.frozen.get("text_digest")
    {
        return Err(refused("managed context asking identity is inconsistent"));
    }

    let entry = rec
        .entry(&i.turn)
        .map_err(read_error)?
        .ok_or_else(|| refused("the authored Turn is missing"))?;
    if entry.family.as_deref() != Some("entry")
        || entry.def_name.as_deref() != Some("contribution")
        || entry.attributed_to.as_deref() != i.frozen.get("author").and_then(Py::as_str)
        || entry.written_by.as_deref() != i.frozen.get("observed_writer").and_then(Py::as_str)
    {
        return Err(refused(
            "the authored Turn identity does not match the snapshot",
        ));
    }
    let now = rec
        .presented(&i.turn)
        .map_err(read_error)?
        .ok_or_else(|| refused("the authored Turn is unreadable"))?;
    if now.deleted || now.edited_by.is_some() {
        return Err(refused("the asking message was edited or deleted"));
    }
    let parts = entry
        .body
        .get("parts")
        .cloned()
        .unwrap_or_else(|| Py::List(Vec::new()));
    if Some(digest(&parts).as_str()) != i.frozen.get("authored_parts_digest").and_then(Py::as_str)
        || Some(text_digest(&flow_text(&parts)?).as_str())
            != i.frozen.get("text_digest").and_then(Py::as_str)
    {
        return Err(refused("the authored Turn bytes do not match the snapshot"));
    }
    verify_selector(&mut rec, i)?;
    verify_attachments(&mut rec, &parts)?;
    validate_grant(i).map_err(refused)?;
    Ok(())
}

fn verify_selector(rec: &mut Rec<'_, '_>, i: &Identity) -> Result<(), WriteError> {
    let selector = i
        .frozen
        .get("selector")
        .ok_or_else(|| refused("managed context has no selector"))?;
    if selector.get("version").and_then(integer) != Some(1)
        || selector.get("mode").and_then(Py::as_str) != Some("ordinary")
        || selector.get("configuration_digest") != i.frozen.get("configuration_digest")
    {
        return Err(refused("the managed selector is inconsistent"));
    }
    if let Some(perspective) = selector.get("perspective").filter(|value| value.truthy()) {
        verify_perspective(rec, i, perspective)?;
    }
    let references = selector
        .get("references")
        .and_then(Py::as_list)
        .ok_or_else(|| refused("managed references are not a list"))?;
    if references.len() > 16 {
        return Err(refused("managed context selects more than 16 references"));
    }
    for reference in references {
        let kind = reference.get("kind").and_then(Py::as_str).unwrap_or("");
        let named = reference.get("ref").and_then(Py::as_str).unwrap_or("");
        let expected = reference.get("digest").and_then(Py::as_str).unwrap_or("");
        match kind {
            "post" => {
                let version = reference.get("version").and_then(Py::as_str).unwrap_or("");
                let entry = rec
                    .entry(named)
                    .map_err(read_error)?
                    .ok_or_else(|| refused("a selected post is missing"))?;
                let now = rec
                    .presented(named)
                    .map_err(read_error)?
                    .ok_or_else(|| refused("a selected post is unreadable"))?;
                let parts = entry
                    .body
                    .get("parts")
                    .cloned()
                    .unwrap_or_else(|| Py::List(Vec::new()));
                if named != version
                    || now.deleted
                    || now.edited_by.is_some()
                    || digest(&parts) != expected
                {
                    return Err(refused("a selected post changed or is unavailable"));
                }
            }
            "artifact" if rec.held_exact(named, Some(expected)).map_err(read_error)? => {}
            "artifact" => return Err(refused("a selected artifact changed or is unavailable")),
            "collected_item" => {
                return Err(refused(
                    "native managed admission cannot confirm this collected item yet",
                ));
            }
            _ => return Err(refused("a managed reference is malformed")),
        }
    }
    Ok(())
}

fn verify_perspective(
    rec: &mut Rec<'_, '_>,
    i: &Identity,
    perspective: &Py,
) -> Result<(), WriteError> {
    let id = perspective
        .get("id")
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| refused("a saved Perspective has no identity"))?;
    let question_ref = perspective
        .get("question_ref")
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| refused("a saved Perspective has no question artifact"))?;
    let question_digest = perspective
        .get("question_digest")
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| refused("a saved Perspective has no question digest"))?;
    let magnet = i
        .frozen
        .get("magnet")
        .and_then(Py::as_str)
        .ok_or_else(|| refused("managed context has no Magnet identity"))?;

    let created = perspective_event(rec, magnet, id, "created")?;
    let question = perspective_event(rec, magnet, id, "question")?;
    let retired = perspective_event(rec, magnet, id, "retired")?;
    let resumed = perspective_event(rec, magnet, id, "resumed")?;
    let home = perspective_home(rec, id)?;
    let live = retired.as_ref().is_none_or(|(retired, _)| {
        resumed
            .as_ref()
            .is_some_and(|(resumed, _)| resumed > retired)
    });
    let Some((_, question)) = question else {
        return Err(refused("this saved question changed or is unavailable"));
    };
    if created.is_none() || home.as_deref() != Some(i.conversation.as_str()) || !live {
        return Err(refused("this saved question changed or is unavailable"));
    }
    let snapshot = question.get("snapshot").unwrap_or(&Py::None);
    if snapshot.get("ref").and_then(Py::as_str) != Some(question_ref)
        || snapshot.get("digest").and_then(Py::as_str) != Some(question_digest)
        || !rec
            .held_exact(question_ref, Some(question_digest))
            .map_err(read_error)?
    {
        return Err(refused("this saved question changed or is unavailable"));
    }
    let words = question
        .get("data")
        .and_then(|data| data.get("text"))
        .and_then(Py::as_str)
        .ok_or_else(|| refused("this saved question changed or is unavailable"))?;
    let mut hydrated = perspective.clone();
    hydrated.set("question", Py::str(words));
    if i.frozen.get("question").map(canonical).as_deref() != Some(canonical(&hydrated).as_str()) {
        return Err(refused(
            "the frozen saved question does not match its record",
        ));
    }
    Ok(())
}

fn perspective_event(
    rec: &mut Rec<'_, '_>,
    magnet: &str,
    perspective: &str,
    event: &str,
) -> Result<Option<(i64, Py)>, WriteError> {
    let mut found = None;
    rec.tx.query(
        PERSPECTIVE_EVENT_READ,
        &[
            Param::Text(magnet),
            Param::Text(perspective),
            Param::Text(event),
        ],
        &mut |row| {
            let seq = row.value(0)?.integer().unwrap_or(-1);
            let detail = row.value(1)?.text().and_then(pyjson::loads);
            found = detail.map(|detail| (seq, detail));
            Ok(Flow::Stop)
        },
    )?;
    Ok(found)
}

fn perspective_home(
    rec: &mut Rec<'_, '_>,
    perspective: &str,
) -> Result<Option<String>, WriteError> {
    let mut found = None;
    rec.tx.query(
        PERSPECTIVE_HOME_READ,
        &[Param::Text(perspective)],
        &mut |row| {
            found = row.value(0)?.text().map(str::to_owned);
            Ok(Flow::Stop)
        },
    )?;
    Ok(found)
}

fn verify_attachments(rec: &mut Rec<'_, '_>, parts: &Py) -> Result<(), WriteError> {
    for part in parts.as_list().unwrap_or(&[]) {
        if matches!(
            part.get("type").and_then(Py::as_str),
            Some("file" | "image")
        ) {
            let named = part.get("ref").and_then(Py::as_str).unwrap_or("");
            if !rec.held_exact(named, None).map_err(read_error)? {
                return Err(refused("an intentional attachment is unavailable"));
            }
        }
    }
    Ok(())
}

fn reservation(i: &Identity) -> Result<Value, String> {
    let value = pyjson::dict([
        ("id", Py::str(&i.reservation_id)),
        ("turn", Py::str(&i.turn)),
        (
            "authored_version",
            clone_field(&i.frozen, "authored_version")?,
        ),
        ("context_digest", clone_field(&i.frozen, "context_digest")?),
        ("op", clone_field(&i.frozen, "op")?),
        ("execution", Py::str(&i.execution)),
        ("run", Py::str(&i.run)),
        ("send", Py::int(1)),
        ("prepared_payloads", i.payloads.clone()),
        ("grant", i.grant.clone()),
    ]);
    serde_json::from_str(&value.dumps())
        .map_err(|error| format!("managed reservation is not JSON: {error}"))
}

fn audit(
    tx: &mut Txn<'_>,
    i: &Identity,
    id: &str,
    state: &str,
    reason: Option<&str>,
    extra: Option<Py>,
) -> Result<(), WriteError> {
    let mut detail = pyjson::dict([
        ("state", Py::str(state)),
        ("op", clone_field(&i.frozen, "op").map_err(refused)?),
        (
            "authored_version",
            clone_field(&i.frozen, "authored_version").map_err(refused)?,
        ),
        (
            "authored_parts_digest",
            clone_field(&i.frozen, "authored_parts_digest").map_err(refused)?,
        ),
        (
            "text_digest",
            clone_field(&i.frozen, "text_digest").map_err(refused)?,
        ),
        (
            "context_digest",
            clone_field(&i.frozen, "context_digest").map_err(refused)?,
        ),
        ("policy", clone_field(&i.frozen, "policy").map_err(refused)?),
        ("grant", i.grant.clone()),
        ("send", Py::int(1)),
        ("run", Py::str(&i.run)),
        ("phase", Py::str("delivery")),
    ]);
    if state == "reserved" {
        detail.set("prepared_payloads", i.payloads.clone());
    }
    if let Some(extra) = extra
        && let Py::Dict(fields) = extra
    {
        for (name, value) in fields {
            detail.set(&name, value);
        }
    }
    tx.append_act(&ActRecord {
        id: id.into(),
        at: now(),
        actor: i
            .frozen
            .get("author")
            .and_then(Py::as_str)
            .unwrap_or("mentis")
            .into(),
        act: AUDIT.into(),
        conversation: Some(i.conversation.clone()),
        turn: Some(i.turn.clone()),
        execution: Some(i.execution.clone()),
        caused_by: Some(i.request.clone()),
        because: reason.map(str::to_owned),
        detail: Some(detail),
        ..ActRecord::default()
    })?;
    Ok(())
}

fn reservation_exists(tx: &mut Txn<'_>, i: &Identity) -> Result<bool, WriteError> {
    let mut found = false;
    tx.query(
        RESERVATION_READ,
        &[
            Param::Text(&i.reservation_id),
            Param::Text(&i.execution),
            Param::Text(&i.request),
            Param::Text(&i.run),
        ],
        &mut |_| {
            found = true;
            Ok(Flow::Stop)
        },
    )?;
    Ok(found)
}

fn delivery_detail(e: &DeliveryEvidence, state: DeliveryState) -> Py {
    pyjson::dict([
        ("reported_state", Py::str(delivery_name(e.state))),
        (
            "reservation",
            e.reservation
                .as_ref()
                .and_then(value_to_py)
                .unwrap_or(Py::None),
        ),
        ("sent_at", e.sent_at.map_or(Py::None, Py::Float)),
        (
            "acknowledged",
            if state == DeliveryState::Supplied && e.acknowledged {
                Py::str("native_prompt")
            } else {
                Py::None
            },
        ),
        (
            "acknowledged_at",
            e.acknowledged_at.map_or(Py::None, Py::Float),
        ),
    ])
}

fn value_to_py(value: &Value) -> Option<Py> {
    pyjson::loads(&serde_json::to_string(value).ok()?)
}

fn delivery_name(state: DeliveryState) -> &'static str {
    match state {
        DeliveryState::Prepared => "prepared",
        DeliveryState::Refused => "refused",
        DeliveryState::Sent => "sent",
        DeliveryState::Supplied => "supplied",
        DeliveryState::Failed => "failed",
        DeliveryState::Unconfirmed => "unconfirmed",
    }
}

fn flow_text(parts: &Py) -> Result<String, WriteError> {
    let mut out = String::new();
    for part in parts.as_list().unwrap_or(&[]) {
        if matches!(
            part.get("type").and_then(Py::as_str),
            Some("text" | "topic" | "turn" | "conversation" | "acquired" | "object")
        ) && let Some(text) = part.get("text")
        {
            match text {
                Py::Str(text) => out.push_str(text),
                Py::None => {}
                _ => return Err(refused("an authored part has non-text text")),
            }
        }
    }
    Ok(out)
}

fn digest(value: &Py) -> String {
    sha256_hex(canonical(value).as_bytes())
}

fn text_digest(text: &str) -> String {
    sha256_hex(text.as_bytes())
}

fn canonical(value: &Py) -> String {
    match value {
        Py::None => "null".into(),
        Py::Bool(true) => "true".into(),
        Py::Bool(false) => "false".into(),
        Py::Int(n) => n.clone(),
        Py::Float(n) => n.to_string(),
        Py::Str(_) => value.dumps(),
        Py::List(items) => format!(
            "[{}]",
            items.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        Py::Dict(items) => {
            let mut items = items.iter().collect::<Vec<_>>();
            items.sort_by(|a, b| a.0.cmp(&b.0));
            format!(
                "{{{}}}",
                items
                    .into_iter()
                    .map(|(key, value)| format!("{}:{}", Py::str(key).dumps(), canonical(value)))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
    }
}

fn remove(value: &mut Py, name: &str) {
    if let Py::Dict(fields) = value {
        fields.retain(|(key, _)| key != name);
    }
}

fn clone_field(value: &Py, name: &str) -> Result<Py, String> {
    value
        .get(name)
        .cloned()
        .ok_or_else(|| format!("managed context has no {name}"))
}

fn object<'a>(value: &'a Py, name: &str) -> Result<&'a [(String, Py)], String> {
    match value {
        Py::Dict(fields) => Ok(fields),
        _ => Err(format!("{name} must be an object")),
    }
}

fn field<'a>(fields: &'a [(String, Py)], name: &str) -> Option<&'a Py> {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn integer(value: &Py) -> Option<i64> {
    match value {
        Py::Int(value) => value.parse().ok(),
        _ => None,
    }
}

fn required<'a>(value: Option<&'a str>, name: &str) -> Result<&'a str, String> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{name} is required"))
}

fn required_text(value: String, name: &str) -> Result<String, String> {
    if value.is_empty() {
        Err(format!("{name} is required"))
    } else {
        Ok(value)
    }
}

fn read_error(stop: Stop) -> WriteError {
    match stop {
        Stop::Write(error) => error,
        Stop::Forward(detail) => refused(format!(
            "native managed admission could not confirm {detail}"
        )),
    }
}

fn refused(detail: impl Into<String>) -> WriteError {
    WriteError::Refused {
        detail: detail.into(),
    }
}

fn fresh_id() -> String {
    let uuid = session_grant::uuid4().unwrap_or_else(|_| format!("{:032x}", now().to_bits()));
    format!("opr-{}", uuid.replace('-', ""))
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}
