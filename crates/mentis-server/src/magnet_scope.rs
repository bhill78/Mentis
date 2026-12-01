//! `mentis.magnet.scope.why_not` (M3): what a Magnet-scoped execution may name, decided from the
//! record, in the words Python refuses with. Asked by the door for the reads it answers for a
//! Magnet-scoped grant (`front/door.rs`'s `MAGNET_NATIVE`) and inside the op key of each exchange
//! write it answers (`turns::MAGNET_SERVED`, `artifacts::MAGNET_SERVED`); held to Python's case for
//! case by `tests/magnet_scope.rs` and `tests/test_magnet_scope_native.py`.
//!
//! **Three answers, never a fourth:** allowed (`Ok(None)`), refused with Python's words
//! (`Ok(Some(why))`), or Python's to decide (a forward, `Stop::Forward`). It forwards wherever this
//! can't be sure it would say what Python says: an acquired (Bulk Source) object, whose collection
//! is the Sources' to read; the source reads; an exchange asked on a decision form; a purged
//! artifact; text whose `repr` it can't spell. It never widens: nothing
//! here admits what the ordinary door would refuse, and the authorized-widening path (the owner's
//! `magnet-exchange-authorized`, `magnet-outside-source-read`) is reached only through acquired
//! objects and source reads, which forward.
//!
//! **Read from the record and the definition alone**, never from the call's claim about itself:
//! the grant's request, the Turn it was asked on, the managed context the request door froze on
//! it (`agent-request-routed`), and the Magnet's definition file.

use mentis_record::pyjson::Py;

use crate::artifacts::{R, Rec, fwd};
use crate::leases::is_py_space;

const ROUTED: &str = "agent-request-routed";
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

/// `scope.Reach`, as far as the native decision reads it.
struct Reach {
    magnet: Option<String>,
    conversation: Option<String>,
    turn: Option<String>,
    selected: Vec<String>,
}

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
    // `asked_on`: a decision form's question is asked on the form's post, which is Python's.
    if act.detail.get("form").is_some_and(Py::truthy) {
        return fwd("an exchange asked on a decision form");
    }
    let Some(turn) = act.turn.clone().filter(|t| !t.is_empty()) else {
        return Ok((None, None));
    };
    let routed = rec.on_turn(&turn)?.into_iter().find(|a| a.is(ROUTED));
    let context = routed
        .and_then(|a| a.detail.get("managed_context").cloned())
        .filter(|c| matches!(c, Py::Dict(_)));
    Ok((Some(turn), context))
}

/// `magnet.read(root, mid)` as `_definition` takes it: the definition, or `None` for none and for
/// one that isn't wholly a definition.
fn definition(rec: &Rec<'_, '_>, mid: &str) -> Option<serde_json::Value> {
    let path = rec
        .root()
        .join("presentation")
        .join("magnets")
        .join(format!("{mid}.json"));
    let text = std::fs::read_to_string(path).ok()?;
    mentis_ops::magnet::MagnetDefinition::parse(mid, &text).ok()?;
    serde_json::from_str(&text).ok()
}

/// `scope.reach`, less what only the forwarded paths read (the configured collections and the
/// owner's authorization).
fn reach(rec: &mut Rec<'_, '_>, magnet: Option<&str>, grant: &Granted<'_>) -> R<Reach> {
    let Some(mid) = magnet else {
        return Ok(Reach {
            magnet: None,
            conversation: None,
            turn: None,
            selected: Vec::new(),
        });
    };
    let (turn, context) = context(rec, grant.expectation)?;
    let config = definition(rec, mid);
    let mut conversation = config
        .as_ref()
        .and_then(|c| c.get("conversation"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    if let Some(context) = &context {
        if context.get("magnet").and_then(Py::as_str) != Some(mid) {
            return Ok(Reach {
                magnet: Some(mid.to_owned()),
                conversation: None,
                turn,
                selected: Vec::new(),
            });
        }
        match context.get("conversation") {
            None | Some(Py::None) => {}
            Some(Py::Str(said)) if Some(said.as_str()) == conversation.as_deref() => {}
            Some(_) => conversation = None,
        }
    }
    Ok(Reach {
        magnet: Some(mid.to_owned()),
        conversation,
        turn,
        selected: selected_refs(context.as_ref()),
    })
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

/// `_artifact_in_scope`, where it needs no Sources reading: selected, this Magnet's own material,
/// or held in its Conversation. An acquired object forwards.
fn artifact_in_scope(
    rec: &mut Rec<'_, '_>,
    reach: &Reach,
    grant: &Granted<'_>,
    r: &str,
) -> R<bool> {
    let magnet = reach.magnet.as_deref().unwrap_or("");
    if reach.selected.iter().any(|s| s == r) || own_material(rec, magnet, r)? {
        return Ok(true);
    }
    if rec.acquired(r)? {
        return fwd("an acquired object, whose collection the Sources read");
    }
    Ok(crate::artifacts::in_conversation(rec, reach.conversation.as_deref(), r, grant.expectation)?
        .is_ok())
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
    if name == "respond" {
        if let Some(parts) = args.get("parts").filter(|p| p.truthy()).and_then(Py::as_list) {
            for part in parts {
                if let Some(r) = part.get("ref").and_then(Py::as_str) {
                    out.push(r.to_owned());
                }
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

/// `_named_in_scope`, without the widening path (an acquired object forwards).
fn named_in_scope(rec: &mut Rec<'_, '_>, reach: &Reach, grant: &Granted<'_>, r: &str) -> R<bool> {
    if Some(r) == reach.conversation.as_deref()
        || Some(r) == reach.turn.as_deref()
        || reach.selected.iter().any(|s| s == r)
    {
        return Ok(true);
    }
    if Some(r) == grant.expectation || Some(r) == grant.run {
        return Ok(true);
    }
    if r.starts_with("adm-") {
        return artifact_in_scope(rec, reach, grant, r);
    }
    if r.starts_with("opr-") {
        let act = rec.act(Some(r))?;
        return Ok(act.is_some_and(|a| {
            a.conversation.is_some() && a.conversation.as_deref() == reach.conversation.as_deref()
        }));
    }
    entry_in_scope(rec, reach, r)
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

/// [`why_not`] in one writer job's transaction, which it reads and never writes.
pub fn decide(
    tx: &mut mentis_record::write::Txn<'_>,
    root: &std::path::Path,
    grant: &Granted<'_>,
    name: &str,
    args: &Py,
) -> Result<Decision, mentis_record::write::WriteError> {
    let mut rec = Rec::new(tx, root);
    match why_not(&mut rec, grant, name, args) {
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
    name: &str,
    args: &Py,
) -> R<Option<String>> {
    let Some((conversation_kind, magnet)) = parsed(grant.scope) else {
        return Ok(None);
    };
    let empty = Py::Dict(Vec::new());
    let args = if matches!(args, Py::Dict(_)) { args } else { &empty };
    let reach = reach(rec, magnet, grant)?;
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
                entry_in_scope(rec, &reach, r)?
            };
            Ok(if ok {
                None
            } else {
                Some(outside_scope(&reach, &repr(r)?))
            })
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
            Ok(if artifact_in_scope(rec, &reach, grant, r)? {
                None
            } else {
                Some(outside_scope(&reach, &repr(r)?))
            })
        }
        _ if OUTSIDE_READS.contains(&name) => {
            if !conversation_kind {
                return Ok(Some(SYNTHESIS_NEVER.to_owned()));
            }
            fwd("a source read, whose collections the Sources read")
        }
        _ if EXCHANGE_WRITES.contains(&name) => {
            if name == "react"
                && let Some(aid) = text_arg(args, "anchor")
                && !anchor_in_scope(rec, &reach, aid)?
            {
                return Ok(Some(outside_scope(&reach, &repr(aid)?)));
            }
            for r in named_refs(name, args) {
                if !named_in_scope(rec, &reach, grant, &r)? {
                    return Ok(Some(outside_scope(&reach, &repr(&r)?)));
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
