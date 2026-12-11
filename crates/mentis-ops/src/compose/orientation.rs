//! A Conversation's compact orientation: `Conversations.orientation` and `_render_orientation`,
//! `conversation/__init__.py`, as `compose` asks it (no Topic in focus).
//!
//! A navigation brief, not a transcript: the Conversation's name, the four newest posts by their
//! first line, how many are addressed to this Participant and unanswered, the owner's decisions
//! here, and what the carried post replies to.
//!
//! WHAT IS READ. Every statement is keyed by the Conversation. The posts' ids, times and addressees
//! come in one statement; only the posts shown, and those that were ever edited or deleted, are read
//! in full. Python reads every Turn's body for the same answer.

use std::collections::{HashMap, HashSet};

use mentis_record::{Flow, Id, Param};

use crate::acts::Act;
use crate::owner_decisions::{DecisionRow, DecisionsPage, OwnerDecisions, OwnerDecisionsArgs};
use crate::pyjson::{Py, dict, loads};
use crate::window::reads::{self, text};
use crate::{OpError, ReadOp, ReadRequest, act_columns, python};

use super::reader::{Reader, not_owned, text_of};

const TURNS: &str = "SELECT DISTINCT e.id, json_extract(e.body,'$.addressed_to'), e.body, e.recorded_at, e.seq \
     FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_relation = 'in-conversation' AND l.link_to = ?1 AND e.family = 'entry' \
       AND e.def_name = 'contribution' AND e.link_relation IS NULL \
     ORDER BY e.recorded_at, e.seq";
const TOUCHED: &str = "SELECT DISTINCT link_to FROM entry \
     WHERE link_to IN (SELECT value FROM json_each(?1)) \
       AND link_relation IN ('supersedes','deletes')";
const REPLIED: &str = "SELECT DISTINCT link_to FROM entry \
     WHERE link_relation = 'replies-to' AND link_to IN (SELECT value FROM json_each(?1))";
const ACTS: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY seq"
);
const CAUSED: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE caused_by IN (SELECT value FROM json_each(?1)) ORDER BY seq"
);
const ON_TURN: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE turn IN (SELECT value FROM json_each(?1)) ORDER BY seq"
);

pub const STATEMENTS: &[&str] = &[TURNS, TOUCHED, REPLIED, ACTS, CAUSED, ON_TURN];

fn turn_and_addressees(
    row: &dyn mentis_record::Row,
) -> Result<(String, Option<String>), mentis_record::RecordError> {
    let id = text(row, 0)?.unwrap_or_default();
    let raw = text(row, 2)?;
    let addressed = match raw.as_deref() {
        Some(raw) if raw.starts_with("{\"erased\":\"") => loads(raw)
            .map(|body| crate::erased_shape(Some("contribution"), raw, body))
            .and_then(|body| body.get("addressed_to").cloned())
            .map(|addressed| addressed.dumps()),
        _ => text(row, 1)?,
    };
    Ok((id, addressed))
}

/// `ORIENTATION_LINE`.
const LINE: usize = 120;
const RECENT: usize = 4;
const FETCH: &str = "These are references, not content: read a post or entry in full with resolve \
     <id>, earlier posts and acts with history conversation=<id>, and search what was said (the \
     owner's requirements and decisions included) with find.";
/// `threads.MOST_DEPTH` and `owner_replied_later`'s subtree budget.
const MOST_DEPTH: usize = 12;
const SUBTREE: usize = 24;

pub(crate) struct Oriented {
    pub rendered: String,
    /// How many earlier posts the brief does not show.
    pub withheld: usize,
    /// How many post lines shown say less than their post (its first line, at most `LINE`
    /// characters): counted where the line is made, the rendered text unchanged.
    pub lines_cut: usize,
}

/// One post as `orientation`'s `render` gives it, said in one line.
struct Shown {
    id: String,
    by: String,
    parts: Vec<Option<String>>,
    said: String,
}

impl Shown {
    /// Whether `line` says less than the post said (`first_line` keeps one line of `LINE`).
    fn cut(&self) -> bool {
        python::first_line(&self.said, LINE) != python::strip(&self.said)
    }

    /// `_render_orientation`'s `say`.
    fn line(&self) -> String {
        let said = python::first_line(&self.said, LINE);
        let words = if said.is_empty() {
            let kinds: Vec<&str> = self
                .parts
                .iter()
                .map(|kind| kind.as_deref().unwrap_or("untyped"))
                .collect();
            format!("({})", kinds.join(","))
        } else {
            said
        };
        format!("  {} {}: {words}", self.id, self.by)
    }
}

/// A body's parts: `(types, the text parts joined by a space)`.
fn parts_of(body: &Py) -> Result<(Vec<Option<String>>, String), OpError> {
    let parts = match body.get("parts") {
        Some(Py::List(parts)) => parts.as_slice(),
        _ => return Err(not_owned("a post whose parts are not a list")),
    };
    let mut kinds = Vec::with_capacity(parts.len());
    let mut said = Vec::new();
    for part in parts {
        if !part.is_dict() {
            return Err(not_owned("a post part that is not an object"));
        }
        let kind = match part.get("type") {
            Some(Py::Str(kind)) => Some(kind.clone()),
            _ => None,
        };
        if kind.as_deref() == Some("text") {
            said.push(match part.get("text") {
                Some(Py::Str(words)) => words.clone(),
                None => String::new(),
                Some(_) => return Err(not_owned("a text part whose words are not text")),
            });
        }
        kinds.push(kind);
    }
    Ok((kinds, said.join(" ")))
}

fn acts(r: &mut Reader<'_>, sql: &'static str, ids: &[&str]) -> Result<Vec<Act>, OpError> {
    let mut out = Vec::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let list = mentis_rules::id_list(ids.iter().copied());
    r.scope.query(sql, &[Param::Text(&list)], &mut |row| {
        out.push(Act::read(row, 0)?);
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

/// What `owner_replied_later` finds: the reply, the request it carries, when, and the post it
/// answers.
#[derive(Clone)]
pub(super) struct Later {
    pub at: f64,
    pub turn: String,
    pub request: String,
    pub via: String,
}

/// `threads.owner_replied_later`: the owner's latest reply in the line of work `expectation`
/// started, carried as a request.
pub(super) fn owner_replied_later(
    r: &mut Reader<'_>,
    expectation: &str,
    owner: &str,
) -> Result<Option<Later>, OpError> {
    let mut latest: Option<Later> = None;
    let mut frontier = vec![expectation.to_owned()];
    let mut seen: HashSet<String> = HashSet::from([expectation.to_owned()]);
    for _ in 0..MOST_DEPTH {
        if frontier.is_empty() {
            break;
        }
        let mut found: Vec<Later> = Vec::new();
        for root in &frontier {
            // `_subtree`: the request and what was delegated under it, breadth first.
            let mut tree = vec![root.clone()];
            let mut level = vec![root.clone()];
            let mut children: HashMap<String, Vec<Act>> = HashMap::new();
            while !level.is_empty() && tree.len() < SUBTREE {
                let ids: Vec<&str> = level.iter().map(String::as_str).collect();
                let mut next = Vec::new();
                let caused = acts(r, CAUSED, &ids)?;
                for parent in &level {
                    for act in caused
                        .iter()
                        .filter(|act| act.caused_by.as_deref() == Some(parent.as_str()))
                    {
                        children
                            .entry(parent.clone())
                            .or_default()
                            .push(act.clone());
                        if !act.is("work-delegated") {
                            continue;
                        }
                        for child in act.about_items().unwrap_or_default() {
                            let Some(child) = child.string()? else {
                                continue;
                            };
                            if !tree.contains(&child) {
                                tree.push(child.clone());
                                next.push(child);
                            }
                        }
                    }
                }
                level = next;
            }
            tree.truncate(SUBTREE);
            for request in &tree {
                if !children.contains_key(request) {
                    let caused = acts(r, CAUSED, &[request.as_str()])?;
                    children.insert(request.clone(), caused);
                }
                // `_answers_to`.
                let mut posts = Vec::new();
                for act in &children[request] {
                    let Some(turn) = act.turn.clone().filter(|turn| !turn.is_empty()) else {
                        continue;
                    };
                    let answers = if act.is("turn-said") {
                        act.detail_object()?.text("answers_request")?.as_deref()
                            == Some(request.as_str())
                    } else {
                        act.is("outcome-claimed")
                            || act.is("manual-session-outcome-recorded")
                            || act.is("detached-armed")
                            || act.is("detached-reported")
                    };
                    if answers {
                        posts.push(turn);
                    }
                }
                for post in posts {
                    let replies = r.links_to("replies-to", &[post.as_str()])?;
                    for reply in replies {
                        let Some(entry) = r.entry(&reply.from)? else {
                            continue;
                        };
                        if entry.attributed_to.as_deref() != Some(owner) {
                            continue;
                        }
                        for act in acts(r, ON_TURN, &[reply.from.as_str()])? {
                            if !act.is("expectation-recorded")
                                || act.actor.as_deref() != Some(owner)
                                || seen.contains(&act.id)
                            {
                                continue;
                            }
                            let detail = act.detail_object()?;
                            let work = match detail.get("expects") {
                                None => true,
                                Some(expects) if expects.is_null() => true,
                                Some(expects) => expects.string()?.as_deref() == Some("result"),
                            };
                            if work {
                                seen.insert(act.id.clone());
                                found.push(Later {
                                    at: act.at,
                                    turn: reply.from.clone(),
                                    request: act.id.clone(),
                                    via: post.clone(),
                                });
                            }
                        }
                    }
                }
            }
        }
        if found.is_empty() {
            break;
        }
        // `max(found, key=at)`: the first of the newest.
        let mut newest = &found[0];
        for candidate in &found[1..] {
            if candidate.at > newest.at {
                newest = candidate;
            }
        }
        if latest.as_ref().is_none_or(|held| newest.at >= held.at) {
            latest = Some(newest.clone());
        }
        frontier = found.into_iter().map(|later| later.request).collect();
    }
    Ok(latest)
}

/// `_replied_since`, for the decision rows asked under work the owner has since replied past.
fn replied_since(
    r: &mut Reader<'_>,
    rows: &[&DecisionRow],
) -> Result<HashMap<String, String>, OpError> {
    let mut out = HashMap::new();
    if rows.is_empty() {
        return Ok(out);
    }
    let Some(owner) = crate::window::classify::owner_of(r.scope)? else {
        return Ok(out);
    };
    let ids: Vec<&str> = rows.iter().map(|row| row.expectation.as_str()).collect();
    for asked in acts(r, ACTS, &ids)? {
        let Some(cause) = asked.caused_by.clone().filter(|cause| !cause.is_empty()) else {
            continue;
        };
        if let Some(Later { turn, request, .. }) = owner_replied_later(r, &cause, &owner)?
            && request != cause
        {
            out.insert(
                asked.id.clone(),
                format!(
                    " [owner replied since: {turn} → {request}; it was asked about an \
                         earlier round of this work]"
                ),
            );
        }
    }
    Ok(out)
}

/// `_REFERENCE.search`: `(?:ent|opr|adm)-[0-9a-f]{12}`.
fn is_reference(line: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let bytes = line.as_bytes();
    let mut at = 0;
    while at + 16 <= bytes.len() {
        let head = &bytes[at..at + 4];
        if (head == b"ent-" || head == b"opr-" || head == b"adm-")
            && bytes[at + 4..at + 16]
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
            && line[..at].chars().next_back().is_none_or(|c| !word(c))
            && line[at + 16..].chars().next().is_none_or(|c| !word(c))
        {
            return true;
        }
        at += 1;
    }
    false
}

/// `versions.deletion_of`: whether this entry was deleted. A Turn, Topic, Conversation or
/// Participant by its line; anything else only by a deletion of this entry itself.
fn deleted(r: &mut Reader<'_>, id: &str) -> Result<bool, OpError> {
    let Some(entry) = r.entry(id)? else {
        return Ok(false);
    };
    if !entry.is_node() {
        return Ok(false);
    }
    if entry.body.get("erased").is_some() {
        return Err(not_owned("an anchor into permanently deleted material"));
    }
    if matches!(
        entry.kind.as_deref(),
        Some("contribution" | "topic" | "conversation" | "participant")
    ) {
        let lines = mentis_rules::lines_of(r.scope, &[Id(id.to_owned())])?;
        return Ok(lines
            .get(&Id(id.to_owned()))
            .is_some_and(|line| line.deletion.is_some()));
    }
    for next in r.superseded_by(id)? {
        if r.entry(&next)?.is_some_and(|record| record.is_deletion()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `anchors.origin`, as `anchors.origin_lines` says it: where this Conversation was opened from,
/// resolved now from the immutable version. Lineage, not the parent's transcript. Empty where it
/// was not opened from an anchor.
fn origin_lines(r: &mut Reader<'_>, conversation: &str) -> Result<Vec<String>, OpError> {
    let Some(link) = r
        .links_from("opened-from", &[conversation])?
        .into_iter()
        .next()
    else {
        return Ok(Vec::new());
    };
    if link.body.get("erased").is_some_and(Py::truthy) {
        return Err(not_owned(
            "a Conversation whose origin was permanently deleted",
        ));
    }
    let why = match link.body.get("reason") {
        None | Some(Py::None) => "None".to_owned(),
        Some(Py::Str(why)) => why.clone(),
        Some(_) => return Err(not_owned("an origin whose reason is not text")),
    };
    let anchor = r
        .entry(&link.to)?
        .ok_or_else(|| not_owned("an origin whose anchor the record does not hold"))?;
    let empty = Py::Dict(Vec::new());
    let selector = match anchor.body.get("selector") {
        Some(selector) if selector.is_dict() => selector,
        _ => &empty,
    };
    let root = r
        .links_from("anchors-in", &[anchor.id.as_str()])?
        .into_iter()
        .next()
        .map(|link| link.to)
        .ok_or_else(|| not_owned("an origin whose anchor is in no Turn"))?;
    let parent = reads::homes_of(r.scope, &[root.as_str()])?
        .remove(&root)
        .ok_or_else(|| not_owned("an origin whose Turn is in no Conversation"))?;
    let parent_name =
        match mentis_rules::name_reads(r.scope, &[Id(parent.clone())])?.remove(&Id(parent)) {
            Some(mentis_rules::NameRead::Named(name)) => name,
            _ => return Err(not_owned("an origin whose Conversation has no plain name")),
        };
    let turn = r
        .entry(&root)?
        .ok_or_else(|| not_owned("an origin whose Turn the record does not hold"))?;
    let author = match turn.attributed_to.as_deref() {
        Some(by) => r.alias(by)?,
        None => return Err(not_owned("an origin whose Turn nobody is named for")),
    };
    let anchored_by = match anchor.attributed_to.as_deref() {
        Some(by) => r.alias(by)?,
        None => return Err(not_owned("an origin whose anchor nobody is named for")),
    };
    let whole = selector.get("type").and_then(Py::as_str) == Some("version");
    let version = selector.get("version").and_then(Py::as_str).unwrap_or("");
    // `source`: deletion first, of the Turn the anchor is in and of the version it names.
    let mut gone = deleted(r, &root)?;
    if !gone && !version.is_empty() {
        gone = deleted(r, version)?;
    }
    let on = if whole {
        "a whole Turn"
    } else {
        "a passage of a Turn"
    };
    let mut lines = vec![format!(
        "Opened from an anchor ({}) on {on} ({root}) by {author} in \u{201c}{parent_name}\u{201d}, anchored by {anchored_by}.",
        anchor.id
    )];
    if gone {
        lines.push("The anchored material was deleted; its words are not shown.".to_owned());
    } else {
        let named = if version.is_empty() {
            None
        } else {
            r.entry(version)?.filter(|entry| entry.is_node())
        };
        let mut unresolvable = None;
        let mut excerpt = None;
        match named {
            None => unresolvable = Some("the record holds no version this anchor names"),
            Some(named) if selector.get("type").and_then(Py::as_str) == Some("text-range") => {
                let int = |name: &str| match selector.get(name) {
                    Some(Py::Int(n)) => n.parse::<usize>().ok(),
                    _ => None,
                };
                let parts = named.body.get("parts").and_then(Py::as_list).unwrap_or(&[]);
                let part = int("part").and_then(|at| parts.get(at)).filter(|part| {
                    part.is_dict() && part.get("type").and_then(Py::as_str) == Some("text")
                });
                match part {
                    None => unresolvable = Some("that version has no such text part"),
                    Some(part) => {
                        let text = match part.get("text") {
                            Some(Py::Str(text)) => text.as_str(),
                            Some(other) if other.truthy() => {
                                return Err(not_owned("an anchored part whose words are not text"));
                            }
                            _ => "",
                        };
                        let length = text.chars().count();
                        match (int("start"), int("end")) {
                            (Some(start), Some(end)) if start < end && end <= length => {
                                excerpt = Some(
                                    text.chars()
                                        .skip(start)
                                        .take(end - start)
                                        .collect::<String>(),
                                );
                            }
                            _ => unresolvable = Some("that text part has no such range"),
                        }
                    }
                }
            }
            Some(_) => {}
        }
        if let Some(why_not) = unresolvable {
            lines.push(format!("The anchored place cannot be read: {why_not}."));
        } else if !whole {
            lines.push(format!(
                "The anchored passage, as that version reads: \u{201c}{}\u{201d}",
                excerpt.as_deref().unwrap_or("None")
            ));
        }
    }
    lines.push(format!("Why this was opened: {why}"));
    Ok(lines)
}

/// `orientation`, then `_render_orientation`, with default options (`recent = 4`, no Topic).
pub(crate) fn orientation(
    r: &mut Reader<'_>,
    conversation: &str,
    participant: &str,
    carrying: Option<&str>,
) -> Result<Oriented, OpError> {
    orientation_with(
        r,
        conversation,
        Some(participant),
        carrying,
        RECENT as i64,
        None,
    )
}

/// `orientation` with explicit `recent` count and optional `topic` focus (`GET /api/context`).
pub(crate) fn orientation_with(
    r: &mut Reader<'_>,
    conversation: &str,
    participant: Option<&str>,
    carrying: Option<&str>,
    recent_limit: i64,
    topic: Option<&str>,
) -> Result<Oriented, OpError> {
    // UNDER ITS CURRENT NAME: a renamed Conversation reads as it now does.
    let read = mentis_rules::now_reads(r.scope, &[Id(conversation.to_owned())])?;
    let reading = read
        .get(&Id(conversation.to_owned()))
        .ok_or_else(|| OpError::NotFound {
            what: conversation.to_owned(),
        })?;
    if reading.python_says {
        return Err(not_owned("a Conversation Python has to read"));
    }
    let body = loads(&reading.body_json)
        .map(|body| crate::erased_shape(Some("conversation"), &reading.body_json, body))
        .ok_or_else(|| not_owned("a Conversation's body"))?;
    let name = text_of(&body, "name")?.ok_or_else(|| not_owned("a Conversation with no name"))?;
    let about = text_of(&body, "about")?.unwrap_or_default();

    let opened_from = origin_lines(r, conversation)?;

    let mut turns: Vec<(String, Option<String>)> = Vec::new();
    r.scope
        .query(TURNS, &[Param::Text(conversation)], &mut |row| {
            turns.push(turn_and_addressees(row)?);
            Ok(Flow::Continue)
        })?;
    let ids: Vec<&str> = turns.iter().map(|(id, _)| id.as_str()).collect();
    let list = mentis_rules::id_list(ids.iter().copied());
    let mut touched = HashSet::new();
    if !ids.is_empty() {
        r.scope.query(TOUCHED, &[Param::Text(&list)], &mut |row| {
            touched.extend(text(row, 0)?);
            Ok(Flow::Continue)
        })?;
    }

    // Optional Topic focus (`cv.orientation(..., topic=topic)`).
    let mut focus_name: Option<String> = None;
    let mut focused_ids: Vec<String> = Vec::new();
    let mut reply_context_ids: Vec<String> = Vec::new();
    let mut elsewhere: usize = 0;
    if let Some(topic_id) = topic {
        let topic_links = r.links_from("topic-of", &[topic_id])?;
        let topic_links = r.in_force(topic_links)?;
        let belongs = topic_links.first().is_some_and(|l| l.to == conversation);
        if !belongs {
            return Err(OpError::BadRequest {
                why: "that topic does not organise this conversation".to_owned(),
            });
        }
        let tread = mentis_rules::now_reads(r.scope, &[Id(topic_id.to_owned())])?;
        let treading = tread
            .get(&Id(topic_id.to_owned()))
            .filter(|t| !t.python_says)
            .ok_or_else(|| not_owned("a Topic Python has to present"))?;
        let tbody = loads(&treading.body_json)
            .map(|body| crate::erased_shape(Some("topic"), &treading.body_json, body))
            .ok_or_else(|| not_owned("a Topic's body"))?;
        let tname = text_of(&tbody, "name")?.ok_or_else(|| not_owned("a Topic with no name"))?;
        focus_name = Some(tname);

        let filed = r.links_to("about-topic", &[topic_id])?;
        let filed = r.in_force(filed)?;
        let wanted: HashSet<String> = filed.into_iter().map(|l| l.from).collect();
        for (tid, _) in &turns {
            if wanted.contains(tid) {
                focused_ids.push(tid.clone());
            }
        }
        if !focused_ids.is_empty() {
            let frefs: Vec<&str> = focused_ids.iter().map(String::as_str).collect();
            let rep_links = r.links_from("replies-to", &frefs)?;
            let replied_to: HashSet<String> = rep_links.into_iter().map(|l| l.to).collect();
            for (tid, _) in &turns {
                if replied_to.contains(tid) && !wanted.contains(tid) {
                    reply_context_ids.push(tid.clone());
                }
            }
        }
        elsewhere = turns.len().saturating_sub(focused_ids.len());
    }

    let active_turns: Vec<&str> = if topic.is_some() {
        focused_ids.iter().map(String::as_str).collect()
    } else {
        turns.iter().map(|(id, _)| id.as_str()).collect()
    };
    let recent: Vec<String> = super::brain_orientation::py_tail(&active_turns, recent_limit)
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let withheld: usize = if recent_limit >= 0 {
        active_turns
            .len()
            .saturating_sub(usize::try_from(recent_limit).unwrap_or(usize::MAX))
    } else {
        active_turns
            .len()
            .saturating_add(usize::try_from(-recent_limit).unwrap_or(0))
    };

    // THE POST BEING CARRIED AND WHAT IT REPLIES TO.
    let mut carried: Option<(String, String)> = None;
    if let Some(carrying) = carrying.filter(|post| !post.is_empty())
        && let Some(link) = r.links_from("replies-to", &[carrying])?.into_iter().next()
    {
        carried = Some((carrying.to_owned(), link.to));
    }

    // As each of these now reads: the posts shown, and every post that was edited or deleted.
    let mut wanted: Vec<Id> = touched.iter().cloned().map(Id).collect();
    let mut wanted_set: HashSet<String> = touched.clone();
    for id in recent.iter().chain(reply_context_ids.iter()) {
        if wanted_set.insert(id.clone()) {
            wanted.push(Id(id.clone()));
        }
    }
    if let Some((_, target)) = &carried
        && wanted_set.insert(target.clone())
    {
        wanted.push(Id(target.clone()));
    }
    let readings = mentis_rules::now_reads(r.scope, &wanted)?;
    let here: HashSet<&str> = turns.iter().map(|(id, _)| id.as_str()).collect();
    let shown = |r: &mut Reader<'_>, id: &str| -> Result<Option<Shown>, OpError> {
        let Some(entry) = r.entry(id)? else {
            return Ok(None);
        };
        if !entry.is("contribution") {
            return Ok(None);
        }
        // A post of this Conversation as it now reads; one from elsewhere as its own row, which
        // is what `orientation` reads of a carried post's target outside the Conversation.
        let body = if here.contains(id) {
            let reading = readings
                .get(&Id(id.to_owned()))
                .filter(|reading| !reading.python_says)
                .ok_or_else(|| not_owned("a post Python has to read"))?;
            loads(&reading.body_json)
                .map(|body| crate::erased_shape(Some("contribution"), &reading.body_json, body))
                .ok_or_else(|| not_owned("a post's body"))?
        } else {
            entry.body.clone()
        };
        let (parts, said) = parts_of(&body)?;
        let by = match entry.attributed_to.as_deref() {
            Some(by) => r.alias(by)?,
            None => return Err(not_owned("a post nobody is named for")),
        };
        Ok(Some(Shown {
            id: id.to_owned(),
            by,
            parts,
            said,
        }))
    };

    let mut lines = vec![format!("Conversation: {name} ({conversation})")];
    let mut lines_cut = 0;
    if !about.is_empty() {
        lines.push(python::first_line(&about, 300));
    }
    lines.extend(opened_from);
    if let Some(tname) = &focus_name {
        lines.push(format!("Focused on topic: {tname}"));
    }
    if let Some((post, target)) = &carried {
        lines.push(format!("The post you are carrying ({post}) replies to:"));
        lines.push(match shown(r, target)? {
            Some(row) => {
                lines_cut += usize::from(row.cut());
                row.line()
            }
            None => format!("  {target} ?: (not available)"),
        });
    }
    if !recent.is_empty() || !reply_context_ids.is_empty() {
        lines.push("Recent posts (oldest first):".to_owned());
    }
    for id in &reply_context_ids {
        let row = shown(r, id)?.ok_or_else(|| not_owned("a post that moved while it was read"))?;
        lines_cut += usize::from(row.cut());
        lines.push(format!("{}   [answered from another topic]", row.line()));
    }
    for id in &recent {
        let row = shown(r, id)?.ok_or_else(|| not_owned("a post that moved while it was read"))?;
        lines_cut += usize::from(row.cut());
        lines.push(row.line());
    }
    if withheld > 0 {
        lines.push(format!("  {withheld} earlier posts not shown"));
    }
    if elsewhere > 0 {
        lines.push(format!(
            "  {elsewhere} further contributions in this conversation, under other topics or none"
        ));
    }

    // THE POSTS INCLUDED HERE FROM OTHER CONVERSATIONS, as references and nothing more.
    let included = included(r, conversation)?;
    if !included.is_empty() {
        lines.push(
            "Included here from other conversations (references, not their content):".to_owned(),
        );
    }
    for row in &included {
        let said = match row.first_line.as_deref() {
            None => "(deleted)",
            Some("") => "(no text)",
            Some(first) => first,
        };
        lines.push(format!(
            "  {}: #{} in “{}” ({}): {said}",
            row.post, row.number, row.home_name, row.home
        ));
    }

    // Obligations are a Conversation fact: what somebody is still waiting on this Participant for.
    let waiting = unresolved(r, participant, &turns, &touched, &readings)?;
    if !waiting.is_empty() {
        let newest: Vec<&str> = waiting.iter().rev().take(3).map(String::as_str).collect();
        lines.push(format!(
            "  awaiting you: {} (newest: {})",
            waiting.len(),
            newest.join(", ")
        ));
    }

    // WHAT THE OWNER ALREADY SETTLED HERE, and what is still open.
    let page = decided(r, conversation)?;
    let rows: Vec<&DecisionRow> = page.open.iter().chain(page.answered.iter()).collect();
    let since = replied_since(r, &rows)?;
    let none = String::new();
    if !page.answered.is_empty() {
        lines.push(format!(
            "Owner decisions already answered here ({}, newest first; they bind this work):",
            page.answered_count
        ));
        for row in &page.answered {
            lines.push(format!(
                "  {}: {} -> {}{}",
                row.expectation,
                row.question,
                row.answer.as_deref().unwrap_or("answered"),
                since.get(&row.expectation).unwrap_or(&none)
            ));
        }
    }
    if !page.open.is_empty() {
        lines.push(format!(
            "Owner decisions still open here ({}, newest first; already asked, do not ask them \
             again):",
            page.open_count
        ));
        for row in &page.open {
            lines.push(format!(
                "  {}: {}{}",
                row.expectation,
                row.question,
                since.get(&row.expectation).unwrap_or(&none)
            ));
        }
    }
    // SAID ONLY WHERE SOMETHING IS REFERENCED.
    if lines[1..].iter().any(|line| is_reference(line)) {
        lines.push(FETCH.to_owned());
    }
    Ok(Oriented {
        rendered: lines.join("\n"),
        withheld,
        lines_cut,
    })
}

/// One post included here from another Conversation (`included_references`).
struct Included {
    post: String,
    home: String,
    home_name: String,
    number: String,
    /// `None` where the post was deleted.
    first_line: Option<String>,
}

fn included(r: &mut Reader<'_>, conversation: &str) -> Result<Vec<Included>, OpError> {
    let links = r.links_to("linked-into", &[conversation])?;
    let links = r.in_force(links)?;
    if links.is_empty() {
        return Ok(Vec::new());
    }
    let mut posts: Vec<String> = Vec::new();
    for link in links {
        if !posts.contains(&link.from) {
            posts.push(link.from);
        }
    }
    r.load(&posts)?;
    let mut held = Vec::new();
    for post in posts {
        if r.entry(&post)?.is_some() {
            held.push(post);
        }
    }
    let refs: Vec<&str> = held.iter().map(String::as_str).collect();
    let homes = reads::homes_of(r.scope, &refs)?;
    let numbers = reads::numbers_of(r.scope, &homes)?;
    let home_ids: Vec<Id> = homes
        .values()
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .map(Id)
        .collect();
    let names = mentis_rules::name_reads(r.scope, &home_ids)?;
    let ids: Vec<Id> = held.iter().cloned().map(Id).collect();
    let now = mentis_rules::now_reads(r.scope, &ids)?;
    let mut out = Vec::new();
    for post in held {
        let home = homes
            .get(&post)
            .ok_or_else(|| not_owned("an included post with no home Conversation"))?;
        let home_name = match names.get(&Id(home.clone())) {
            Some(mentis_rules::NameRead::Named(name)) => name.clone(),
            _ => return Err(not_owned("an included post whose home has no plain name")),
        };
        let number = numbers
            .get(&post)
            .ok_or_else(|| not_owned("an included post with no number"))?
            .to_string();
        let reading = now
            .get(&Id(post.clone()))
            .filter(|reading| !reading.python_says)
            .ok_or_else(|| not_owned("an included post Python has to read"))?;
        let first_line = if reading.deleted.is_some() {
            None
        } else {
            let body = loads(&reading.body_json)
                .map(|body| crate::erased_shape(Some("contribution"), &reading.body_json, body))
                .ok_or_else(|| not_owned("a post's body"))?;
            let mut flow = String::new();
            for part in body.get("parts").and_then(Py::as_list).unwrap_or(&[]) {
                if matches!(
                    part.get("type").and_then(Py::as_str),
                    Some("text" | "topic" | "turn" | "conversation" | "acquired" | "object")
                ) {
                    match part.get("text") {
                        Some(Py::Str(words)) => flow.push_str(words),
                        Some(other) if other.truthy() => {
                            return Err(not_owned("a part whose words are not text"));
                        }
                        _ => {}
                    }
                }
            }
            Some(python::first_line(&flow, 160))
        };
        out.push(Included {
            home: home.clone(),
            post,
            home_name,
            number,
            first_line,
        });
    }
    Ok(out)
}

/// The posts addressed to this Participant that nothing replies to, oldest first.
fn unresolved(
    r: &mut Reader<'_>,
    participant: Option<&str>,
    turns: &[(String, Option<String>)],
    touched: &HashSet<String>,
    readings: &HashMap<Id, mentis_rules::Reading>,
) -> Result<Vec<String>, OpError> {
    let mut mine = Vec::new();
    for (id, addressed) in turns {
        let addressed = if touched.contains(id) {
            let reading = readings
                .get(&Id(id.clone()))
                .filter(|reading| !reading.python_says)
                .ok_or_else(|| not_owned("a post Python has to read"))?;
            loads(&reading.body_json)
                .map(|body| crate::erased_shape(Some("contribution"), &reading.body_json, body))
                .and_then(|body| body.get("addressed_to").cloned())
                .ok_or_else(|| not_owned("a post with nobody addressed"))?
        } else {
            addressed
                .as_deref()
                .and_then(loads)
                .ok_or_else(|| not_owned("a post with nobody addressed"))?
        };
        let Py::List(addressed) = addressed else {
            return Err(not_owned("a post whose addressees are not a list"));
        };
        let matched = match participant {
            Some(p) => addressed.iter().any(|who| who.as_str() == Some(p)),
            None => addressed.iter().any(|who| matches!(who, Py::None)),
        };
        if matched {
            mine.push(id.clone());
        }
    }
    let mut replied = HashSet::new();
    if !mine.is_empty() {
        let list = mentis_rules::id_list(mine.iter().map(String::as_str));
        r.scope.query(REPLIED, &[Param::Text(&list)], &mut |row| {
            replied.extend(text(row, 0)?);
            Ok(Flow::Continue)
        })?;
    }
    mine.retain(|id| !replied.contains(id));
    Ok(mine)
}

/// `owner_decisions` as an orientation names them.
fn decided(r: &mut Reader<'_>, conversation: &str) -> Result<DecisionsPage, OpError> {
    let request = ReadRequest {
        args: OwnerDecisionsArgs {
            conversation: conversation.to_owned(),
            offset: 0,
        },
        cursor: None,
        limit: Some(5),
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(30),
    };
    OwnerDecisions
        .read(r.scope, &request)?
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| not_owned("owner decisions that moved while they were read"))
}

/// `Conversations.orientation` itself, as the detailed brief returns it: no Topic in focus and
/// no carried post. Its keys, in order.
pub(crate) fn structured(
    r: &mut Reader<'_>,
    conversation: &str,
    participant: &str,
) -> Result<Vec<(&'static str, Py)>, OpError> {
    let read = mentis_rules::now_reads(r.scope, &[Id(conversation.to_owned())])?;
    let reading = read
        .get(&Id(conversation.to_owned()))
        .filter(|reading| !reading.python_says)
        .ok_or_else(|| not_owned("a Conversation Python has to read"))?;
    let body = loads(&reading.body_json)
        .map(|body| crate::erased_shape(Some("conversation"), &reading.body_json, body))
        .ok_or_else(|| not_owned("a Conversation's body"))?;
    let named = |field: &str| {
        body.get(field)
            .cloned()
            .ok_or_else(|| not_owned("a Conversation with no name or about"))
    };
    let mut out = vec![
        ("conversation", Py::str(conversation)),
        ("name", named("name")?),
        ("about", named("about")?),
    ];
    if let Some(origin) = crate::annotations::origin_of(r.scope, conversation)? {
        out.push(("origin", origin));
    }

    let mut turns: Vec<(String, Option<String>)> = Vec::new();
    r.scope
        .query(TURNS, &[Param::Text(conversation)], &mut |row| {
            turns.push(turn_and_addressees(row)?);
            Ok(Flow::Continue)
        })?;
    let list = mentis_rules::id_list(turns.iter().map(|(id, _)| id.as_str()));
    let mut touched = HashSet::new();
    if !turns.is_empty() {
        r.scope.query(TOUCHED, &[Param::Text(&list)], &mut |row| {
            touched.extend(text(row, 0)?);
            Ok(Flow::Continue)
        })?;
    }
    let recent: Vec<String> = turns
        .iter()
        .skip(turns.len().saturating_sub(RECENT))
        .map(|(id, _)| id.clone())
        .collect();
    let mut wanted: Vec<Id> = touched.iter().cloned().map(Id).collect();
    wanted.extend(
        recent
            .iter()
            .filter(|id| !touched.contains(*id))
            .cloned()
            .map(Id),
    );
    let readings = mentis_rules::now_reads(r.scope, &wanted)?;

    let rows: Vec<Py> = included(r, conversation)?
        .into_iter()
        .map(|row| {
            let mut shown = dict([
                ("id", Py::str(&row.post)),
                ("home", Py::str(&row.home)),
                ("home_name", Py::str(&row.home_name)),
                ("number", Py::Int(row.number)),
            ]);
            match row.first_line {
                Some(first) => shown.set("first_line", Py::Str(first)),
                None => {
                    shown.set("first_line", Py::None);
                    shown.set("deleted", Py::Bool(true));
                }
            }
            shown
        })
        .collect();
    if !rows.is_empty() {
        out.push(("included", Py::List(rows)));
    }
    out.push(("topic", Py::None));

    let mut shown = Vec::new();
    for id in &recent {
        let reading = readings
            .get(&Id(id.clone()))
            .filter(|reading| !reading.python_says)
            .ok_or_else(|| not_owned("a post Python has to read"))?;
        let body = loads(&reading.body_json)
            .map(|body| crate::erased_shape(Some("contribution"), &reading.body_json, body))
            .ok_or_else(|| not_owned("a post's body"))?;
        let (kinds, said) = parts_of(&body)?;
        let entry = r
            .entry(id)?
            .ok_or_else(|| not_owned("a post that moved while it was read"))?;
        let by = match entry.attributed_to.as_deref() {
            Some(by) => r.alias(by)?,
            None => return Err(not_owned("a post nobody is named for")),
        };
        let mut row = dict([("id", Py::str(id)), ("by", Py::Str(by))]);
        if reading.deleted.is_some() {
            row.set("deleted", Py::Bool(true));
        }
        if reading.revision.is_some() {
            row.set("edited", Py::Bool(true));
        }
        row.set(
            "parts",
            Py::List(
                kinds
                    .iter()
                    .map(|kind| Py::opt_str(kind.as_deref()))
                    .collect(),
            ),
        );
        // `topics_of(turn, conversation)`: its standing filings under this Conversation's Topics
        let filed = r.links_from("about-topic", &[id.as_str()])?;
        let filed = r.in_force(filed)?;
        let mut topics = Vec::new();
        for link in filed {
            let home = r.links_from("topic-of", &[link.to.as_str()])?;
            if home.first().is_some_and(|home| home.to == conversation) {
                topics.push(Py::str(&link.to));
            }
        }
        row.set("topics", Py::List(topics));
        row.set("said", Py::Str(said));
        shown.push(row);
    }
    out.push(("recent", Py::List(shown)));
    out.push(("reply_context", Py::List(Vec::new())));
    let waiting = unresolved(r, Some(participant), &turns, &touched, &readings)?;
    out.push((
        "unresolved_for_you",
        Py::List(waiting.iter().map(Py::str).collect()),
    ));
    out.push((
        "withheld",
        Py::int(turns.len().saturating_sub(RECENT) as i64),
    ));
    out.push(("elsewhere_in_conversation", Py::int(0)));

    let page = decided(r, conversation)?;
    if !page.open.is_empty()
        || !page.answered.is_empty()
        || page.open_count > 0
        || page.answered_count > 0
    {
        let owner = crate::window::classify::owner_of(r.scope)?;
        let listed = |r: &mut Reader<'_>, rows: &[DecisionRow]| -> Result<Py, OpError> {
            let mut out = Vec::new();
            for row in rows {
                let mut shown = dict([
                    ("expectation", Py::str(&row.expectation)),
                    ("post", Py::opt_str(row.post.as_deref())),
                    ("question", Py::str(&row.question)),
                ]);
                if let Some(answer) = &row.answer {
                    shown.set("answer", Py::str(answer));
                }
                let asked = acts(r, ACTS, &[row.expectation.as_str()])?;
                let cause = asked
                    .first()
                    .and_then(|asked| asked.caused_by.clone())
                    .filter(|cause| !cause.is_empty());
                if let (Some(cause), Some(owner)) = (cause, owner.as_deref())
                    && let Some(later) = owner_replied_later(r, &cause, owner)?
                    && later.request != cause
                {
                    shown.set(
                        "owner_replied",
                        dict([
                            ("turn", Py::str(&later.turn)),
                            ("request", Py::str(&later.request)),
                            (
                                "at",
                                if later.at == 0.0 || later.at.is_nan() {
                                    Py::int(0)
                                } else {
                                    Py::Float(later.at)
                                },
                            ),
                            ("via", Py::str(&later.via)),
                        ]),
                    );
                }
                out.push(shown);
            }
            Ok(Py::List(out))
        };
        let open = listed(r, &page.open)?;
        let answered = listed(r, &page.answered)?;
        out.push((
            "decisions",
            dict([
                ("open", open),
                ("answered", answered),
                ("open_count", Py::int(page.open_count as i64)),
                ("answered_count", Py::int(page.answered_count as i64)),
            ]),
        ));
    }
    Ok(out)
}
