//! `mentis.fluid.message_context.accepted`: whether a Fluid-routed or Magnet request may still be
//! carried, as the agent door asks it before it hands that request on or words it.
//!
//! `mars::managed` re-reads the same snapshot at the send boundary and answers in its own words;
//! this answers in Python's. A selected saved question is read as `_selections` reads it, the
//! Magnet's own Conversation from its definition where Python certainly accepts that definition.
//! A definition Python raises on (`Unreadable`, and `collection._config`'s `BadRequest`,
//! `NotFound`, `UnreadableCollection`) is raised past `accepted` as Python raises it
//! ([`Raised`]); a caller that doesn't answer that raise natively forwards. Whatever it cannot
//! word exactly (a definition the native check is unsure of; numbers Python's canonical form
//! refuses; a record missing what Python indexes) forwards, before anything is written.
//! An asking post edited or deleted since it was accepted is refused in Python's words, naming the
//! version the line now reads as (`versions.lineage`).

use std::path::Path;

use mentis_record::pyjson::{self, Py};
use mentis_record::Flow;
use sha2::{Digest, Sha256};

use crate::artifacts::{R, Rec, fwd, in_conversation};
use crate::mars::managed::canonical;

const ROUTED: &str = "agent-request-routed";
pub(crate) const AUDIT: &str = "magnet-context-execution";
const POLICY: &str = "magnet-ordinary-v1";

/// The newest restore recorded in this Brain: part of what tells it from the Brain it was copied
/// from (`mentis.fluid.inspect.brain_of`).
pub const LAST_RESTORE: &str =
    "SELECT id FROM operational WHERE act = 'brain-restored' ORDER BY seq DESC LIMIT 1";
pub const CORPUS_ID: &str = "SELECT corpus_id FROM corpus WHERE one = 1";
/// The first time managed routing was switched on: only work routed before it is legacy.
pub const FIRST_ACTIVATION: &str = "SELECT at FROM operational \
     WHERE act = 'magnet-managed-routing-activated' ORDER BY seq LIMIT 1";

/// Every statement this module adds (`door_query_plans`).
pub const STATEMENTS: [&str; 4] = [CORPUS_ID, LAST_RESTORE, FIRST_ACTIVATION, ACTIVATION_ID];

/// What `accepted` answered.
pub(crate) enum Accepted {
    /// Positively historic or ordinary work.
    Unmanaged,
    /// The frozen context the request was accepted with.
    Context(Py),
    Refused(Box<Refusal>),
}

/// A managed request that may not be carried: Python's refusal, and what its audit act names.
pub(crate) struct Refusal {
    /// `{"error", "code", "status", "refused", ..}`.
    pub(crate) refusal: Py,
    pub(crate) error: String,
    pub(crate) actor: String,
    pub(crate) conversation: Option<String>,
    pub(crate) turn: String,
    /// The audit act's detail, in Python's order.
    pub(crate) detail: Py,
}

/// `Refused` raised inside the check, another exception Python raises past `accepted` (its
/// class name and `str(exc)`), or a read that forwards.
enum No {
    Refused(Py, String),
    Raised(&'static str, String),
    Stop(crate::artifacts::Stop),
}

/// An exception other than `Refused` that Python raises out of `accepted` (and so out of
/// `request_words`): its class name and `str(exc)`. A POST route answers it 400
/// `{"error": str(exc), "kind": <class name>}`.
pub(crate) struct Raised {
    pub(crate) kind: &'static str,
    pub(crate) error: String,
}

impl From<crate::artifacts::Stop> for No {
    fn from(stop: crate::artifacts::Stop) -> Self {
        No::Stop(stop)
    }
}

type Check = Result<(), No>;

fn refuse(code: &str, words: &str, status: i64, more: Vec<(&str, Py)>) -> No {
    let mut refusal = pyjson::dict([
        ("error", Py::str(words)),
        ("code", Py::str(code)),
        ("status", Py::int(status)),
        ("refused", Py::Bool(true)),
    ]);
    for (name, value) in more {
        refusal.set(name, value);
    }
    No::Refused(refusal, words.to_owned())
}

fn forward<T>(why: &'static str) -> Result<T, No> {
    Ok(fwd(why)?)
}

fn field(of: &Py, name: &str) -> Py {
    of.get(name).cloned().unwrap_or(Py::None)
}

/// Python's `==` over parsed JSON: an object's members in any order.
pub(crate) fn same(a: &Py, b: &Py) -> bool {
    match (a, b) {
        (Py::Dict(a), Py::Dict(_)) => {
            matches!(b, Py::Dict(others) if others.len() == a.len())
                && a.iter()
                    .all(|(name, value)| b.get(name).is_some_and(|other| same(value, other)))
        }
        (Py::List(a), Py::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        _ => a == b,
    }
}

/// `canonical(value)`'s digest, or a forward where Python refuses the numbers in it.
fn digest(value: &Py) -> Result<String, No> {
    fn exact(value: &Py) -> bool {
        match value {
            Py::Float(_) => false,
            Py::Int(n) => n
                .parse::<i64>()
                .is_ok_and(|n| n.unsigned_abs() <= 9_007_199_254_740_991),
            Py::List(items) => items.iter().all(exact),
            Py::Dict(items) => items.iter().all(|(_, v)| exact(v)),
            _ => true,
        }
    }
    if !exact(value) {
        return forward("a managed context holding numbers Python's canonical form refuses");
    }
    Ok(mentis_record::sha256_hex(canonical(value).as_bytes()))
}

/// `versions.flow_text(parts)`.
fn flow_text(parts: &Py) -> Result<String, No> {
    let mut out = String::new();
    let parts = match parts {
        Py::List(parts) => parts,
        v if !v.truthy() => return Ok(out),
        _ => return forward("authored parts that aren't a list"),
    };
    for part in parts {
        if !part.is_dict() {
            return forward("an authored part that isn't an object");
        }
        if matches!(
            part.get("type").and_then(Py::as_str),
            Some("text" | "topic" | "turn" | "conversation" | "acquired" | "object")
        ) {
            match part.get("text") {
                None => {}
                Some(Py::Str(text)) => out.push_str(text),
                Some(v) if !v.truthy() => {}
                Some(_) => return forward("an authored part with non-text text"),
            }
        }
    }
    Ok(out)
}

/// `perspectives.require_grounded` is open, so `gate` refuses only generated intent.
fn gate(body: &Py) -> Check {
    let Py::Dict(members) = body else {
        return forward("managed intent that isn't an object");
    };
    let old = members.iter().any(|(k, _)| {
        k.starts_with("_magnet")
            || matches!(
                k.as_str(),
                "managed_context" | "managed_context_version" | "input_handover" | "_input_handover"
            )
    });
    let overridden = match body.get("dispatch") {
        None => false,
        Some(v) if !v.truthy() => false,
        Some(Py::List(items)) => items
            .iter()
            .any(|s| s.is_dict() && !matches!(s.get("work"), None | Some(Py::None))),
        Some(_) => return forward("a dispatch Python iterates its own way"),
    };
    let mut retained = ["grounded", "retained", "retained_answer", "mode"]
        .iter()
        .any(|k| match body.get(k) {
            None | Some(Py::None | Py::Bool(false)) => false,
            Some(Py::Str(s)) => s != "ordinary",
            // `0 in (None, False, "ordinary")`.
            Some(Py::Int(n)) => n != "0",
            Some(Py::Float(f)) => *f != 0.0,
            Some(_) => true,
        });
    if let Some(context) = body.get("magnet_context").filter(|c| c.is_dict())
        && !matches!(context.get("mode"), None | Some(Py::None))
        && context.get("mode").and_then(Py::as_str) != Some("ordinary")
    {
        retained = true;
    }
    if old || overridden || retained {
        return Err(refuse(
            "invalid-managed-intent",
            "generated Magnet work overrides are not supported",
            422,
            Vec::new(),
        ));
    }
    Ok(())
}

/// The Send-back adapter applies the managed door's retained intent gate before it builds the
/// server-authored request body.
pub(crate) fn gate_intent(body: &Py) -> R<Result<(), Answer>> {
    answered(gate(body))
}

/// `inspect.brain_of(corpus)`'s instance, of the id, the folder served and the last restore.
pub(crate) fn brain_instance(corpus_id: &str, root: &Path, last: &str) -> Result<String, String> {
    let canonical = std::fs::canonicalize(root).map_err(|error| error.to_string())?;
    let mut where_ = canonical.to_string_lossy().into_owned();
    if cfg!(windows) {
        if let Some(unc) = where_.strip_prefix(r"\\?\UNC\") {
            where_ = format!(r"\\{unc}");
        } else if let Some(plain) = where_.strip_prefix(r"\\?\") {
            where_ = plain.to_owned();
        }
        where_ = where_.replace('/', "\\").to_lowercase();
    }
    let raw = format!("{corpus_id}\0{where_}\0{last}");
    let digest: String = Sha256::digest(raw.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(format!("{corpus_id}@{}", &digest[..16]))
}

fn one_text(rec: &mut Rec<'_, '_>, sql: &'static str) -> R<Option<String>> {
    let mut got = None;
    rec.tx.query(sql, &[], &mut |row| {
        got = row.value(0)?.text().map(str::to_owned);
        Ok(Flow::Stop)
    })?;
    Ok(got)
}

/// `inspect.brain_key(corpus)`.
fn brain_key(rec: &mut Rec<'_, '_>) -> R<String> {
    let Some(corpus) = one_text(rec, CORPUS_ID)?.filter(|c| !c.is_empty()) else {
        return fwd("a Brain without an id");
    };
    let last = one_text(rec, LAST_RESTORE)?.unwrap_or_default();
    match brain_instance(&corpus, &rec.root, &last) {
        Ok(key) => Ok(key),
        Err(_) => fwd("a Brain folder this can't resolve"),
    }
}

/// The managed door's serving-Brain confirmation, also needed before replay where Python does not
/// rebuild (and therefore does not revalidate) the frozen selection.
pub(crate) fn confirm_brain(
    rec: &mut Rec<'_, '_>,
    supplied: Option<&str>,
) -> R<Result<String, Answer>> {
    let key = brain_key(rec)?;
    match supplied.filter(|b| !b.is_empty()) {
        Some(brain) if brain == key => Ok(Ok(key)),
        said => {
            let kind = if said.is_none() { "BrainUnconfirmed" } else { "BrainChanged" };
            answered(Err(refuse(
                "wrong-brain",
                "confirm this serving Brain before sending",
                409,
                vec![("kind", Py::str(kind))],
            )))
        }
    }
}

/// `message_context.accepted(cv, expectation, turn=turn, record_refusal=False)`, with what Python
/// raises past it other than `Refused` (a Magnet definition it calls unreadable, ...) as `Err`. A
/// caller that records refusals appends the audit act of [`Refusal`] itself, under its own
/// annotations.
pub(crate) fn accepted_or_raised(
    rec: &mut Rec<'_, '_>,
    expectation: Option<&str>,
    turn: Option<&str>,
) -> R<Result<Accepted, Raised>> {
    let exp = rec.act(expectation.filter(|e| !e.is_empty()))?;
    let asked = match &exp {
        Some(exp) => crate::resumption::status::asked_on(rec, exp)?,
        None => None,
    };
    let Some(turn) = asked
        .filter(|t| !t.is_empty())
        .or_else(|| turn.filter(|t| !t.is_empty()).map(str::to_owned))
    else {
        return Ok(Ok(Accepted::Unmanaged));
    };
    let routed = rec.on_turn(&turn)?.into_iter().find(|a| a.is(ROUTED));
    let detail = match routed.as_ref().map(|r| &r.detail) {
        None => Py::None,
        Some(d @ Py::Dict(_)) => d.clone(),
        Some(d) if !d.truthy() => Py::None,
        Some(_) => return fwd("an act whose `detail` isn't an object"),
    };
    let context = field(&detail, "managed_context");
    let conversation = crate::thread_placement::conversation_of(rec, &turn)?;
    let association = match conversation.as_deref().filter(|c| !c.is_empty()) {
        Some(c) => crate::agent_post::claimed_by_a_magnet(rec, c)?,
        None => false,
    };
    if routed.is_none() && !association {
        return Ok(Ok(Accepted::Unmanaged));
    }
    let own_magnet = detail
        .get("own")
        .and_then(Py::as_list)
        .is_some_and(|own| own.first().and_then(Py::as_str) == Some("magnet"));
    if matches!(context, Py::None) && !association && !own_magnet {
        return Ok(Ok(Accepted::Unmanaged));
    }
    let checked = check(
        rec,
        expectation,
        &turn,
        conversation.as_deref(),
        routed.as_ref(),
        &detail,
        &context,
    );
    match checked {
        Ok(()) if matches!(context, Py::None) => Ok(Ok(Accepted::Unmanaged)),
        Ok(()) => Ok(Ok(Accepted::Context(context))),
        Err(No::Stop(stop)) => Err(stop),
        Err(No::Raised(kind, error)) => Ok(Err(Raised { kind, error })),
        Err(No::Refused(refusal, error)) => {
            let mut audit = pyjson::dict([("state", Py::str("refused"))]);
            for name in [
                "op",
                "authored_version",
                "authored_parts_digest",
                "text_digest",
                "context_digest",
                "policy",
            ] {
                audit.set(name, field(&context, name));
            }
            audit.set("grant", Py::None);
            audit.set("refusal", refusal.clone());
            Ok(Ok(Accepted::Refused(Box::new(Refusal {
                refusal,
                error,
                actor: routed
                    .and_then(|r| r.actor)
                    .filter(|a| !a.is_empty())
                    .unwrap_or_else(|| "mentis".to_owned()),
                conversation,
                turn,
                detail: audit,
            }))))
        }
    }
}

/// `message_context.words(cv, context)`: the authored version's own words.
pub(crate) fn words(rec: &mut Rec<'_, '_>, context: &Py) -> R<String> {
    let Some(version) = context.get("authored_version").and_then(Py::as_str) else {
        return fwd("a managed context naming no authored version");
    };
    let Some(entry) = rec.entry(version)? else {
        return fwd("an authored version the record does not hold");
    };
    flow_words(entry.body.get("parts"))
}

/// `versions.flow_text(parts)`: text parts and the characters of inline references, in order.
pub(crate) fn flow_words(parts: Option<&Py>) -> R<String> {
    match flow_text(parts.unwrap_or(&Py::None)) {
        Ok(words) => Ok(words),
        Err(No::Stop(stop)) => Err(stop),
        Err(No::Refused(..) | No::Raised(..)) => fwd("parts Python reads"),
    }
}

/// `dispatch.request_words(cv, expectation)`: the words of the post the request was asked on;
/// a managed request's are its accepted version's, and any other's what the post now shows. A
/// managed request that may not be carried forwards: Python raises its refusal, and a caller
/// that answers that raise natively reads [`request_words_or_raised`].
pub(crate) fn request_words(rec: &mut Rec<'_, '_>, expectation: &str) -> R<String> {
    match request_words_or_raised(rec, expectation)? {
        Ok(words) => Ok(words),
        Err(_) => fwd("the words of a managed request that may not be carried"),
    }
}

/// [`request_words`], with what Python raises reading them as `Err`: the `versions.Refused` of a
/// managed request that may not be carried (`accepted(..., record_refusal=False)`: nothing is
/// audited) as kind `"Refused"` and its `error` words, or another exception `accepted` raises
/// (a Magnet definition Python calls unreadable, ...) as its class name and `str(exc)`.
pub(crate) fn request_words_or_raised(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
) -> R<Result<String, Raised>> {
    Ok(match words_or_raised(rec, expectation)? {
        Ok(words) => Ok(words),
        Err(Ok(refused)) => Err(Raised {
            kind: "Refused",
            error: refused.error,
        }),
        Err(Err(raised)) => Err(raised),
    })
}

/// What `request_words(cv, expectation)` raises: the `Refused` of a managed request that may not
/// be carried (`Ok`), or another exception `accepted` raises (`Err`).
pub(crate) type Unreadable = Result<Box<Refusal>, Raised>;

/// What `request_words(cv, expectation)` reads or raises: its words, else the `Refused` it
/// raises, else the other exception.
type Words = Result<String, Unreadable>;

/// [`request_words`], with whatever Python raises reading them: for a caller that catches
/// `versions.Refused` and lets anything else leave it.
pub(crate) fn request_words_read(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Words> {
    words_or_raised(rec, expectation)
}

fn words_or_raised(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Words> {
    let Some(turn) = rec
        .act(Some(expectation))?
        .and_then(|exp| exp.turn)
        .filter(|turn| !turn.is_empty())
    else {
        return Ok(Ok(String::new()));
    };
    match accepted_or_raised(rec, Some(expectation), None)? {
        Err(raised) => Ok(Err(Err(raised))),
        Ok(Accepted::Refused(refused)) => Ok(Err(Ok(refused))),
        Ok(Accepted::Context(context)) => words(rec, &context).map(Ok),
        Ok(Accepted::Unmanaged) => Ok(Ok(rec.presented_flow_text(&turn)?.unwrap_or_default())),
    }
}

/// The body of `accepted`'s `try`.
fn check(
    rec: &mut Rec<'_, '_>,
    expectation: Option<&str>,
    turn: &str,
    conversation: Option<&str>,
    routed: Option<&crate::artifacts::Act>,
    detail: &Py,
    context: &Py,
) -> Check {
    let invalid = || {
        refuse(
            "invalid-managed-context",
            "the managed request snapshot is inconsistent",
            409,
            Vec::new(),
        )
    };
    if matches!(context, Py::None) {
        let mut fence = None;
        rec.tx
            .query(FIRST_ACTIVATION, &[], &mut |row| {
                fence = match row.value(0)? {
                    mentis_record::Value::Integer(at) => Some(at as f64),
                    mentis_record::Value::Real(at) => Some(at),
                    _ => None,
                };
                Ok(Flow::Stop)
            })
            .map_err(crate::artifacts::Stop::from)?;
        let entry = rec.entry(turn)?;
        if let (Some(routed), Some(entry), Some(fence)) = (routed, entry, fence)
            && routed.at < fence
            && entry.recorded_at < fence
        {
            // (A retired adapter's attached pool is asked of the open product gate: nothing.)
            return gate(detail);
        }
        return Err(refuse(
            "missing-managed-context",
            "this managed request has no verified context",
            409,
            Vec::new(),
        ));
    }
    let Some(routed) = routed else {
        return forward("a managed context with no routed act");
    };
    if !context.is_dict() {
        return Err(invalid());
    }
    let version = |of: &Py| match of.get("managed_context_version") {
        Some(Py::Int(n)) => Ok(n == "1"),
        Some(Py::Float(_) | Py::Bool(_)) => forward("a context version that isn't an integer"),
        _ => Ok(false),
    };
    let get = |name: &str| field(context, name);
    let alias = |a: &str, b: &str| same(&get(a), &get(b));
    let asking = pyjson::dict([
        ("turn", Py::str(turn)),
        ("revision", get("authored_version")),
        ("parts_digest", get("authored_parts_digest")),
        ("text_digest", get("text_digest")),
    ]);
    if !version(context)?
        || !version(detail)?
        || context.get("policy").and_then(Py::as_str) != Some(POLICY)
        || context.get("turn").and_then(Py::as_str) != Some(turn)
        || !alias("policy_version", "policy")
        || !alias("brain_instance", "brain")
        || !alias("definition_digest", "configuration_digest")
        || !alias("observed_writer", "writer")
        || !alias("operation", "op")
        || !alias("selections", "selector")
        || !same(&get("asking"), &asking)
        || !same(&get("conversation"), &conversation.map_or(Py::None, Py::str))
    {
        return Err(invalid());
    }
    let mut undigested = context.clone();
    if let Py::Dict(members) = &mut undigested {
        members.retain(|(k, _)| k != "context_digest");
    }
    if context.get("context_digest").and_then(Py::as_str) != Some(digest(&undigested)?.as_str()) {
        return Err(invalid());
    }
    if context.get("brain").and_then(Py::as_str) != Some(brain_key(rec)?.as_str()) {
        return Err(refuse(
            "wrong-brain",
            "the managed request belongs to another serving Brain",
            409,
            Vec::new(),
        ));
    }
    // `lineage(turn)`: the asking post and every later version of it, and whether the line was
    // deleted; the version the context names is found among them.
    let expected = get("authored_version");
    let line = crate::versions::line_of(rec, turn)?;
    let (versions, deletion) = match &line {
        Some(line) => (line.versions.as_slice(), line.deletion.as_ref()),
        None => (&[][..], None),
    };
    let found = expected
        .as_str()
        .and_then(|wanted| versions.iter().position(|v| v.id == wanted));
    if let Some(at) = found {
        let Some(version) = rec.entry(&versions[at].id)? else {
            return forward("a version its line names that the record can't read");
        };
        let same_text = |stored: &Option<String>, name: &str| match context.get(name) {
            Some(Py::Str(s)) => stored.as_deref() == Some(s.as_str()),
            None | Some(Py::None) => stored.is_none(),
            Some(_) => false,
        };
        if !same_text(&version.attributed_to, "author")
            || !same_text(&version.written_by, "observed_writer")
            || !same(
                &routed.actor.as_deref().map_or(Py::None, Py::str),
                &get("author"),
            )
        {
            return Err(refuse(
                "invalid-managed-context",
                "the asking author or observed writer does not match its snapshot",
                409,
                Vec::new(),
            ));
        }
    }
    let changed = || {
        let observed = deletion
            .or(versions.last())
            .map_or(Py::None, |v| Py::str(&v.id));
        refuse(
            "authored-revision-changed",
            "the asking message was edited or deleted; send a new explicit request",
            409,
            vec![
                ("expected_version", expected.clone()),
                ("observed_version", observed),
            ],
        )
    };
    let Some(at) = found.filter(|_| deletion.is_none()) else {
        return Err(changed());
    };
    let (Some(parts_digest), Some(text_digest)) = (
        context.get("authored_parts_digest"),
        context.get("text_digest"),
    ) else {
        return forward("a managed context missing a digest Python indexes");
    };
    let mut authored = Py::List(Vec::new());
    for (n, version) in versions[at..].iter().enumerate() {
        let Some(body) = pyjson::loads(&version.body_json) else {
            return forward("a version body this can't read");
        };
        let parts = match body.get("parts") {
            Some(v) if v.truthy() => v.clone(),
            _ => Py::List(Vec::new()),
        };
        if parts_digest.as_str() != Some(digest(&parts)?.as_str())
            || text_digest.as_str()
                != Some(mentis_record::sha256_hex(flow_text(&parts)?.as_bytes()).as_str())
        {
            return Err(changed());
        }
        if n == 0 {
            authored = parts;
        }
    }
    let parts = authored;
    let selector = get("selector");
    gate(&selector)?;
    // `context["magnet"]`, read as `_selections` is called.
    let Some(magnet) = context.get("magnet") else {
        return forward("a managed context naming no Magnet");
    };
    selections(rec, magnet, conversation, &selector, expectation)?;
    if let Some(handover) = context.get("input_handover").filter(|h| h.truthy()) {
        let Some(post) = handover.get("post").and_then(Py::as_str) else {
            return forward("an input handover naming no post");
        };
        if crate::versions::inert_refusal(rec, &[Some(post)])?.is_some() {
            return Err(refuse(
                "unavailable-input",
                "the input's source post is unavailable",
                409,
                Vec::new(),
            ));
        }
    }
    let Py::List(parts) = parts else {
        return forward("authored parts that aren't a list");
    };
    for part in &parts {
        if !matches!(
            part.get("type").and_then(Py::as_str),
            Some("file" | "image")
        ) {
            continue;
        }
        let named = part.get("ref").and_then(Py::as_str).unwrap_or("");
        if !rec.held_exact(named, None)? || crate::artifacts::deleted_from(rec, named)? {
            return Err(refuse(
                "unavailable-attachment",
                "an intentional attachment is unavailable",
                409,
                Vec::new(),
            ));
        }
    }
    Ok(())
}

/// `_artifact(..)`: the artifact held at exactly this digest and, unless the owner selected it
/// intentionally, reachable in this Conversation.
fn artifact(
    rec: &mut Rec<'_, '_>,
    named: &str,
    expected: &str,
    conversation: Option<&str>,
    reader: Option<&str>,
    intentional: bool,
) -> Check {
    if !rec.held_exact(named, Some(expected))? || crate::artifacts::deleted_from(rec, named)? {
        return Err(refuse(
            "unavailable-reference",
            "the selected artifact is unavailable or changed",
            409,
            Vec::new(),
        ));
    }
    if intentional {
        return Ok(());
    }
    if let Err(why) = in_conversation(rec, conversation, named, reader)? {
        return Err(refuse("restricted-reference", &why, 403, Vec::new()));
    }
    Ok(())
}

/// `collection.member(st, mid, selected)` (and `hydrated`'s second read of the same verified
/// batch, which refuses nothing more): one collected row, at its recorded batch, in this
/// Magnet's own retained collection at exactly the digest selected.
fn collected(rec: &mut Rec<'_, '_>, magnet: &Py, r: &Py, row: &str, wanted: &str) -> Check {
    let Some(version) = r.get("version") else {
        return forward("a selected collected record naming no batch");
    };
    let batch = version.as_str().filter(|v| {
        v.len() == 16
            && v.starts_with("adm-")
            && v[4..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    });
    let Some(batch) = batch else {
        return Err(refuse(
            "invalid-reference",
            "a collected record is selected at its recorded batch identity",
            422,
            Vec::new(),
        ));
    };
    let Some(mid) = magnet.as_str() else {
        return forward("a collected record of a Magnet named by something other than text");
    };
    let stale = || {
        refuse(
            "stale-reference",
            "the selected collected record changed or is not in that collection",
            409,
            Vec::new(),
        )
    };
    // `_config(st, mid)` raises `fluid.BadRequest` for what is no Magnet id. A Magnet with no
    // definition (`fluid.NotFound`) or an unreadable one (`UnreadableCollection`) is caught by
    // `member`: at this send boundary that is a stale selection, not the collection route's
    // answer (its Conversation only scopes the indexed history read).
    let home = match definition(rec, mid) {
        Definition::Read(Some(home)) => home,
        Definition::NotAnId => {
            return Err(No::Raised("BadRequest", "that is not a Magnet id".to_owned()));
        }
        Definition::Missing | Definition::Unreadable(_) => return Err(stale()),
        Definition::OnlyPython | Definition::Read(None) => {
            return forward("a collected record of a Magnet whose definition only Python reads");
        }
    };
    let read_failed = |e: mentis_ops::OpError| {
        crate::artifacts::Stop::Write(mentis_record::write::WriteError::Refused {
            detail: e.to_string(),
        })
    };
    let act = {
        let mut scope = rec.scope();
        crate::handlers::magnet_collection::recorded_extract(&mut scope, &home, mid, batch)
            .map_err(read_failed)?
    };
    let Some(act) = act else {
        return Err(stale());
    };
    match act.detail.get("artifact") {
        None => return Err(stale()),
        Some(a) if a.is_object() => {
            if a.get("ref").and_then(serde_json::Value::as_str) != Some(batch) {
                return Err(stale());
            }
        }
        Some(_) => return forward("a recorded extract whose artifact isn't an object"),
    }
    if crate::artifacts::deleted_from(rec, batch)? {
        return Err(stale());
    }
    if let Some(made) = crate::artifacts::producing_act(rec, batch)?
        && let Some(cause) = made.caused_by.filter(|c| !c.is_empty())
        && crate::artifacts::restriction_of(rec, Some(&cause))?.is_some()
    {
        return Err(refuse(
            "restricted-reference",
            "that collection was recorded under restricted work",
            403,
            Vec::new(),
        ));
    }
    let root = rec.root.clone();
    let got = {
        let mut scope = rec.scope();
        crate::handlers::magnet_collection::row_identity(&root, &mut scope, mid, &act, row)
            .map_err(read_failed)?
    };
    if got.as_deref() != Some(wanted) {
        return Err(stale());
    }
    Ok(())
}

/// What `magnet.read(root, mid)` answers, as far as this is sure of it.
enum Definition {
    /// `MAGNET_ID` doesn't match.
    NotAnId,
    /// No definition file: `None`.
    Missing,
    /// `Unreadable`, in its words: Python raises it past `accepted` to the caller's own
    /// exception mapping (a file its own writes never leave).
    Unreadable(String),
    /// A file only Python can read, or one the native check is unsure of: Python decides.
    OnlyPython,
    /// The definition as `mentis.magnet.read` returns it, and the Conversation it names.
    Read(Option<String>),
}

fn definition(rec: &Rec<'_, '_>, mid: &str) -> Definition {
    use crate::magnet_scope::Definition as Read;
    match crate::magnet_scope::read_definition(&rec.root, mid) {
        Read::NotAnId => Definition::NotAnId,
        Read::Missing => Definition::Missing,
        Read::Unreadable(words) => Definition::Unreadable(words),
        Read::OnlyPython => Definition::OnlyPython,
        Read::Config(config) => Definition::Read(
            config
                .get("conversation")
                .and_then(Py::as_str)
                .filter(|c| !c.is_empty())
                .map(str::to_owned),
        ),
    }
}

/// `perspectives.refuse(code, words)`: Python's Perspective refusal, which names no status.
fn refuse_perspective(code: &str, words: &str) -> No {
    No::Refused(
        pyjson::dict([
            ("refused", Py::Bool(true)),
            ("code", Py::str(code)),
            ("error", Py::str(words)),
        ]),
        words.to_owned(),
    )
}

/// `perspectives.home(st, mid)`: the Magnet's own Conversation, from its definition.
fn magnet_home(rec: &mut Rec<'_, '_>, magnet: &Py) -> Result<String, No> {
    let conversation = match magnet.as_str().map(|mid| definition(rec, mid)) {
        None | Some(Definition::NotAnId) => {
            return Err(refuse_perspective("invalid-magnet", "that is not a Magnet id"));
        }
        Some(Definition::Missing) => {
            return Err(refuse_perspective(
                "missing-magnet",
                "this Magnet has no definition",
            ));
        }
        // `magnet.read` raises `Unreadable`, past `accepted`.
        Some(Definition::Unreadable(words)) => return Err(No::Raised("Unreadable", words)),
        Some(Definition::OnlyPython) => return forward("a Magnet definition only Python checks"),
        Some(Definition::Read(conversation)) => conversation,
    };
    let required = || {
        refuse_perspective(
            "conversation-required",
            "Open the Magnet's own Conversation before creating a Perspective",
        )
    };
    let Some(conversation) = conversation else {
        return Err(required());
    };
    // `cv._is_kind(cid, "conversation")`.
    let is_conversation = rec.entry(&conversation)?.is_some_and(|e| {
        e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some("conversation")
    });
    if !is_conversation {
        return Err(required());
    }
    Ok(conversation)
}

/// `perspectives._last(st, mid, topic, event)`: the newest such event's seq and detail.
fn last_event(
    rec: &mut Rec<'_, '_>,
    home: &str,
    mid: &str,
    topic: &str,
    event: &str,
) -> R<Option<(i64, Py)>> {
    let mut found = None;
    let mut odd = false;
    rec.tx.query(
        crate::front::perspective::LAST_EVENT,
        &[
            mentis_record::Param::Text(home),
            mentis_record::Param::Text(mid),
            mentis_record::Param::Text(topic),
            mentis_record::Param::Text(event),
        ],
        &mut |row| {
            let seq = row.value(0)?.integer().unwrap_or(0);
            match row.value(2)?.text().and_then(pyjson::loads) {
                Some(detail) if detail.is_dict() => found = Some((seq, detail)),
                _ => odd = true,
            }
            Ok(Flow::Stop)
        },
    )?;
    if odd {
        return fwd("a Perspective event whose detail isn't an object");
    }
    Ok(found)
}

/// The saved question `_selections` reads: the Perspective's latest events in the Magnet's own
/// Conversation, still live, its question snapshot exactly as selected, and that artifact held.
fn saved_question(
    rec: &mut Rec<'_, '_>,
    magnet: &Py,
    conversation: Option<&str>,
    perspective: &Py,
    expectation: Option<&str>,
) -> Check {
    let Some(topic) = perspective.get("id") else {
        return forward("a selected saved question naming no id");
    };
    let home = magnet_home(rec, magnet)?;
    let (Some(mid), Some(topic)) = (magnet.as_str(), topic.as_str()) else {
        return forward("a selected saved question whose id isn't text");
    };
    let created = last_event(rec, &home, mid, topic, "created")?;
    let question = last_event(rec, &home, mid, topic, "question")?;
    let life = last_event(rec, &home, mid, topic, "retired")?;
    let resumed = last_event(rec, &home, mid, topic, "resumed")?;
    let stale = || {
        refuse(
            "stale-perspective",
            "this saved question changed or is unavailable",
            409,
            Vec::new(),
        )
    };
    if created.is_none() || rec.first_link_from(topic, "topic-of")?.as_deref() != conversation {
        return Err(stale());
    }
    let Some((_, question)) = question else {
        return Err(stale());
    };
    if let Some((retired, _)) = life
        && resumed.is_none_or(|(resumed, _)| retired > resumed)
    {
        return Err(stale());
    }
    let (Some(snapshot), Some(wanted_ref)) =
        (question.get("snapshot"), perspective.get("question_ref"))
    else {
        return forward("a saved question missing a member Python indexes");
    };
    let Some(snapshot_ref) = snapshot.get("ref") else {
        return forward("a question snapshot missing a member Python indexes");
    };
    if !same(snapshot_ref, wanted_ref) {
        return Err(stale());
    }
    let (Some(snapshot_digest), Some(wanted_digest)) =
        (snapshot.get("digest"), perspective.get("question_digest"))
    else {
        return forward("a saved question digest Python indexes and the record lacks");
    };
    if !same(snapshot_digest, wanted_digest) {
        return Err(stale());
    }
    let (Some(named), Some(wanted)) = (wanted_ref.as_str(), wanted_digest.as_str()) else {
        return forward("a saved question's artifact named by something other than text");
    };
    artifact(rec, named, wanted, conversation, expectation, true)
}

/// `_selections(cv, magnet, conversation, selected, expectation=..)`, for what it refuses.
fn selections(
    rec: &mut Rec<'_, '_>,
    magnet: &Py,
    conversation: Option<&str>,
    selected: &Py,
    expectation: Option<&str>,
) -> Check {
    let (Some(perspective), Some(references)) =
        (selected.get("perspective"), selected.get("references"))
    else {
        return forward("a selector missing its members");
    };
    if !matches!(perspective, Py::None) {
        if !perspective.is_dict() {
            return forward("a selected saved question that isn't an object");
        }
        saved_question(rec, magnet, conversation, perspective, expectation)?;
    }
    let Some(references) = references.as_list() else {
        return forward("selected references that aren't a list");
    };
    for r in references {
        let (Some(kind), Some(named), Some(wanted)) = (
            r.get("kind").and_then(Py::as_str),
            r.get("ref").and_then(Py::as_str),
            r.get("digest").and_then(Py::as_str),
        ) else {
            return forward("a selected reference missing its members");
        };
        match kind {
            "post" => {
                let stale = || {
                    refuse(
                        "stale-reference",
                        "the selected post changed or is unavailable",
                        409,
                        Vec::new(),
                    )
                };
                if rec.entry(named)?.is_none() {
                    return Err(stale());
                }
                let Some(now) = rec.presented(named)? else {
                    return Err(stale());
                };
                if now.deleted
                    || r.get("version").and_then(Py::as_str) != Some(now.current.as_str())
                {
                    return Err(stale());
                }
                let parts = match now.body.get("parts") {
                    Some(v) if v.truthy() => v.clone(),
                    _ => Py::List(Vec::new()),
                };
                if digest(&parts)? != wanted {
                    return Err(stale());
                }
                if crate::versions::inert_refusal(rec, &[Some(named)])?.is_some() {
                    return Err(stale());
                }
                if crate::thread_placement::conversation_of(rec, named)?.as_deref() != conversation
                {
                    return Err(refuse(
                        "restricted-reference",
                        "select a post in this Magnet's Conversation",
                        403,
                        Vec::new(),
                    ));
                }
            }
            "artifact" => artifact(rec, named, wanted, conversation, expectation, false)?,
            _ => collected(rec, magnet, r, named, wanted)?,
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// THE CONSTRUCTOR: `message_context.prepare`, `bind` and `activate`, and the one validated
// definition snapshot they are made from (`mentis.magnet.snapshot.take`). Every native writer of
// a managed (`agent-request-routed` v1) request builds its frozen context here and nowhere else;
// `accepted` above and `mars::managed` verify what these build.
// ---------------------------------------------------------------------------------------------

const VERSION: i64 = 1;
const ACTIVATED: &str = "magnet-managed-routing-activated";
const SELECTOR_MAX: usize = 16 * 1024;
const CONTEXT_MAX: usize = 64 * 1024;
const REFERENCES_MAX: usize = 16;

/// `activate`'s read: the first activation's id, which every later accepted request is fenced by.
pub const ACTIVATION_ID: &str = "SELECT id FROM operational \
     WHERE act = 'magnet-managed-routing-activated' ORDER BY seq LIMIT 1";

/// A refusal as the managed request door answers it (`agent_request`'s exception mapping): its
/// status and body. Nothing was written for it.
#[cfg_attr(not(test), allow(dead_code, reason = "the managed Send back (npforms) is its first native caller"))]
pub(crate) type Answer = (u16, Py);

/// `snapshot.Snapshot`: one validated definition, frozen.
#[cfg_attr(not(test), allow(dead_code, reason = "the managed Send back (npforms) is its first native caller"))]
#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    pub(crate) magnet: String,
    /// The whole validated config as the file has it (`Snapshot.definition`).
    pub(crate) definition: Py,
    /// The canonical bytes of its durable part (`Snapshot.canonical`).
    pub(crate) canonical: String,
    /// `configuration_digest`, which is also the revision.
    pub(crate) digest: String,
    /// The exact bytes on disk, hashed (`Snapshot.file_sha256`).
    pub(crate) file_sha256: String,
}

/// `snapshot.take(root, mid)` as the managed door meets it: the snapshot, or the door's answer
/// where Python's take raises (`Unreadable` 409, `NotCanonical` 422). A Magnet with no definition,
/// or one only Python reads, forwards.
#[cfg_attr(not(test), allow(dead_code, reason = "the managed Send back (npforms) is its first native caller"))]
pub(crate) fn snapshot(root: &Path, mid: &str) -> R<Result<Snapshot, Answer>> {
    use crate::magnet_scope::Definition as Read;
    let (read, raw) = crate::magnet_scope::read_definition_bytes(root, mid);
    let config = match read {
        Read::Config(config) => config,
        Read::Unreadable(words) => {
            return Ok(Err((
                409,
                pyjson::dict([("error", Py::str(words)), ("kind", Py::str("Unreadable"))]),
            )));
        }
        Read::Missing => return fwd("a managed request to a Magnet with no definition"),
        Read::NotAnId | Read::OnlyPython => {
            return fwd("a Magnet definition only Python reads");
        }
    };
    let mut durable = config.clone();
    if let Py::Dict(members) = &mut durable {
        members.retain(|(k, _)| k != "conversation" && k != "schema_version");
    }
    let Some(canonical) = crate::mars::managed::definition_json(&durable) else {
        // `_plain` refuses it in words this doesn't reproduce: Python's.
        return fwd("a Magnet definition Python calls not canonical");
    };
    if canonical.len() > crate::front::activate::DEFINITION_MOST {
        return fwd("a Magnet definition whose canonical form is past the bound");
    }
    let digest = mentis_record::sha256_hex(canonical.as_bytes());
    Ok(Ok(Snapshot {
        magnet: mid.to_owned(),
        definition: config,
        canonical,
        digest,
        file_sha256: mentis_record::sha256_hex(&raw),
    }))
}

/// `message_context.canonical(value)`, refusing in Python's words what it refuses: an integer
/// JavaScript can't hold, any float.
fn canonical_checked(value: &Py) -> Result<String, No> {
    fn check(value: &Py) -> Check {
        match value {
            Py::Int(n) => {
                let fits = n
                    .trim_start_matches('-')
                    .parse::<u64>()
                    .is_ok_and(|n| n <= 9_007_199_254_740_991);
                if !fits {
                    return Err(refuse(
                        "invalid-json",
                        "managed canonical integers must be exactly representable in JavaScript",
                        422,
                        Vec::new(),
                    ));
                }
            }
            Py::Float(_) => {
                return Err(refuse(
                    "invalid-json",
                    "managed canonical numbers must be integers",
                    422,
                    Vec::new(),
                ));
            }
            Py::Dict(members) => {
                for (_, child) in members {
                    check(child)?;
                }
            }
            Py::List(items) => {
                for child in items {
                    check(child)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    check(value)?;
    Ok(canonical(value))
}

/// `message_context.digest(value)`.
fn digest_checked(value: &Py) -> Result<String, No> {
    Ok(mentis_record::sha256_hex(canonical_checked(value)?.as_bytes()))
}

/// `submitted_digest` of the managed door: the body, with a server-built input handover beside
/// it where there is one.
#[cfg_attr(not(test), allow(dead_code, reason = "the managed Send back (npforms) is its first native caller"))]
pub(crate) fn submitted_digest(body: &Py, input_handover: Option<&Py>) -> R<Result<String, Answer>> {
    let value = match input_handover {
        None => body.clone(),
        Some(handover) => {
            pyjson::dict([("body", body.clone()), ("input_handover", handover.clone())])
        }
    };
    answered(digest_checked(&value))
}

/// What a check raised, as the managed door answers it.
fn answered<T>(got: Result<T, No>) -> R<Result<T, Answer>> {
    match got {
        Ok(value) => Ok(Ok(value)),
        Err(No::Refused(body, _)) => {
            let status = match body.get("status") {
                Some(Py::Int(n)) => n.parse().unwrap_or(422),
                _ => 422,
            };
            Ok(Err((status, body)))
        }
        Err(No::Raised("Unreadable", error)) => Ok(Err((
            409,
            pyjson::dict([("error", Py::str(error)), ("kind", Py::str("Unreadable"))]),
        ))),
        Err(No::Raised(..)) => fwd("a raise the managed door answers only in Python"),
        Err(No::Stop(stop)) => Err(stop),
    }
}

fn matches_id(value: &Py, prefix: &str) -> bool {
    value.as_str().is_some_and(|v| {
        v.len() <= 128
            && v.strip_prefix(prefix).is_some_and(|rest| {
                (6..=40).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_alphanumeric())
            })
    })
}

fn is_sha(value: &Py) -> bool {
    value.as_str().is_some_and(|v| {
        v.len() == 64 && v.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn keys_are(value: &Py, wanted: &[&str]) -> bool {
    match value {
        Py::Dict(members) => {
            members.len() == wanted.len()
                && wanted.iter().all(|k| members.iter().any(|(m, _)| m == k))
        }
        _ => false,
    }
}

/// `message_context.selector(value)`.
fn selector(value: &Py) -> Check {
    if canonical_checked(value)?.len() > SELECTOR_MAX {
        return Err(refuse("context-too-large", "Magnet selectors exceed 16 KiB", 422, Vec::new()));
    }
    let complete = keys_are(
        value,
        &["version", "mode", "configuration_digest", "perspective", "references"],
    ) && matches!(value.get("version"), Some(Py::Int(n)) if n == "1")
        && value.get("mode").and_then(Py::as_str) == Some("ordinary")
        && value.get("configuration_digest").is_some_and(is_sha);
    if !complete {
        return Err(refuse(
            "invalid-context",
            "use the complete version 1 ordinary Magnet selector",
            422,
            Vec::new(),
        ));
    }
    let p = field(value, "perspective");
    if !matches!(p, Py::None)
        && !(keys_are(&p, &["id", "question_ref", "question_digest"])
            && matches_id(&field(&p, "id"), "ent-")
            && matches_id(&field(&p, "question_ref"), "adm-")
            && is_sha(&field(&p, "question_digest")))
    {
        return Err(refuse(
            "invalid-perspective",
            "select an exact saved Perspective question",
            422,
            Vec::new(),
        ));
    }
    let refs = match value.get("references") {
        Some(Py::List(refs)) if refs.len() <= REFERENCES_MAX => refs,
        _ => {
            return Err(refuse(
                "invalid-references",
                "select at most 16 references",
                422,
                Vec::new(),
            ));
        }
    };
    let mut seen = Vec::new();
    for r in refs {
        let kind = r.get("kind").and_then(Py::as_str);
        let well_formed = keys_are(r, &["kind", "ref", "version", "digest"])
            && matches!(kind, Some("post" | "artifact" | "collected_item"))
            && is_sha(&field(r, "digest"))
            && r.get("ref").and_then(Py::as_str).is_some_and(|s| s.chars().count() <= 128);
        if !well_formed {
            return Err(refuse(
                "invalid-reference",
                "references must name exact object identities",
                422,
                Vec::new(),
            ));
        }
        let valid = match kind {
            Some("artifact") => {
                matches_id(&field(r, "ref"), "adm-") && matches!(field(r, "version"), Py::None)
            }
            Some("post") => {
                matches_id(&field(r, "ref"), "ent-") && matches_id(&field(r, "version"), "ent-")
            }
            _ => matches_id(&field(r, "version"), "adm-"),
        };
        let identity = canonical(r);
        if !valid || seen.contains(&identity) {
            return Err(refuse(
                "invalid-reference",
                "a reference is malformed or selected twice",
                422,
                Vec::new(),
            ));
        }
        seen.push(identity);
    }
    Ok(())
}

/// `_selections(cv, mid, cid, selected)` with what it hydrates: the saved question and the
/// references, as the context freezes them. A selected collected record is hydrated only by
/// Python's `collection.hydrated`: it forwards.
fn hydrated(
    rec: &mut Rec<'_, '_>,
    magnet: &str,
    conversation: Option<&str>,
    selected: &Py,
) -> Result<(Py, Py), No> {
    let refs = selected.get("references").and_then(Py::as_list).unwrap_or(&[]);
    if refs
        .iter()
        .any(|r| r.get("kind").and_then(Py::as_str) == Some("collected_item"))
    {
        return forward("a selected collected record, which only Python hydrates");
    }
    // Every refusal `_selections` makes is the checking reader's.
    selections(rec, &Py::str(magnet), conversation, selected, None)?;
    let question = match selected.get("perspective") {
        Some(p) if p.is_dict() => {
            let home = magnet_home(rec, &Py::str(magnet))?;
            let topic = p.get("id").and_then(Py::as_str).unwrap_or("");
            let Some((_, event)) = last_event(rec, &home, magnet, topic, "question")? else {
                return forward("a saved question that vanished between its check and its read");
            };
            let Some(text) = event.get("data").and_then(|d| d.get("text")).cloned() else {
                return forward("a saved question event without its text");
            };
            let mut question = p.clone();
            question.set("question", text);
            question
        }
        _ => Py::None,
    };
    let mut references = Vec::with_capacity(refs.len());
    for r in refs {
        if r.get("kind").and_then(Py::as_str) == Some("post") {
            let named = r.get("ref").and_then(Py::as_str).unwrap_or("");
            let Some(now) = rec.presented(named)? else {
                return forward("a selected post that vanished between its check and its read");
            };
            let parts = match now.body.get("parts") {
                Some(v) if v.truthy() => v.clone(),
                _ => Py::List(Vec::new()),
            };
            let mut hydrated = r.clone();
            hydrated.set("parts", parts);
            references.push(hydrated);
        } else {
            references.push(r.clone());
        }
    }
    Ok((question, Py::List(references)))
}

/// `_claimed(st, "magnet", mid)`: the Conversation the record holds as the Magnet's own.
fn claimed(rec: &mut Rec<'_, '_>, mid: &str) -> R<Option<String>> {
    let mut got = None;
    rec.tx.query(
        crate::handlers::magnet_collection::CLAIMED,
        &[mentis_record::Param::Text(mid)],
        &mut |row| {
            got = row.value(0)?.text().map(str::to_owned);
            Ok(Flow::Stop)
        },
    )?;
    Ok(got.filter(|c| !c.is_empty()))
}

/// `message_context.prepare(st, mid, body, definition, brain, destination_conversation=..,
/// input_handover=..)`: the frozen v1 context of one managed request, before its Turn exists.
/// `body` is the request as the door holds it (the author already resolved).
#[cfg_attr(not(test), allow(dead_code, reason = "the managed Send back (npforms) is its first native caller"))]
pub(crate) fn prepare(
    rec: &mut Rec<'_, '_>,
    definition: &Snapshot,
    body: &Py,
    brain: Option<&str>,
    destination_conversation: Option<&str>,
    input_handover: Option<&Py>,
) -> R<Result<Py, Answer>> {
    let brain = match confirm_brain(rec, brain)? {
        Ok(brain) => brain,
        Err(answer) => return Ok(Err(answer)),
    };
    let owner = crate::turns::owner(rec)?;
    if !same(&field(body, "author"), &Py::opt_str(owner.as_deref())) {
        return answered(Err(refuse(
            "owner-required",
            "managed requests are authored by the recorded owner",
            403,
            Vec::new(),
        )));
    }
    answered(prepare_checked(rec, definition, body, brain, destination_conversation, input_handover))
}

fn prepare_checked(
    rec: &mut Rec<'_, '_>,
    definition: &Snapshot,
    body: &Py,
    brain: String,
    destination_conversation: Option<&str>,
    input_handover: Option<&Py>,
) -> Result<Py, No> {
    let mid = definition.magnet.as_str();
    let config = &definition.definition;
    gate(body)?;
    let parts = match body.get("parts") {
        None | Some(Py::None) => Py::List(vec![pyjson::dict([
            ("type", Py::str("text")),
            ("text", body.get("text").cloned().unwrap_or_else(|| Py::str(""))),
        ])]),
        Some(parts) => parts.clone(),
    };
    let disagree = || {
        refuse(
            "text-parts-disagree",
            "text must equal the exact authored parts projection",
            422,
            Vec::new(),
        )
    };
    let Some(text) = body.get("text").and_then(Py::as_str) else {
        return Err(disagree());
    };
    match &parts {
        Py::List(items) if items.iter().all(Py::is_dict) => {}
        _ => return Err(disagree()),
    }
    if flow_text(&parts)? != text {
        return Err(disagree());
    }
    let cd = definition.digest.as_str();
    let submitted = body.get("magnet_context");
    let selected = match submitted {
        Some(value) if !matches!(value, Py::None) => {
            selector(value)?;
            value.clone()
        }
        _ => pyjson::dict([
            ("version", Py::int(VERSION)),
            ("mode", Py::str("ordinary")),
            ("configuration_digest", Py::str(cd)),
            ("perspective", Py::None),
            ("references", Py::List(Vec::new())),
        ]),
    };
    if selected.get("configuration_digest").and_then(Py::as_str) != Some(cd) {
        return Err(refuse(
            "stale-configuration",
            "the Magnet configuration changed; send a new explicit request",
            409,
            Vec::new(),
        ));
    }
    let cid = match claimed(rec, mid)? {
        Some(cid) => Some(cid),
        None => destination_conversation
            .filter(|c| !c.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                config
                    .get("conversation")
                    .and_then(Py::as_str)
                    .filter(|c| !c.is_empty())
                    .map(str::to_owned)
            }),
    };
    if let Some(cid) = &cid {
        let sources = match config.get("sources") {
            Some(Py::List(sources)) => sources.as_slice(),
            _ => &[],
        };
        if sources
            .iter()
            .any(|s| s.get("conversation").and_then(Py::as_str) == Some(cid.as_str()))
        {
            return Err(refuse(
                "conflicting-magnet",
                "a configured source cannot be this Magnet's own Conversation",
                409,
                Vec::new(),
            ));
        }
    }
    let (question, references) = hydrated(rec, mid, cid.as_deref(), &selected)?;
    let items = parts.as_list().unwrap_or(&[]);
    let attaches = |kinds: &[&str]| {
        items
            .iter()
            .any(|p| p.get("type").and_then(Py::as_str).is_some_and(|t| kinds.contains(&t)))
    };
    if input_handover.is_none()
        && text.trim().is_empty()
        && matches!(field(&selected, "perspective"), Py::None)
        && selected.get("references").and_then(Py::as_list).is_none_or(<[Py]>::is_empty)
        && !attaches(&["file", "image", "object"])
    {
        return Err(refuse(
            "empty-message",
            "write a message or attach an intentional reference or file",
            422,
            Vec::new(),
        ));
    }
    for p in items {
        if !matches!(p.get("type").and_then(Py::as_str), Some("file" | "image")) {
            continue;
        }
        let named = p.get("ref").and_then(Py::as_str).unwrap_or("");
        if named.starts_with("sha256:") {
            return forward("a staged attachment on a managed request");
        }
        if !rec.held_exact(named, None)? {
            return Err(refuse(
                "unavailable-attachment",
                "the intentional attachment is unavailable",
                409,
                Vec::new(),
            ));
        }
        if let Some(made) = crate::artifacts::producing_act(rec, named)?
            && let Some(cause) = made.caused_by.filter(|c| !c.is_empty())
            && crate::artifacts::restriction_of(rec, Some(&cause))?.is_some()
        {
            return Err(refuse(
                "restricted-reference",
                "this attachment was returned under restricted work",
                403,
                Vec::new(),
            ));
        }
    }
    let Some(configuration) = pyjson::loads(&definition.canonical) else {
        return forward("canonical definition bytes this can't read back");
    };
    let parts_digest = digest_checked(&parts)?;
    let submitted_form = match submitted {
        None => "omitted",
        Some(Py::None) => "null",
        Some(_) => "explicit",
    };
    let mut context = pyjson::dict([
        ("managed_context_version", Py::int(VERSION)),
        ("policy", Py::str(POLICY)),
        ("policy_version", Py::str(POLICY)),
        ("brain", Py::str(&brain)),
        ("corpus", Py::str(brain.split('@').next().unwrap_or(""))),
        ("magnet", Py::str(mid)),
        ("brain_instance", Py::str(&brain)),
        ("configuration_digest", Py::str(cd)),
        ("configuration", configuration),
        ("definition_digest", Py::str(cd)),
        ("definition_revision", Py::str(cd)),
        ("definition_file_sha256", Py::str(&definition.file_sha256)),
        ("conversation", Py::opt_str(cid.as_deref())),
        ("selector", selected.clone()),
        ("question", question),
        ("references", references),
        ("submitted_form", Py::str(submitted_form)),
        ("selections", selected),
        ("author", field(body, "author")),
        ("action", field(body, "action")),
        ("authored_parts_digest", Py::str(&parts_digest)),
        ("submitted_parts_digest", Py::str(&parts_digest)),
        ("text_digest", Py::str(mentis_record::sha256_hex(text.as_bytes()))),
    ]);
    if let Some(handover) = input_handover {
        context.set("input_handover", handover.clone());
    }
    if canonical_checked(&context)?.len() > CONTEXT_MAX {
        return Err(refuse(
            "context-too-large",
            "hydrated Magnet context exceeds 64 KiB",
            422,
            Vec::new(),
        ));
    }
    Ok(context)
}

/// Where a managed request was started and, from a workspace, where it was sent: `(kind, ref)`.
#[cfg_attr(not(test), allow(dead_code, reason = "the managed Send back (npforms) is its first native caller"))]
pub(crate) type Named<'a> = (&'a str, &'a str);

fn named(value: Option<Named<'_>>) -> Py {
    value.map_or(Py::None, |(kind, r)| Py::List(vec![Py::str(kind), Py::str(r)]))
}

/// What [`bind`] binds a prepared context to: the Turn this transaction wrote and how.
#[cfg_attr(not(test), allow(dead_code, reason = "the managed Send back (npforms) is its first native caller"))]
pub(crate) struct Binding<'a> {
    pub(crate) turn: &'a str,
    pub(crate) conversation: &'a str,
    pub(crate) writer: Option<&'a str>,
    pub(crate) op: &'a str,
    pub(crate) origin: Named<'a>,
    pub(crate) destination: Option<Named<'a>>,
    /// The activation act ([`activate`]).
    pub(crate) fence: &'a str,
    /// The parts the Turn was stored with.
    pub(crate) authored_parts: &'a Py,
}

/// `message_context.bind(context, ..)`: the prepared context bound to the Turn written for it,
/// with its `asking` identity and `context_digest`. Inside the writing transaction.
#[cfg_attr(not(test), allow(dead_code, reason = "the managed Send back (npforms) is its first native caller"))]
pub(crate) fn bind(context: &Py, b: &Binding<'_>) -> R<Result<Py, Answer>> {
    answered(bind_checked(context, b))
}

fn bind_checked(context: &Py, b: &Binding<'_>) -> Result<Py, No> {
    let mut value = context.clone();
    let parts_digest = digest_checked(b.authored_parts)?;
    for (name, said) in [
        ("turn", Py::str(b.turn)),
        ("authored_version", Py::str(b.turn)),
        ("conversation", Py::str(b.conversation)),
        ("writer", Py::opt_str(b.writer)),
        ("op", Py::str(b.op)),
        ("observed_writer", Py::opt_str(b.writer)),
        ("operation", Py::str(b.op)),
        (
            "route",
            Py::str(if b.destination.is_some() { "destination" } else { b.origin.0 }),
        ),
        ("origin", named(Some(b.origin))),
        ("destination", named(b.destination)),
        ("activation", Py::str(b.fence)),
        ("authored_parts_digest", Py::str(&parts_digest)),
    ] {
        value.set(name, said);
    }
    let asking = pyjson::dict([
        ("turn", Py::str(b.turn)),
        ("revision", Py::str(b.turn)),
        ("parts_digest", Py::str(&parts_digest)),
        ("text_digest", field(context, "text_digest")),
    ]);
    value.set("asking", asking);
    let projected = mentis_record::sha256_hex(flow_text(b.authored_parts)?.as_bytes());
    if context.get("text_digest").and_then(Py::as_str) != Some(projected.as_str()) {
        return Err(refuse(
            "text-parts-disagree",
            "stored parts changed the authored text projection",
            422,
            Vec::new(),
        ));
    }
    let context_digest = digest_checked(&value)?;
    value.set("context_digest", Py::str(context_digest));
    if canonical_checked(&value)?.len() > CONTEXT_MAX {
        return Err(refuse(
            "context-too-large",
            "hydrated Magnet context exceeds 64 KiB",
            422,
            Vec::new(),
        ));
    }
    Ok(value)
}

/// `message_context.activate(cv, by)`: the first activation's id, recorded now by `by` if managed
/// routing was never switched on. Inside the first accepted transaction, before its Turn exists.
#[cfg_attr(not(test), allow(dead_code, reason = "the managed Send back (npforms) is its first native caller"))]
pub(crate) fn activate(
    rec: &mut Rec<'_, '_>,
    world: &mut crate::agent_post::World<'_>,
    by: &str,
) -> R<String> {
    if let Some(id) = one_text(rec, ACTIVATION_ID)? {
        return Ok(id);
    }
    crate::versions::append_act(
        rec,
        world,
        by,
        ACTIVATED,
        None,
        None,
        None,
        None,
        Vec::new(),
        Some(pyjson::dict([
            ("managed_context_version", Py::int(VERSION)),
            ("policy", Py::str(POLICY)),
        ])),
    )
}

#[cfg(test)]
mod constructor_tests {
    use super::*;
    use mentis_record::write::{Writer, WriterConfig};

    fn repo() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn said(stop: crate::artifacts::Stop) -> String {
        match stop {
            crate::artifacts::Stop::Forward(why) => format!("forwarded: {why}"),
            crate::artifacts::Stop::Write(error) => format!("write error: {error}"),
        }
    }

    /// The native constructor answers every case exactly as Python's `prepare` and `bind` do over
    /// the same Brain: the same frozen context byte for byte (key order included, as the routed
    /// act stores it), the same binding and context digest, the same submitted digest, and the
    /// same refusal with its status. Run with the oracle (`MENTIS_PARITY_PYTHON`).
    #[test]
    fn prepare_and_bind_are_python_s() {
        let Some(exe) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
            return;
        };
        let root = std::env::temp_dir().join(format!(
            "mentis-managed-prepare-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let made = std::process::Command::new(exe)
            .arg(repo().join("crates/mentis-server/tests/support/managed_prepare_side.py"))
            .arg(&root)
            .current_dir(repo())
            .env("PYTHONPATH", repo())
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let seeded = pyjson::loads(std::str::from_utf8(&made.stdout).unwrap()).unwrap();
        let text = |v: &Py, k: &str| v.get(k).and_then(Py::as_str).unwrap().to_owned();
        let (owner, conversation, magnet) = (
            text(&seeded, "owner"),
            text(&seeded, "conversation"),
            text(&seeded, "magnet"),
        );
        let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
        let cases = seeded.get("cases").and_then(Py::as_list).unwrap().to_vec();
        assert_eq!(cases.len(), 17);
        for case in cases {
            let name = text(&case, "name");
            let (root, owner, conversation, magnet) =
                (root.clone(), owner.clone(), conversation.clone(), magnet.clone());
            let asked = case.clone();
            let got = writer
                .run(move |tx| {
                    let mut rec = Rec::new(tx, &root);
                    let run = |rec: &mut Rec<'_, '_>| -> R<Result<(Py, Py, String), Answer>> {
                        let definition = match snapshot(&root, &magnet)? {
                            Ok(definition) => definition,
                            Err(answer) => return Ok(Err(answer)),
                        };
                        let body = asked.get("body").unwrap();
                        let handover = asked.get("handover").filter(|h| h.truthy());
                        let context = match prepare(
                            rec,
                            &definition,
                            body,
                            asked.get("brain").and_then(Py::as_str),
                            asked.get("destination").and_then(Py::as_str),
                            handover,
                        )? {
                            Ok(context) => context,
                            Err(answer) => return Ok(Err(answer)),
                        };
                        let parts = match body.get("parts") {
                            Some(parts) => parts.clone(),
                            None => Py::List(vec![pyjson::dict([
                                ("type", Py::str("text")),
                                ("text", field(body, "text")),
                            ])]),
                        };
                        let op = body.get("op").and_then(Py::as_str).unwrap_or("op-none");
                        let bound = match bind(
                            &context,
                            &Binding {
                                turn: "ent-boundturn01",
                                conversation: &conversation,
                                writer: Some(&owner),
                                op,
                                origin: ("conversation", &conversation),
                                destination: None,
                                fence: "opr-fence000001",
                                authored_parts: &parts,
                            },
                        )? {
                            Ok(bound) => bound,
                            Err(answer) => return Ok(Err(answer)),
                        };
                        let submitted = match submitted_digest(body, handover)? {
                            Ok(digest) => digest,
                            Err(answer) => return Ok(Err(answer)),
                        };
                        Ok(Ok((context, bound, submitted)))
                    };
                    Ok(run(&mut rec).map_err(said))
                })
                .unwrap();
            match (got, case.get("refused")) {
                (Ok(Ok((context, bound, submitted))), None) => {
                    assert_eq!(context.dumps(), case.get("context").unwrap().dumps(), "{name}");
                    assert_eq!(bound.dumps(), case.get("bound").unwrap().dumps(), "{name}");
                    assert_eq!(submitted, text(&case, "submitted"), "{name}");
                }
                (Ok(Err((status, body))), Some(refused)) => {
                    assert_eq!(body.dumps(), refused.dumps(), "{name}");
                    let wanted: u16 = match refused.get("status") {
                        Some(Py::Int(n)) => n.parse().unwrap(),
                        _ => 422,
                    };
                    assert_eq!(status, wanted, "{name}");
                }
                (got, refused) => panic!("{name}: native {got:?}, Python refused {refused:?}"),
            }
        }

        // `activate`: the first accepted transaction records the fence once; every later one
        // reads the same act.
        let by = owner.clone();
        let root_for = root.clone();
        let ids = writer
            .run(move |tx| {
                let mut rec = Rec::new(tx, &root_for);
                let mut n = 0;
                let mut new_id = |prefix: &str| {
                    n += 1;
                    format!("{prefix}-fence{n:07}")
                };
                let mut world = crate::agent_post::World {
                    root: &root_for,
                    now: 1_796_400_000.0,
                    new_id: &mut new_id,
                    offers: None,
                };
                let first = activate(&mut rec, &mut world, &by);
                let again = activate(&mut rec, &mut world, &by);
                Ok(first.and_then(|a| again.map(|b| (a, b))).map_err(said))
            })
            .unwrap()
            .unwrap();
        assert_eq!(ids.0, "opr-fence0000001");
        assert_eq!(ids.0, ids.1, "the fence is recorded once");
        drop(writer);
        task.join();
        let _ = std::fs::remove_dir_all(&root);
    }
}
