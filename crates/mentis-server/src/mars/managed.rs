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

use crate::artifacts::{Rec, Stop, in_conversation, restriction_of};
use crate::front::grants::Grant;
use crate::front::native_grants;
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
pub const POST_HOME_READ: &str = "SELECT link_to FROM entry WHERE link_from = ?1 \
     AND link_relation = 'in-conversation' ORDER BY seq LIMIT 1";
/// The newest extraction of this exact retained Admission by this Magnet. The reference index
/// bounds the read by the selected batch before operational detail is decoded.
pub const COLLECTION_ACT_READ: &str = "SELECT o.at, o.actor, o.turn, o.caused_by, o.about, o.detail \
     FROM ref_index r JOIN operational o ON o.id = r.src \
     WHERE r.target = ?1 AND r.kind = 'act:magnet-extracted' \
     AND o.act = 'magnet-extracted' AND json_extract(o.detail, '$.magnet') = ?2 \
     ORDER BY o.seq DESC LIMIT 1";

pub type DeliveryObserver = Box<dyn FnMut(&DeliveryEvidence) + Send + 'static>;

/// Everything a prepared managed prompt installs at the durable seam.
pub struct ManagedHooks {
    pub check: StartCheck,
    pub after_start: StartCommit,
    pub on_refusal: StartRefusal,
    pub reservation: Value,
    pub on_delivery: DeliveryObserver,
    /// The exact grant derived from the decided start and frozen managed selector.
    pub grant: Grant,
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

/// Build the managed hooks from already-frozen routed provenance and the governing ids composition
/// will deliver. The grant's identity and scope are derived here; no caller-shaped grant crosses
/// this boundary. Construction validates shape only; record truth is checked in `check`.
#[allow(clippy::too_many_arguments)]
pub fn prepare(
    writer: Writer,
    root: impl AsRef<Path>,
    brain: impl Into<String>,
    start: &ActRecord,
    frozen: Py,
    delivered: Vec<String>,
    prepared_payloads: Py,
    reservation_id: Option<String>,
    policy: NativeStartPolicy,
) -> Result<ManagedHooks, String> {
    let brain = brain.into();
    let grant = native_grants::managed_from_start(&brain, start, &frozen, delivered)?;
    let brain = grant.corpus.clone();
    // The grant as the record names it: Python's says the Brain it is for by its path.
    let mut grant_py = grant_to_py(&grant)?;
    grant_py.set("corpus", Py::str(root.as_ref().to_string_lossy()));
    let identity = Identity {
        root: root.as_ref().to_path_buf(),
        brain: required_text(brain, "serving Brain")?,
        request: required(start.caused_by.as_deref(), "start.caused_by")?.into(),
        turn: required(start.turn.as_deref(), "start.turn")?.into(),
        conversation: required(start.conversation.as_deref(), "start.conversation")?.into(),
        run: required(Some(start.id.as_str()), "start.id")?.into(),
        execution: required(start.execution.as_deref(), "start.execution")?.into(),
        participant: required(Some(start.actor.as_str()), "start.actor")?.into(),
        runtime: required(start.runtime.as_deref(), "start.runtime")?.into(),
        frozen,
        grant: grant_py,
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
        // THE COMPOSED PAYLOAD, as Python audits it once composition is done and before the send
        // gate (`MC.audit(..., "prepared", phase="composition")`): no grant is live yet, so it
        // says the grant asked for and what was prepared; then the reservation.
        audit_prepared(tx, &reserved)?;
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
        // A send that was acknowledged arrived, however the run ended afterwards.
        let reported = match evidence.state {
            DeliveryState::Failed if evidence.acknowledged_by.is_some() => DeliveryState::Supplied,
            state => state,
        };
        let mut state = reported;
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
        let detail = delivery_detail(evidence, reported);
        let reason = evidence
            .detail
            .clone()
            .filter(|_| reported != DeliveryState::Supplied);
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
        grant,
    })
}

fn grant_to_py(grant: &Grant) -> Result<Py, String> {
    let identity = grant
        .identity
        .as_ref()
        .ok_or_else(|| "managed native grant has no identity".to_owned())?;
    Ok(pyjson::dict([
        ("scope", Py::str(&grant.scope)),
        (
            "operations",
            grant.operations.as_ref().map_or(Py::None, |values| {
                Py::List(values.iter().map(Py::str).collect())
            }),
        ),
        (
            "instance",
            identity.instance.as_ref().map_or(Py::None, Py::str),
        ),
        (
            "participant",
            identity.participant.as_ref().map_or(Py::None, Py::str),
        ),
        (
            "runtime",
            identity.runtime.as_ref().map_or(Py::None, Py::str),
        ),
        (
            "expectation",
            identity.expectation.as_ref().map_or(Py::None, Py::str),
        ),
        (
            "conversation",
            identity.conversation.as_ref().map_or(Py::None, Py::str),
        ),
        ("run", identity.run.as_ref().map_or(Py::None, Py::str)),
        (
            "delivered",
            grant.delivered.as_ref().map_or(Py::None, |values| {
                Py::List(values.iter().map(Py::str).collect())
            }),
        ),
        ("corpus", Py::str(&grant.corpus)),
        (
            "persona",
            identity.persona.as_ref().map_or(Py::None, Py::str),
        ),
    ]))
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
    let synthesis = i
        .frozen
        .get("selector")
        .and_then(|selector| selector.get("perspective"))
        .is_some_and(|perspective| !matches!(perspective, Py::None));
    let expected_scope = format!(
        "{}{}",
        if synthesis {
            "magnet-synthesis:"
        } else {
            "magnet:"
        },
        magnet
    );
    if scope != expected_scope {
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
    verify_current_definition(i)?;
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

fn verify_current_definition(i: &Identity) -> Result<(), WriteError> {
    let magnet = i.frozen.get("magnet").and_then(Py::as_str).unwrap_or("");
    if magnet.is_empty()
        || magnet.contains(['/', '\\'])
        || !magnet
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(refused(
            "the managed context has an invalid Magnet identity",
        ));
    }
    let path = i
        .root
        .join("presentation")
        .join("magnets")
        .join(format!("{magnet}.json"));
    let bytes =
        std::fs::read(path).map_err(|_| refused("the current Magnet definition is unavailable"))?;
    if bytes.len() > 64 * 1024
        || i.frozen.get("definition_file_sha256").and_then(Py::as_str)
            != Some(sha256_hex(&bytes).as_str())
    {
        return Err(refused("the Magnet definition changed after this request"));
    }
    // The one native check of a definition (`magnet.checked`, as `snapshot.take` makes it): a
    // file Python calls Unreadable is not a current definition. What it is unsure of falls to
    // the exact comparison below, as before.
    if let Err(mentis_ops::magnet::schema::Schema::Refused(words)) =
        mentis_ops::magnet::schema::definition(magnet, &bytes)
    {
        return Err(refused(&words));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| refused("the current Magnet definition is not UTF-8"))?;
    let mut definition = pyjson::loads(text)
        .ok_or_else(|| refused("the current Magnet definition is not exact JSON"))?;
    remove(&mut definition, "conversation");
    remove(&mut definition, "schema_version");
    let canonical = definition_json(&definition)
        .ok_or_else(|| refused("the current Magnet definition is not canonical"))?;
    if i.frozen
        .get("configuration")
        .and_then(definition_json)
        .as_deref()
        != Some(canonical.as_str())
        || i.frozen.get("configuration_digest").and_then(Py::as_str)
            != Some(sha256_hex(canonical.as_bytes()).as_str())
        || i.frozen.get("definition_revision") != i.frozen.get("configuration_digest")
    {
        return Err(refused(
            "the current Magnet definition changed after this request",
        ));
    }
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
    let hydrated = i
        .frozen
        .get("references")
        .and_then(Py::as_list)
        .ok_or_else(|| refused("managed hydrated references are not a list"))?;
    if hydrated.len() != references.len() {
        return Err(refused(
            "managed hydrated references disagree with the selector",
        ));
    }
    for (index, reference) in references.iter().enumerate() {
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
                    || post_home(rec, named)?.as_deref() != Some(i.conversation.as_str())
                {
                    return Err(refused("a selected post changed or is unavailable"));
                }
            }
            "artifact" if rec.held_exact(named, Some(expected)).map_err(read_error)? => {
                if in_conversation(rec, Some(&i.conversation), named, Some(&i.request))
                    .map_err(read_error)?
                    .is_err()
                {
                    return Err(refused("a selected artifact is restricted or unavailable"));
                }
            }
            "artifact" => return Err(refused("a selected artifact changed or is unavailable")),
            "collected_item" => {
                verify_collected(rec, i, reference, &hydrated[index])?;
            }
            _ => return Err(refused("a managed reference is malformed")),
        }
    }
    Ok(())
}

#[derive(Debug)]
struct CollectionAct {
    at: f64,
    actor: String,
    turn: String,
    caused_by: Option<String>,
    about: Py,
    detail: Py,
}

fn verify_collected(
    rec: &mut Rec<'_, '_>,
    i: &Identity,
    selected: &Py,
    frozen: &Py,
) -> Result<(), WriteError> {
    let named = selected.get("ref").and_then(Py::as_str).unwrap_or("");
    let batch = selected.get("version").and_then(Py::as_str).unwrap_or("");
    let wanted = selected.get("digest").and_then(Py::as_str).unwrap_or("");
    if !artifact_id(batch) {
        return Err(refused(
            "a collected record is not selected at a recorded batch identity",
        ));
    }
    let magnet = i.frozen.get("magnet").and_then(Py::as_str).unwrap_or("");
    let act = collection_act(rec, batch, magnet)?.ok_or_else(|| {
        refused("the selected collected record changed or is not in that collection")
    })?;
    let artifact = act.detail.get("artifact").unwrap_or(&Py::None);
    if artifact.get("ref").and_then(Py::as_str) != Some(batch)
        || !act
            .about
            .as_list()
            .is_some_and(|about| about.iter().any(|value| value.as_str() == Some(batch)))
        || act.turn.is_empty()
        || act.detail.get("mode").and_then(Py::as_str) != Some("m1-page")
    {
        return Err(refused(
            "the selected collected record changed or is not in that collection",
        ));
    }
    if act
        .caused_by
        .as_deref()
        .is_some_and(|value| !value.is_empty())
        && restriction_of(rec, act.caused_by.as_deref())
            .map_err(read_error)?
            .is_some()
    {
        return Err(refused(
            "that collection was recorded under restricted work",
        ));
    }
    let held = rec
        .managed_held(batch)
        .map_err(read_error)?
        .ok_or_else(|| {
            refused("the selected collected record changed or is not in that collection")
        })?;
    if held.source.as_str() != Some(format!("magnet:{magnet}").as_str())
        || held.door.as_str() != Some("magnet-extract")
        || held.media_type.as_str() != Some("application/json")
        || artifact.get("digest").and_then(Py::as_str) != Some(held.digest.as_str())
        || artifact.get("size") != Some(&held.size)
        || integer(&held.size).and_then(|size| usize::try_from(size).ok()) != Some(held.bytes.len())
        || held.bytes.len() > 25 * 1024 * 1024
    {
        return Err(refused(
            "the selected collected record changed or is not in that collection",
        ));
    }
    let envelope = verify_extraction(&held.bytes, magnet, &act)?;
    let page = envelope
        .get("page")
        .ok_or_else(|| refused("the retained collection page is unavailable"))?;
    let mut named_rows = Vec::new();
    for source in page.get("sources").and_then(Py::as_list).unwrap_or(&[]) {
        for row in source.get("results").and_then(Py::as_list).unwrap_or(&[]) {
            if row.get("id").and_then(Py::as_str) == Some(named) {
                named_rows.push(row);
            }
        }
    }
    if named_rows.len() != 1 || row_digest(named_rows[0]).as_deref() != Some(wanted) {
        return Err(refused(
            "the selected collected record changed or is not in that collection",
        ));
    }
    let expected = hydrated_collected(selected, named_rows[0]);
    if expected.as_ref().map(canonical).as_deref() != Some(canonical(frozen).as_str()) {
        return Err(refused(
            "the frozen collected record does not match its retained batch",
        ));
    }
    Ok(())
}

fn collection_act(
    rec: &mut Rec<'_, '_>,
    batch: &str,
    magnet: &str,
) -> Result<Option<CollectionAct>, WriteError> {
    let mut found = None;
    rec.tx.query(
        COLLECTION_ACT_READ,
        &[Param::Text(batch), Param::Text(magnet)],
        &mut |row| {
            let at = match row.value(0)? {
                mentis_record::Value::Integer(value) => value as f64,
                mentis_record::Value::Real(value) => value,
                _ => f64::NAN,
            };
            found = Some(CollectionAct {
                at,
                actor: row.value(1)?.text().unwrap_or("").to_owned(),
                turn: row.value(2)?.text().unwrap_or("").to_owned(),
                caused_by: row.value(3)?.text().map(str::to_owned),
                about: row
                    .value(4)?
                    .text()
                    .and_then(pyjson::loads)
                    .unwrap_or(Py::None),
                detail: row
                    .value(5)?
                    .text()
                    .and_then(pyjson::loads)
                    .unwrap_or(Py::None),
            });
            Ok(Flow::Stop)
        },
    )?;
    Ok(found)
}

fn verify_extraction(bytes: &[u8], magnet: &str, act: &CollectionAct) -> Result<Py, WriteError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| refused("the retained collection is not UTF-8 JSON"))?;
    let envelope =
        pyjson::loads(text).ok_or_else(|| refused("the retained collection is not exact JSON"))?;
    if !exact_fields(
        &envelope,
        &[
            "format",
            "version",
            "mode",
            "magnet",
            "request",
            "definition",
            "operation",
            "page",
        ],
    ) || envelope.get("format").and_then(Py::as_str) != Some("mentis.magnet-extract")
        || envelope.get("version").and_then(integer) != Some(1)
        || envelope.get("mode").and_then(Py::as_str) != Some("m1-page")
        || envelope.get("magnet").and_then(Py::as_str) != Some(magnet)
    {
        return Err(refused("the retained collection envelope is invalid"));
    }
    let request = envelope.get("request").unwrap_or(&Py::None);
    let op = request.get("op").and_then(Py::as_str).unwrap_or("");
    if !exact_fields(request, &["author", "op", "identity"])
        || request.get("author").and_then(Py::as_str) != Some(act.actor.as_str())
        || op.trim().is_empty()
        || op.len() > 200
        || request
            .get("identity")
            .and_then(|identity| identity.get("route"))
            .and_then(Py::as_str)
            != Some("fluid-magnet-activate")
        || request
            .get("identity")
            .and_then(|identity| identity.get("magnet"))
            .and_then(Py::as_str)
            != Some(magnet)
    {
        return Err(refused(
            "the retained collection request identity is invalid",
        ));
    }
    let definition = envelope.get("definition").unwrap_or(&Py::None);
    let raw = definition.get("raw").and_then(Py::as_str).unwrap_or("");
    let stated_definition = definition.get("sha256").and_then(Py::as_str).unwrap_or("");
    let mut parsed_definition = pyjson::loads(raw)
        .ok_or_else(|| refused("the retained collection definition is invalid"))?;
    remove(&mut parsed_definition, "schema_version");
    if !exact_fields(definition, &["sha256", "raw", "value"])
        || raw.len() > 64 * 1024
        || sha256_hex(raw.as_bytes()) != stated_definition
        || json_identity(&parsed_definition) != definition.get("value").and_then(json_identity)
    {
        return Err(refused("the retained collection definition is invalid"));
    }
    let value = definition.get("value").unwrap_or(&Py::None);
    let operation = envelope.get("operation").unwrap_or(&Py::None);
    let named = value
        .get("processing")
        .and_then(|processing| processing.get("operations"))
        .and_then(Py::as_list)
        .and_then(|operations| operations.first())
        .unwrap_or(&Py::None);
    if !exact_fields(operation, &["index", "op", "mode", "name", "options"])
        || operation.get("index").and_then(integer) != Some(0)
        || operation.get("op").and_then(Py::as_str) != Some("extract")
        || operation.get("mode").and_then(Py::as_str) != Some("m1-page")
        || operation.get("name") != named.get("name").or(Some(&Py::None))
        || json_identity(operation.get("options").unwrap_or(&Py::None))
            != json_identity(named.get("options").unwrap_or(&Py::Dict(Vec::new())))
    {
        return Err(refused("the retained collection operation is invalid"));
    }
    let page = envelope.get("page").unwrap_or(&Py::None);
    let configured = value
        .get("sources")
        .and_then(Py::as_list)
        .ok_or_else(|| refused("the retained collection definition has no sources"))?;
    let sources = page
        .get("sources")
        .and_then(Py::as_list)
        .ok_or_else(|| refused("the retained collection page has no sources"))?;
    if page.get("magnet").and_then(Py::as_str) != Some(magnet)
        || page.get("mode").and_then(Py::as_str) != Some("page")
        || !valid_cursor(page.get("cursor").and_then(Py::as_str).unwrap_or(""))
        || !page
            .get("kept")
            .is_some_and(|kept| kept.as_list().is_some())
        || sources.len() != configured.len()
    {
        return Err(refused("the retained collection page is invalid"));
    }
    let mut useful = 0usize;
    let mut all_ok = true;
    for (one, configured) in sources.iter().zip(configured) {
        let results = one
            .get("results")
            .and_then(Py::as_list)
            .ok_or_else(|| refused("a retained collection source has no result list"))?;
        let status = one.get("status").and_then(Py::as_str).unwrap_or("");
        if json_identity(one.get("source").unwrap_or(&Py::None)) != json_identity(configured)
            || one.get("key").and_then(Py::as_str) != Some(source_key(configured).as_str())
            || one.get("summary").is_none_or(Py::truthy)
            || !matches!(status, "ok" | "partial" | "busy" | "unavailable")
            || (matches!(status, "busy" | "unavailable") && !results.is_empty())
        {
            return Err(refused("a retained collection source is invalid"));
        }
        all_ok &= status == "ok";
        useful += usize::from(!results.is_empty());
        for row in results {
            if !row.is_dict()
                || !["kind", "version", "conversation", "author", "at"]
                    .iter()
                    .all(|name| row.get(name).is_some())
                || (configured.get("kind").and_then(Py::as_str) == Some("conversation")
                    && row.get("via").and_then(Py::as_str) == Some("home")
                    && row.get("conversation") != configured.get("conversation"))
            {
                return Err(refused("a retained collection row is invalid"));
            }
        }
    }
    if useful == 0 {
        return Err(refused("the retained collection has no readable source"));
    }
    let state = if all_ok
        && page
            .get("kept")
            .and_then(Py::as_list)
            .is_some_and(|kept| kept.is_empty())
    {
        "complete"
    } else {
        "partial"
    };
    let detail_operation = act.detail.get("operation").unwrap_or(&Py::None);
    if detail_operation.get("index") != operation.get("index")
        || detail_operation.get("name") != operation.get("name")
        || act.detail.get("definition_sha256").and_then(Py::as_str) != Some(stated_definition)
        || act
            .detail
            .get("page")
            .and_then(|page| page.get("state"))
            .and_then(Py::as_str)
            != Some(state)
        || !act.at.is_finite()
    {
        return Err(refused(
            "the retained collection does not match its extraction record",
        ));
    }
    Ok(envelope)
}

fn hydrated_collected(selected: &Py, row: &Py) -> Option<Py> {
    let mut out = selected.clone();
    let value = row.get("value");
    let mut cite = value
        .and_then(|value| value.get("citation"))
        .and_then(Py::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            ["version", "id"]
                .into_iter()
                .filter_map(|name| row.get(name).and_then(Py::as_str))
                .find(|value| value.starts_with("ent-") || value.starts_with("adm-"))
                .map(str::to_owned)
        });
    if let Some(words) = value
        .and_then(|value| value.get("text"))
        .and_then(Py::as_str)
    {
        let bytes = words.as_bytes();
        let mut end = bytes.len().min(8 * 1024);
        while !words.is_char_boundary(end) {
            end -= 1;
        }
        out.set("text", Py::str(&words[..end]));
        if end < bytes.len() {
            out.set("shortened", Py::Bool(true));
            out.set("omitted_bytes", Py::int(bytes.len() - end));
            cite = cite.map(|said| narrowed_cite(&said, end));
        }
    }
    if let Some(cite) = cite {
        out.set("cite", Py::str(cite));
    }
    Some(out)
}

fn row_digest(row: &Py) -> Option<String> {
    compact_json(row).map(|bytes| sha256_hex(bytes.as_bytes()))
}

fn compact_json(value: &Py) -> Option<String> {
    Some(match value {
        Py::None => "null".into(),
        Py::Bool(true) => "true".into(),
        Py::Bool(false) => "false".into(),
        Py::Int(value) => value.clone(),
        Py::Float(value) if value.is_finite() => pyjson::float_repr(*value),
        Py::Float(_) => return None,
        Py::Str(value) => serde_json::to_string(value).ok()?,
        Py::List(values) => format!(
            "[{}]",
            values
                .iter()
                .map(compact_json)
                .collect::<Option<Vec<_>>>()?
                .join(",")
        ),
        Py::Dict(values) => {
            let mut values = values.iter().collect::<Vec<_>>();
            values.sort_by(|left, right| left.0.cmp(&right.0));
            format!(
                "{{{}}}",
                values
                    .into_iter()
                    .map(|(key, value)| Some(format!(
                        "{}:{}",
                        serde_json::to_string(key).ok()?,
                        compact_json(value)?
                    )))
                    .collect::<Option<Vec<_>>>()?
                    .join(",")
            )
        }
    })
}

pub(crate) fn definition_json(value: &Py) -> Option<String> {
    Some(match value {
        Py::None => "null".into(),
        Py::Bool(true) => "true".into(),
        Py::Bool(false) => "false".into(),
        Py::Int(value) => {
            let number = value.parse::<i64>().ok()?;
            if !(-((1_i64 << 53) - 1)..=(1_i64 << 53) - 1).contains(&number) {
                return None;
            }
            number.to_string()
        }
        Py::Float(value)
            if value.is_finite()
                && value.fract() == 0.0
                && value.abs() <= ((1_u64 << 53) - 1) as f64 =>
        {
            format!("{value:.0}")
        }
        Py::Float(_) => return None,
        Py::Str(value) => serde_json::to_string(value).ok()?,
        Py::List(values) => format!(
            "[{}]",
            values
                .iter()
                .map(definition_json)
                .collect::<Option<Vec<_>>>()?
                .join(",")
        ),
        Py::Dict(values) => {
            let mut values = values.iter().collect::<Vec<_>>();
            if values.iter().any(|(key, _)| {
                key.is_empty()
                    || key.len() > 40
                    || !key.bytes().enumerate().all(|(index, byte)| {
                        byte.is_ascii_alphabetic()
                            || byte == b'_'
                            || (index > 0 && byte.is_ascii_digit())
                    })
            }) {
                return None;
            }
            values.sort_by(|left, right| left.0.cmp(&right.0));
            format!(
                "{{{}}}",
                values
                    .into_iter()
                    .map(|(key, value)| Some(format!(
                        "{}:{}",
                        serde_json::to_string(key).ok()?,
                        definition_json(value)?
                    )))
                    .collect::<Option<Vec<_>>>()?
                    .join(",")
            )
        }
    })
}

fn json_identity(value: &Py) -> Option<String> {
    compact_json(value)
}

fn exact_fields(value: &Py, names: &[&str]) -> bool {
    matches!(value, Py::Dict(fields) if fields.iter().map(|(name, _)| name.as_str()).eq(names.iter().copied()))
}

fn valid_cursor(value: &str) -> bool {
    let mut parts = value.split('.');
    parts.next() == Some("f1")
        && parts.clone().count() == 3
        && parts.all(|part| {
            !part.is_empty()
                && part.len() <= 20
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'))
        })
}

fn source_key(source: &Py) -> String {
    let value = |name| source.get(name).and_then(Py::as_str).unwrap_or("");
    let kind = value("kind");
    let names: &[&str] = match kind {
        "brain" => &["brain"],
        "conversation" => &["conversation"],
        "connector" => &["connector", "location"],
        "web" => &["url", "domain"],
        "other" => &["type", "ref"],
        "agent-results" => &["conversation", "runtime"],
        "file" => &["collection", "path"],
        "database" => &["collection", "table"],
        _ => &[],
    };
    std::iter::once(kind)
        .chain(names.iter().map(|name| value(name)))
        .collect::<Vec<_>>()
        .join(":")
}

fn narrowed_cite(value: &str, end: usize) -> String {
    let Some((prefix, tail)) = value.rsplit_once("[0:") else {
        return value.to_owned();
    };
    if tail.strip_suffix(']').is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    }) {
        format!("{prefix}[0:{end}]")
    } else {
        value.to_owned()
    }
}

fn artifact_id(value: &str) -> bool {
    value.len() == 16
        && value.starts_with("adm-")
        && value[4..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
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

fn post_home(rec: &mut Rec<'_, '_>, post: &str) -> Result<Option<String>, WriteError> {
    let mut found = None;
    rec.tx
        .query(POST_HOME_READ, &[Param::Text(post)], &mut |row| {
            found = row.value(0)?.text().map(str::to_owned);
            Ok(Flow::Stop)
        })?;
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
    ]);
    // The reservation names what was prepared; every later report is of the delivery.
    if state == "reserved" {
        detail.set("prepared_payloads", i.payloads.clone());
    } else {
        detail.set("phase", Py::str("delivery"));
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

/// `MC.audit(cv, managed, "prepared", grant=None, run=started, requested_grant=grant_basis,
/// prepared_payloads=..., phase="composition")`.
fn audit_prepared(tx: &mut Txn<'_>, i: &Identity) -> Result<(), WriteError> {
    let mut detail = pyjson::dict([("state", Py::str("prepared"))]);
    for field in [
        "op",
        "authored_version",
        "authored_parts_digest",
        "text_digest",
        "context_digest",
        "policy",
    ] {
        detail.set(field, clone_field(&i.frozen, field).map_err(refused)?);
    }
    detail.set("grant", Py::None);
    detail.set("run", Py::str(&i.run));
    // THE GRANT ASKED FOR, before one is live: the live grant's own members (the Brain, the
    // execution and what was delivered) are not part of what dispatch asks.
    let mut requested = i.grant.clone();
    for member in ["corpus", "instance", "delivered"] {
        remove(&mut requested, member);
    }
    detail.set("requested_grant", requested);
    detail.set("prepared_payloads", i.payloads.clone());
    detail.set("phase", Py::str("composition"));
    tx.append_act(&ActRecord {
        id: fresh_id(),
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
        because: None,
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

/// The report of what became of one send, as Python's `_delivery` keeps it.
fn delivery_detail(e: &DeliveryEvidence, reported: DeliveryState) -> Py {
    let basis = e
        .acknowledged_by
        .filter(|_| reported == DeliveryState::Supplied && e.acknowledged);
    pyjson::dict([
        ("reported_state", Py::str(delivery_name(reported))),
        (
            "reservation",
            e.reservation
                .as_ref()
                .and_then(value_to_py)
                .unwrap_or(Py::None),
        ),
        ("delivery_at", Py::Float(now())),
        ("sent_at", e.sent_at.map_or(Py::None, Py::Float)),
        ("acknowledged", basis.map_or(Py::None, Py::str)),
        (
            "acknowledged_at",
            e.acknowledged_at
                .filter(|_| basis.is_some())
                .map_or(Py::None, Py::Float),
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

/// `message_context.canonical`: sorted keys, no spaces, and every character written as itself
/// (`ensure_ascii=False`): the managed digests are of these bytes.
pub(crate) fn canonical(value: &Py) -> String {
    match value {
        Py::None => "null".into(),
        Py::Bool(true) => "true".into(),
        Py::Bool(false) => "false".into(),
        Py::Int(n) => n.clone(),
        Py::Float(n) => pyjson::float_repr(*n),
        Py::Str(_) => pyjson::dump(value),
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
                    .map(|(key, value)| {
                        format!("{}:{}", pyjson::dump(&Py::str(key)), canonical(value))
                    })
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

#[cfg(test)]
mod canonical_tests {
    use super::*;

    /// The bytes and digest `mentis.fluid.message_context.canonical` / `digest` give for the same
    /// value: a Magnet request outside ASCII is verified, not refused.
    #[test]
    fn managed_digests_are_python_s_outside_ascii() {
        let said =
            "R\u{e9}pondez \u{201c}ici\u{201d} \u{1f600} \u{2028}\u{7f}\u{1}\u{8}\u{c}\n\r\t\"\\";
        let value = pyjson::dict([
            ("z", Py::List(vec![Py::str(said)])),
            (
                "\u{e9}",
                pyjson::dict([("b", Py::int(1)), ("a", Py::None), ("A", Py::Bool(true))]),
            ),
        ]);
        assert_eq!(
            canonical(&value),
            "{\"z\":[\"R\u{e9}pondez \u{201c}ici\u{201d} \u{1f600} \u{2028}\u{7f}\\u0001\\b\\f\\n\\r\\t\\\"\\\\\"],\"\u{e9}\":{\"A\":true,\"a\":null,\"b\":1}}"
        );
        assert_eq!(
            digest(&value),
            "7fc505773cd1038819db729f5a071090385401b838db88378dbbec440f074bd6"
        );
    }

    #[test]
    #[allow(clippy::excessive_precision)]
    fn canonical_formats_floats_via_python_float() {
        let value = pyjson::dict([
            ("at", Py::Float(1796212627.14453125)),
            ("whole", Py::Float(1.0)),
        ]);
        assert_eq!(
            canonical(&value),
            r#"{"at":1796212627.1445312,"whole":1.0}"#
        );
    }
}
