//! `mentis.magnet.scope.why_not` (M3): what a Magnet-scoped execution may name, decided from the
//! record, in the words Python refuses with. Asked by the door for the reads it answers for a
//! Magnet-scoped grant (`front/door.rs`'s `MAGNET_NATIVE`) and inside the op key of each exchange
//! write it answers (`turns::MAGNET_SERVED`, `artifacts::MAGNET_SERVED`); held to Python's case for
//! case by `tests/magnet_scope.rs` and `tests/test_magnet_scope_native.py`.
//!
//! **Three answers, never a fourth:** allowed (`Ok(None)`), refused with Python's words
//! (`Ok(Some(why))`), or Python's to decide (a forward, `Stop::Forward`). It forwards only where it
//! can't be sure it would say what Python says: text whose `repr` it can't spell, and record shapes
//! Python would read its own way. It never widens: nothing here admits what the ordinary door would
//! refuse. The one path beyond the configured sources is the owner's own act on that one exchange
//! (`magnet-exchange-authorized`), never an execution's, never for a synthesis run, and each read
//! through it is noted once per execution (`magnet-outside-source-read`), the one thing a decision
//! writes.
//!
//! **Read from the record and the definition alone**, never from the call's claim about itself:
//! the grant's request, the Turn it was asked on, the managed context the request door froze on
//! it (`agent-request-routed`), the Magnet's definition file, and the owner's authorization.

use std::collections::BTreeSet;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::ActRecord;

use crate::artifacts::{R, Rec, fwd};
use crate::leases::is_py_space;

const ROUTED: &str = "agent-request-routed";
/// `scope.AUTHORIZED`, the owner's per-exchange authorization.
const AUTHORIZED: &str = "magnet-exchange-authorized";
/// `scope.OUTSIDE_READ`.
const OUTSIDE_READ: &str = "magnet-outside-source-read";
/// `scope.RUNTIME_SEARCH` and `scope.COLLECTION`.
const RUNTIME_SEARCH: &str = "runtime-web-search";
const COLLECTION: &str = "collection";
/// `scope.OPENS_MOST`.
const OPENS_MOST: usize = 4;
const IN_CONVERSATION: &str = "in-conversation";
const PARTICIPATES_IN: &str = "participates-in";
const TOPIC_OF: &str = "topic-of";

/// `scope.PREFIX`: a Magnet-scoped grant's scope, and whether it is a conversation exchange.
const PREFIXES: [(&str, bool); 2] = [("magnet:", true), ("magnet-synthesis:", false)];

/// The reads that name no record (`why_not`'s first silent branch).
const NAMES_NOTHING: [&str; 6] = [
    "kinds",
    "capabilities",
    "check_rendering",
    "claim_resource",
    "release_resource",
    "resources",
];

/// `scope.OUTSIDE_READS`.
const OUTSIDE_READS: [&str; 5] = [
    "sources",
    "source_history",
    "source_links",
    "read_source",
    "search_sources",
];

/// `scope.EXCHANGE_WRITES`.
const EXCHANGE_WRITES: [&str; 8] = [
    "respond",
    "request_decision",
    "request_input",
    "answer",
    "react",
    "anchor",
    "record_discovered_work",
    "return_artifact",
];

const SYNTHESIS_NEVER: &str = "a Magnet's synthesis -- a Perspective answer or an evolving summary \
     -- is grounded in the Magnet's collected rows and nothing else. No authorization widens it, \
     and no code path gives a synthesis execution the wider grant (amendment adm-c38044ee5157 \
     section 3)";

/// The refusal's recovery and who may lift it (`worker._magnet_confined`).
pub const RECOVERY: [&str; 2] = [
    "read this Magnet's own collection batches and the posts of its own Conversation",
    "say in your answer what you could not read",
];
pub const WHO: &str = "the owner, by configuring that source on this Magnet, or by authorizing \
     this one exchange to reach it";

/// What the grant says, as `why_not` reads it.
pub struct Granted<'a> {
    pub scope: &'a str,
    pub expectation: Option<&'a str>,
    pub run: Option<&'a str>,
    /// Whom an outside read is noted for (`participant`, `instance`, `runtime`).
    pub participant: Option<&'a str>,
    pub execution: Option<&'a str>,
    pub runtime: Option<&'a str>,
}

/// The clock and fresh ids of an outside read's note.
pub struct Stamp<'a> {
    pub now: f64,
    pub new_id: &'a mut dyn FnMut(&str) -> String,
}

/// `scope.parsed`: `(conversation exchange?, Magnet id or None)` for a Magnet-scoped grant.
pub fn parsed(scope: &str) -> Option<(bool, Option<&str>)> {
    PREFIXES.iter().find_map(|(prefix, conversation)| {
        let mid = scope.strip_prefix(prefix)?;
        Some((*conversation, magnet_id(mid).then_some(mid)))
    })
}

/// `schema.MAGNET_ID.fullmatch`: `mag-` and 1..60 of `[A-Za-z0-9_-]`.
fn magnet_id(mid: &str) -> bool {
    mid.strip_prefix("mag-").is_some_and(|rest| {
        (1..=60).contains(&rest.len())
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

/// `scope.Reach`. What the owner opened is read only where something asks (`opened`).
struct Reach {
    /// A conversation exchange, not a synthesis run.
    exchange: bool,
    magnet: Option<String>,
    conversation: Option<String>,
    turn: Option<String>,
    /// The collections the Magnet's definition configures as sources.
    collections: BTreeSet<String>,
    selected: Vec<String>,
}

/// What an allowed read reached only by the owner's authorization: the note's own fields.
type Outside = Vec<(&'static str, Py)>;

/// `_selected_refs(context)`.
fn selected_refs(context: Option<&Py>) -> Vec<String> {
    let mut out = Vec::new();
    let selector = context
        .and_then(|c| c.get("selector"))
        .filter(|s| s.truthy());
    let Some(selector) = selector else {
        return out;
    };
    if let Some(question) = selector
        .get("perspective")
        .filter(|p| p.truthy())
        .and_then(|p| p.get("question_ref"))
        .and_then(Py::as_str)
    {
        out.push(question.to_owned());
    }
    if let Some(references) = selector
        .get("references")
        .filter(|r| r.truthy())
        .and_then(Py::as_list)
    {
        for r in references {
            if !matches!(r, Py::Dict(_)) {
                continue;
            }
            for key in ["ref", "version"] {
                if let Some(text) = r.get(key).and_then(Py::as_str) {
                    out.push(text.to_owned());
                }
            }
        }
    }
    out
}

/// `_context(cv, expectation)`: the Turn the request was asked on and the managed context the
/// request door froze on it.
fn context(rec: &mut Rec<'_, '_>, expectation: Option<&str>) -> R<(Option<String>, Option<Py>)> {
    let Some(act) = rec.act(expectation)? else {
        return Ok((None, None));
    };
    // A decision form's question is asked on the form's post.
    let Some(turn) = crate::resumption::status::asked_on(rec, &act)?.filter(|t| !t.is_empty()) else {
        return Ok((None, None));
    };
    let routed = rec.on_turn(&turn)?.into_iter().find(|a| a.is(ROUTED));
    let context = routed
        .and_then(|a| a.detail.get("managed_context").cloned())
        .filter(|c| matches!(c, Py::Dict(_)));
    Ok((Some(turn), context))
}

/// What `mentis.magnet.read(root, mid)` answers.
pub(crate) enum Definition {
    /// `MAGNET_ID` doesn't match (`_path` refuses).
    NotAnId,
    /// No definition file: `None`.
    Missing,
    /// The config as `read` returns it (`wire(checked(...))`).
    Config(Py),
    /// `Unreadable`, in its words.
    Unreadable(String),
    /// A file only Python can read (or one larger than activation's bound, which this never
    /// reads): Python decides.
    OnlyPython,
}

/// `mentis.magnet.read(root, mid)`: THE ONE NATIVE READ OF A DEFINITION FILE, and the one native
/// check of it (`mentis_ops::magnet::schema`), for the scope, `message_context` and anything else
/// that asks what a Magnet's definition says.
pub(crate) fn read_definition(root: &std::path::Path, mid: &str) -> Definition {
    read_definition_bytes(root, mid).0
}

/// [`read_definition`], and the file's bytes where there were any (the digest of a definition is
/// of those bytes).
pub(crate) fn read_definition_bytes(root: &std::path::Path, mid: &str) -> (Definition, Vec<u8>) {
    let well_formed = mid.len() > 4
        && mid.len() <= 64
        && mid.starts_with("mag-")
        && mid[4..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    if !well_formed {
        return (Definition::NotAnId, Vec::new());
    }
    let path = root
        .join("presentation")
        .join("magnets")
        .join(format!("{mid}.json"));
    let raw = match std::fs::read(&path) {
        Ok(raw) if raw.len() <= crate::front::activate::DEFINITION_MOST => raw,
        Ok(_) => return (Definition::OnlyPython, Vec::new()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (Definition::Missing, Vec::new());
        }
        Err(_) => return (Definition::OnlyPython, Vec::new()),
    };
    let read = match mentis_ops::magnet::schema::definition(mid, &raw) {
        Ok(config) => Definition::Config(config),
        Err(mentis_ops::magnet::schema::Schema::Refused(words)) => Definition::Unreadable(words),
        Err(mentis_ops::magnet::schema::Schema::Unsure(_)) => Definition::OnlyPython,
    };
    (read, raw)
}

/// The definition as JSON, where Python reads one (`mentis.magnet.read` is a config): `None` for
/// none, for one it calls `Unreadable`, and for one only Python can read.
pub(crate) fn config_json(root: &std::path::Path, mid: &str) -> Option<serde_json::Value> {
    match read_definition(root, mid) {
        Definition::Config(config) => serde_json::from_str(&config.dumps()).ok(),
        _ => None,
    }
}

/// `_definition(corpus, mid)`: the definition, or `None` for none and for one that is
/// `Unreadable`.
fn definition(rec: &Rec<'_, '_>, mid: &str) -> R<Option<Py>> {
    match read_definition(rec.root(), mid) {
        Definition::Config(config) => Ok(Some(config)),
        Definition::Missing | Definition::Unreadable(_) => Ok(None),
        // `_path` raises `Refused` for an id `parsed` already holds to the pattern.
        Definition::NotAnId | Definition::OnlyPython => {
            fwd("a Magnet definition only Python reads")
        }
    }
}

/// `scope.reach`, less the owner's authorization ([`opened`]).
fn reach(
    rec: &mut Rec<'_, '_>,
    exchange: bool,
    magnet: Option<&str>,
    grant: &Granted<'_>,
) -> R<Reach> {
    let nothing = |magnet: Option<&str>, turn: Option<String>| Reach {
        exchange,
        magnet: magnet.map(str::to_owned),
        conversation: None,
        turn,
        collections: BTreeSet::new(),
        selected: Vec::new(),
    };
    let Some(mid) = magnet else {
        return Ok(nothing(None, None));
    };
    let (turn, context) = context(rec, grant.expectation)?;
    let config = definition(rec, mid)?;
    let mut conversation = config
        .as_ref()
        .and_then(|c| c.get("conversation"))
        .and_then(Py::as_str)
        .map(str::to_owned);
    if let Some(context) = &context {
        if context.get("magnet").and_then(Py::as_str) != Some(mid) {
            return Ok(nothing(Some(mid), turn));
        }
        match context.get("conversation") {
            None | Some(Py::None) => {}
            Some(Py::Str(said)) if Some(said.as_str()) == conversation.as_deref() => {}
            Some(_) => conversation = None,
        }
    }
    let collections = config
        .as_ref()
        .and_then(|c| c.get("sources"))
        .and_then(Py::as_list)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("collection").and_then(Py::as_str))
        .map(str::to_owned)
        .collect();
    Ok(Reach {
        exchange,
        magnet: Some(mid.to_owned()),
        conversation,
        turn,
        collections,
        selected: selected_refs(context.as_ref()),
    })
}

/// `_opens`: the collections an authorization opens, or `None` for one that opens nothing because
/// it is not what it claims to be.
fn opens(value: Option<&Py>) -> Option<Vec<String>> {
    let items = value?.as_list()?;
    if items.is_empty() || items.len() > OPENS_MOST {
        return None;
    }
    let mut seen: Vec<(&str, Option<String>)> = Vec::new();
    for one in items {
        let Py::Dict(fields) = one else {
            return None;
        };
        let kind = one.get("kind").and_then(Py::as_str)?;
        let (kind, collection) = match kind {
            COLLECTION => {
                let named = one.get("collection").and_then(Py::as_str).map(strip)?;
                if named.is_empty() {
                    return None;
                }
                (COLLECTION, Some(named.to_owned()))
            }
            RUNTIME_SEARCH => (RUNTIME_SEARCH, None),
            _ => return None,
        };
        let known = |key: &str| key == "kind" || (collection.is_some() && key == "collection");
        if fields.iter().any(|(key, _)| !known(key)) {
            return None;
        }
        seen.push((kind, collection));
    }
    let mut distinct = seen.clone();
    distinct.sort();
    distinct.dedup();
    if distinct.len() != seen.len() {
        return None;
    }
    Some(seen.into_iter().filter_map(|(_, c)| c).collect())
}

/// `scope.authorization` and `Reach.outside`: the collections the owner opened for this one
/// exchange. None for a synthesis run, whatever the record holds; an act an execution wrote, or
/// anyone but the owner, opens nothing; nor does another Turn's.
fn opened(rec: &mut Rec<'_, '_>, reach: &Reach) -> R<Vec<String>> {
    let (true, Some(magnet), Some(turn)) = (reach.exchange, &reach.magnet, &reach.turn) else {
        return Ok(Vec::new());
    };
    let owner = crate::turns::owner(rec)?;
    let said = |detail: &Py, key: &str| detail.get(key).and_then(Py::as_str).map(str::to_owned);
    let newest: Vec<_> = rec
        .on_turn(turn)?
        .into_iter()
        .rev()
        .filter(|a| a.is(AUTHORIZED) && said(&a.detail, "magnet").as_ref() == Some(magnet))
        .take(4)
        .collect();
    for row in newest {
        if row.execution.as_deref().is_some_and(|e| !e.is_empty())
            || owner.is_none()
            || row.actor != owner
            || said(&row.detail, "turn").as_ref() != Some(turn)
        {
            continue;
        }
        if let Some(collections) = opens(row.detail.get("opens")) {
            return Ok(collections);
        }
    }
    Ok(Vec::new())
}

/// `scope.note_outside_read`: that this answer reached an authorized source outside the Magnet's
/// collection, once per execution and target.
fn note_outside_read(
    rec: &mut Rec<'_, '_>,
    grant: &Granted<'_>,
    reach: &Reach,
    stamp: &mut Stamp<'_>,
    what: Outside,
) -> R<()> {
    let text = |value: &Option<String>| value.clone().map_or(Py::None, Py::str);
    let mut detail = pyjson::dict([("magnet", text(&reach.magnet)), ("turn", text(&reach.turn))]);
    for (key, value) in what {
        detail.set(key, value);
    }
    let execution = grant.execution.filter(|e| !e.is_empty());
    if let Some(execution) = execution {
        let Py::Dict(wanted) = &detail else {
            return fwd("an outside read this can't describe");
        };
        // `detail_is`: each of these fields equal, as `json_extract` compares them.
        let noted = rec.of_execution(execution)?.iter().any(|a| {
            a.is(OUTSIDE_READ)
                && wanted
                    .iter()
                    .all(|(key, value)| value.as_str().is_some() && a.detail.get(key) == Some(value))
        });
        if noted {
            return Ok(());
        }
    }
    let Some(actor) = grant.participant.filter(|p| !p.is_empty()) else {
        return fwd("an outside read by a grant naming no participant");
    };
    let id = (stamp.new_id)("opr");
    rec.tx.append_act(&ActRecord {
        id,
        at: stamp.now,
        actor: actor.to_owned(),
        act: OUTSIDE_READ.into(),
        conversation: reach.conversation.clone(),
        turn: reach.turn.clone(),
        execution: grant.execution.map(str::to_owned),
        runtime: grant.runtime.map(str::to_owned),
        caused_by: grant.expectation.map(str::to_owned),
        detail: Some(detail),
        ..ActRecord::default()
    })?;
    rec.forget();
    Ok(())
}

/// `str.strip()`.
fn strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

/// `args.get(name)` as a stripped, non-empty string, or `None`.
fn text_arg<'a>(args: &'a Py, name: &str) -> Option<&'a str> {
    args.get(name).and_then(Py::as_str).map(strip).filter(|t| !t.is_empty())
}

fn none_or(text: Option<&str>) -> &str {
    text.unwrap_or("None")
}

/// `_outside_scope(reach_, what)`.
fn outside_scope(reach: &Reach, what: &str) -> String {
    let magnet = none_or(reach.magnet.as_deref());
    let where_ = reach
        .conversation
        .as_deref()
        .unwrap_or("its own Conversation");
    format!(
        "{what} is outside Magnet {magnet}'s collection scope. This execution reads that Magnet's \
         own recorded collection batches, the posts of its own Conversation ({where_}), and the \
         references the owner selected for this exchange -- nothing else. A Magnet's configured \
         sources set its collection scope, and being able to reach a record is not permission to \
         use it (owner correction ent-d85254fe5e1b). Report what you could not read rather than \
         answering from anything else."
    )
}

/// `_unconfirmed(reach_)`.
fn unconfirmed(reach: &Reach) -> String {
    format!(
        "this execution is confined to one Magnet's collection scope and that confinement cannot \
         be confirmed from the record (magnet {}, conversation {}), so nothing is readable under \
         it. Report it rather than reading anything.",
        none_or(reach.magnet.as_deref()),
        none_or(reach.conversation.as_deref())
    )
}

fn repr(text: &str) -> R<String> {
    crate::artifacts::repr(text)
}

/// `_entry_in_scope`: the Conversation itself, a selected reference, or a post, Topic or
/// Participant of it. Not another Conversation.
/// `_anchor_in_scope`: whether this anchor is in a Turn of the Magnet's own Conversation, read as
/// `anchors._anchored_conversation` reads it (the first `anchors-in` link, then that Turn's first
/// `in-conversation` link). An anchor in no Turn refuses, as Python's raised `Refused` does.
fn anchor_in_scope(rec: &mut Rec<'_, '_>, reach: &Reach, aid: &str) -> R<bool> {
    let Some(root) = rec.first_link_from(aid, "anchors-in")? else {
        return Ok(false);
    };
    let conversation = rec.first_link_from(&root, IN_CONVERSATION)?;
    Ok(conversation.is_some() && conversation == reach.conversation)
}

fn entry_in_scope(rec: &mut Rec<'_, '_>, reach: &Reach, r: &str) -> R<bool> {
    let Some(conversation) = reach.conversation.as_deref() else {
        return Ok(false);
    };
    if r == conversation || reach.selected.iter().any(|s| s == r) {
        return Ok(true);
    }
    if crate::session_work::is_kind(rec, r, "conversation")? {
        return Ok(false);
    }
    let first_to = |links: Vec<(String, String)>| links.into_iter().next().map(|(_, to)| to);
    if first_to(crate::turns::links_from(rec, r, IN_CONVERSATION)?).as_deref() == Some(conversation)
    {
        return Ok(true);
    }
    if first_to(crate::turns::links_from(rec, r, TOPIC_OF)?).as_deref() == Some(conversation) {
        return Ok(true);
    }
    Ok(rec
        .links_to(conversation, PARTICIPATES_IN)?
        .into_iter()
        .any(|(_, from)| from.as_deref() == Some(r)))
}

/// `_own_material`: a recorded collection batch of this Magnet, or a Perspective's wording or
/// answer package.
pub(crate) fn own_material(rec: &mut Rec<'_, '_>, magnet: &str, r: &str) -> R<bool> {
    let Some((door, source)) = rec.held_origin(r)? else {
        return Ok(false);
    };
    let door_ok = matches!(door.as_str(), Some("magnet-extract" | "magnet-perspective"));
    let source = source.as_str();
    Ok(door_ok
        && (source == Some(&format!("magnet:{magnet}"))
            || source == Some(&format!("magnet-perspective:{magnet}"))))
}

/// `_acquired_collection`: `Some(its collection)` for an acquired (Bulk Source) object.
fn acquired_collection(rec: &mut Rec<'_, '_>, r: &str) -> R<Option<String>> {
    let Some((_, observed)) = rec.bulk_observation(r)? else {
        return Ok(None);
    };
    match observed.get("collection").and_then(Py::as_str) {
        Some(collection) => Ok(Some(collection.to_owned())),
        None => fwd("a collection named by something other than text"),
    }
}

/// `_artifact_in_scope`: `None` where this artifact is not readable, else what outside source it
/// came from where it is readable only by the owner's authorization.
fn artifact_in_scope(
    rec: &mut Rec<'_, '_>,
    reach: &Reach,
    grant: &Granted<'_>,
    r: &str,
) -> R<Option<Option<Outside>>> {
    let magnet = reach.magnet.as_deref().unwrap_or("");
    if reach.selected.iter().any(|s| s == r) || own_material(rec, magnet, r)? {
        return Ok(Some(None));
    }
    if let Some(collection) = acquired_collection(rec, r)? {
        if reach.collections.contains(&collection) {
            return Ok(Some(None));
        }
        if opened(rec, reach)?.contains(&collection) {
            return Ok(Some(Some(vec![
                ("what", Py::str("artifact")),
                ("collection", Py::str(collection)),
                ("ref", Py::str(r)),
            ])));
        }
        return Ok(None);
    }
    let held =
        crate::artifacts::in_conversation(rec, reach.conversation.as_deref(), r, grant.expectation)?;
    Ok(held.is_ok().then_some(None))
}

/// `_named_refs(name, args)`.
fn named_refs(name: &str, args: &Py) -> Vec<String> {
    let keys: &[&str] = match name {
        "respond" => &["results"],
        "request_decision" => &["on"],
        "request_input" | "answer" => &["post"],
        "anchor" => &["version"],
        "record_discovered_work" => &["regarding"],
        _ => &[],
    };
    let mut out: Vec<String> = Vec::new();
    for key in keys {
        match args.get(key) {
            Some(Py::Str(value)) => out.push(value.clone()),
            Some(Py::List(values)) => {
                out.extend(values.iter().filter_map(Py::as_str).map(str::to_owned));
            }
            _ => {}
        }
    }
    if name == "respond"
        && let Some(parts) = args.get("parts").filter(|p| p.truthy()).and_then(Py::as_list) {
            for part in parts {
                if let Some(r) = part.get("ref").and_then(Py::as_str) {
                    out.push(r.to_owned());
                }
            }
        }
    let mut seen: Vec<String> = Vec::new();
    for r in out {
        let r = strip(&r).to_owned();
        if !r.is_empty() && !seen.contains(&r) {
            seen.push(r);
        }
    }
    seen
}

/// `_named_in_scope`, for a record one of the exchange's writes names: as [`artifact_in_scope`]
/// answers.
fn named_in_scope(
    rec: &mut Rec<'_, '_>,
    reach: &Reach,
    grant: &Granted<'_>,
    r: &str,
) -> R<Option<Option<Outside>>> {
    if Some(r) == reach.conversation.as_deref()
        || Some(r) == reach.turn.as_deref()
        || reach.selected.iter().any(|s| s == r)
    {
        return Ok(Some(None));
    }
    if Some(r) == grant.expectation || Some(r) == grant.run {
        return Ok(Some(None));
    }
    if r.starts_with("adm-") {
        return artifact_in_scope(rec, reach, grant, r);
    }
    let in_scope = if r.starts_with("opr-") {
        let act = rec.act(Some(r))?;
        act.is_some_and(|a| {
            a.conversation.is_some() && a.conversation.as_deref() == reach.conversation.as_deref()
        })
    } else {
        entry_in_scope(rec, reach, r)?
    };
    Ok(in_scope.then_some(None))
}

/// `_collection_outside(reach_, col)`.
fn collection_outside(reach: &Reach, collection: &str) -> R<String> {
    Ok(format!(
        "collection {} is not a configured source of Magnet {} (configured: {}), and the owner \
         authorized no other collection for this exchange. An authorization is the owner's own act \
         on one exchange, it names what it opens, and it does not carry into the next exchange.",
        repr(collection)?,
        none_or(reach.magnet.as_deref()),
        configured(reach)
    ))
}

fn configured(reach: &Reach) -> String {
    let named: Vec<&str> = reach.collections.iter().map(String::as_str).collect();
    if named.is_empty() {
        "none".to_owned()
    } else {
        named.join(", ")
    }
}

/// `why_not`'s `OUTSIDE_READS` branch: one of the Magnet's configured source collections, or one
/// the owner opened for this exchange.
fn source_read(
    rec: &mut Rec<'_, '_>,
    reach: &Reach,
    grant: &Granted<'_>,
    stamp: &mut Stamp<'_>,
    name: &str,
    args: &Py,
) -> R<Option<String>> {
    if !reach.exchange {
        return Ok(Some(SYNTHESIS_NEVER.to_owned()));
    }
    let mut collection = text_arg(args, "collection").map(str::to_owned);
    if collection.is_none()
        && name == "read_source"
        && let Some(r) = text_arg(args, "ref")
    {
        collection = acquired_collection(rec, r)?.filter(|c| !c.is_empty());
        if collection.is_none() {
            return Ok(Some(outside_scope(reach, &repr(r)?)));
        }
    }
    let Some(collection) = collection else {
        return Ok(Some(format!(
            "{name} names one of Magnet {}'s configured source collections: a Magnet-scoped \
             execution does not read across this Brain's acquired material. Configured: {}.",
            none_or(reach.magnet.as_deref()),
            configured(reach)
        )));
    };
    if reach.collections.contains(&collection) {
        return Ok(None);
    }
    if opened(rec, reach)?.contains(&collection) {
        let what = vec![("what", Py::str(name)), ("collection", Py::str(&collection))];
        note_outside_read(rec, grant, reach, stamp, what)?;
        return Ok(None);
    }
    Ok(Some(collection_outside(reach, &collection)?))
}

/// What the native decision says of one call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// It may go on to the ordinary door.
    Allowed,
    /// Refused, in Python's words (`NotPermitted`, boundary `place`).
    Refused(String),
    /// Python's to decide.
    Python(&'static str),
}

/// [`why_not`] in one writer job's transaction, which writes only an authorized outside read's
/// note.
pub fn decide(
    tx: &mut mentis_record::write::Txn<'_>,
    root: &std::path::Path,
    grant: &Granted<'_>,
    stamp: &mut Stamp<'_>,
    name: &str,
    args: &Py,
) -> Result<Decision, mentis_record::write::WriteError> {
    let mut rec = Rec::new(tx, root);
    match why_not(&mut rec, grant, stamp, name, args) {
        Ok(None) => Ok(Decision::Allowed),
        Ok(Some(why)) => Ok(Decision::Refused(why)),
        Err(crate::artifacts::Stop::Forward(why)) => Ok(Decision::Python(why)),
        Err(crate::artifacts::Stop::Write(e)) => Err(e),
    }
}

/// `scope.why_not(surface, confined, grant, name, args)`: `None` where the call may go on to the
/// ordinary door, Python's words where it may not, and a forward where Python must decide.
pub(crate) fn why_not(
    rec: &mut Rec<'_, '_>,
    grant: &Granted<'_>,
    stamp: &mut Stamp<'_>,
    name: &str,
    args: &Py,
) -> R<Option<String>> {
    let Some((conversation_kind, magnet)) = parsed(grant.scope) else {
        return Ok(None);
    };
    let empty = Py::Dict(Vec::new());
    let args = if matches!(args, Py::Dict(_)) { args } else { &empty };
    let reach = reach(rec, conversation_kind, magnet, grant)?;
    if reach.magnet.is_none() || reach.conversation.is_none() {
        return Ok(Some(unconfirmed(&reach)));
    }
    let conversation = reach.conversation.clone().unwrap_or_default();
    let magnet = reach.magnet.clone().unwrap_or_default();
    if NAMES_NOTHING.contains(&name) {
        return Ok(None);
    }
    match name {
        "orient" => {
            let asked = args.get("conversation").and_then(Py::as_str).map(strip);
            if asked == Some(conversation.as_str()) {
                return Ok(None);
            }
            Ok(Some(format!(
                "orient names this Magnet's own Conversation ({conversation}). A Magnet-scoped \
                 execution is not told what else this Brain holds."
            )))
        }
        "resolve" => {
            let Some(r) = text_arg(args, "ref") else {
                return Ok(None);
            };
            if r == magnet {
                return Ok(None);
            }
            let ok = if r.starts_with("adm-") {
                artifact_in_scope(rec, &reach, grant, r)?
            } else {
                entry_in_scope(rec, &reach, r)?.then_some(None)
            };
            let Some(outside) = ok else {
                return Ok(Some(outside_scope(&reach, &repr(r)?)));
            };
            if let Some(what) = outside {
                note_outside_read(rec, grant, &reach, stamp, what)?;
            }
            Ok(None)
        }
        "history" => {
            if args.get("set").is_some_and(Py::truthy) {
                return Ok(Some(format!(
                    "a response set is not part of Magnet {magnet}'s collection scope. {}",
                    outside_scope(&reach, "that set")
                )));
            }
            if args.get("participant").is_some_and(Py::truthy) {
                return Ok(Some(format!(
                    "a Participant's history crosses Conversations. {}",
                    outside_scope(&reach, "that Participant's history")
                )));
            }
            if let Some(turn) = text_arg(args, "turn") {
                return Ok(if entry_in_scope(rec, &reach, turn)? {
                    None
                } else {
                    Some(outside_scope(&reach, &repr(turn)?))
                });
            }
            if let Some(asked) = text_arg(args, "conversation") {
                return Ok(if asked == conversation {
                    None
                } else {
                    Some(outside_scope(&reach, &repr(asked)?))
                });
            }
            Ok(Some(format!(
                "history names this Magnet's own Conversation ({conversation}) or one of its posts."
            )))
        }
        "read_artifact" => {
            let Some(r) = text_arg(args, "ref") else {
                return Ok(None);
            };
            let Some(outside) = artifact_in_scope(rec, &reach, grant, r)? else {
                return Ok(Some(outside_scope(&reach, &repr(r)?)));
            };
            if let Some(what) = outside {
                note_outside_read(rec, grant, &reach, stamp, what)?;
            }
            Ok(None)
        }
        _ if OUTSIDE_READS.contains(&name) => {
            source_read(rec, &reach, grant, stamp, name, args)
        }
        _ if EXCHANGE_WRITES.contains(&name) => {
            if name == "react"
                && let Some(aid) = text_arg(args, "anchor")
                && !anchor_in_scope(rec, &reach, aid)?
            {
                return Ok(Some(outside_scope(&reach, &repr(aid)?)));
            }
            for r in named_refs(name, args) {
                let Some(outside) = named_in_scope(rec, &reach, grant, &r)? else {
                    return Ok(Some(outside_scope(&reach, &repr(&r)?)));
                };
                if let Some(what) = outside {
                    note_outside_read(rec, grant, &reach, stamp, what)?;
                }
            }
            Ok(None)
        }
        _ => Ok(Some(format!(
            "{op} has no Magnet-scoped reading: this execution is confined to Magnet {magnet}'s \
             collection scope, and nothing decides what {op} would read inside it.",
            op = repr(name)?
        ))),
    }
}
