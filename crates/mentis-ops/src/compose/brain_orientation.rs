//! `Brain.orientation` and `Brain.render` (`mentis/brain/__init__.py`) for Brain-scoped
//! `/api/context` composition. Reuses `lists` and `conversation_live::response_rows` so the
//! counts, attention items and live executions stay consistent across every surface.

use std::collections::{BTreeSet, HashMap, HashSet};

use mentis_record::pyjson::{Py, loads};
use mentis_record::{Flow, Id, Param, ReadScope, Value};

use crate::OpError;
use crate::conversation_live;
use crate::lists::{
    self, ALL_CONVERSATIONS, PARTICIPANT_CONVERSATIONS, conversation_topics, deleted,
    participants_now, read_conversations,
};
use crate::overlay::{Overlay, read_token};
use crate::window::reads;

use super::reader::not_owned;

const CONVERSATIONS_CAP: usize = 12;
const PARTICIPANTS_CAP: usize = 20;
const ATTENTION_CAP: usize = 10;

/// Root contributions in every requested Conversation, oldest first within each Conversation.
/// `json_each` drives `idx_entry_link_to`, so the cost is the requested Conversations' links,
/// never unrelated history, and statement count is independent of Conversation count.
///
/// The last column is 0 only for a Turn that plainly addresses nobody (lists of parts and of
/// addressees, the latter empty): it has no addressee status, so it is not read again for one.
/// Anything else, a body SQLite can't parse included, is left for the status read to judge.
const CONV_TURNS: &str = "SELECT DISTINCT c.value, e.id, e.recorded_at, e.seq,     CASE WHEN NOT json_valid(e.body) THEN 1     WHEN json_type(e.body, '$.parts') IS 'array'     AND json_type(e.body, '$.addressed_to') IS 'array'     AND json_array_length(e.body, '$.addressed_to') = 0 THEN 0 ELSE 1 END     FROM json_each(?1) c JOIN entry l INDEXED BY idx_entry_link_to       ON l.link_to = c.value AND l.link_relation = 'in-conversation'     JOIN entry e ON e.id = l.link_from     WHERE +e.family = 'entry' AND +e.def_name = 'contribution' AND e.link_relation IS NULL     ORDER BY e.recorded_at, e.seq";

/// How many take part in each requested Conversation: all the orientation needs of the list
/// surface's Conversation facts, so their other history is not read here.
const CONV_PEOPLE: &str = "SELECT l.link_to, COUNT(DISTINCT l.link_from)     FROM json_each(?1) c JOIN entry l INDEXED BY idx_entry_link_to       ON l.link_to = c.value AND l.link_relation = 'participates-in'     GROUP BY l.link_to";

/// Statements added to the door-wide plan guard.
pub const STATEMENTS: &[&str] = &[CONV_TURNS, CONV_PEOPLE];

/// Slice `items[-recent:]` with exact Python negative/zero/positive semantics.
pub(crate) fn py_tail<T>(items: &[T], recent: i64) -> &[T] {
    let len = items.len();
    if recent > 0 {
        let take = usize::try_from(recent).unwrap_or(len).min(len);
        &items[len - take..]
    } else if recent == 0 {
        items
    } else {
        let skip = usize::try_from(-recent).unwrap_or(len).min(len);
        &items[skip..]
    }
}

/// `Brain.orientation` rendered by `Brain.render`, plus how many conversations were listed
/// (`len(bo['conversations'])`) for the `withheld` line.
pub(crate) fn render_brain_orientation(
    scope: &mut dyn ReadScope,
    corpus_id: &str,
    participant: Option<&str>,
    recent: i64,
    overlay: &Overlay,
) -> Result<(String, usize), OpError> {
    let gone = deleted(scope)?;
    let mut roots = read_conversations(scope, ALL_CONVERSATIONS, &[])?;
    roots.retain(|(id, _)| !gone.contains(id));

    let conv_ids: Vec<Id> = roots.iter().map(|(id, _)| Id(id.clone())).collect();
    let conv_list = mentis_rules::id_list(roots.iter().map(|(id, _)| id.as_str()));
    let now_convs = if conv_ids.is_empty() {
        HashMap::new()
    } else {
        mentis_rules::now_reads(scope, &conv_ids)?
    };
    let mut people: HashMap<String, i64> = HashMap::new();
    if !roots.is_empty() {
        scope.query(CONV_PEOPLE, &[Param::Text(&conv_list)], &mut |row| {
            people.insert(
                reads::text(row, 0)?.unwrap_or_default(),
                row.value(1)?.integer().unwrap_or_default(),
            );
            Ok(Flow::Continue)
        })?;
    }
    let topics = if roots.is_empty() {
        HashMap::new()
    } else {
        conversation_topics(scope, &conv_list)?
    };

    // Python asks these per Conversation. Read the same rows in sets so Brain-scope composition's
    // statement count is fixed rather than growing until the read scope refuses a large Brain.
    let mut turns_by_conversation: HashMap<String, Vec<(String, Option<f64>)>> = HashMap::new();
    let mut maybe_addressed: HashSet<String> = HashSet::new();
    if !roots.is_empty() {
        scope.query(CONV_TURNS, &[Param::Text(&conv_list)], &mut |row| {
            let conversation = reads::text(row, 0)?.unwrap_or_default();
            let id = reads::text(row, 1)?.unwrap_or_default();
            let at = match row.value(2)? {
                Value::Real(v) => Some(v),
                Value::Integer(v) => Some(v as f64),
                _ => None,
            };
            if row.value(4)?.integer() != Some(0) {
                maybe_addressed.insert(id.clone());
            }
            turns_by_conversation
                .entry(conversation)
                .or_default()
                .push((id, at));
            Ok(Flow::Continue)
        })?;
    }
    let addressed_ids: Vec<String> = turns_by_conversation
        .values()
        .flat_map(|turns| turns.iter().map(|(id, _)| id))
        .filter(|id| maybe_addressed.contains(*id))
        .cloned()
        .collect();
    let mut statuses =
        crate::conversation_secondary::original_addressee_status(scope, &addressed_ids)?;
    let recent_ids: Vec<Id> = turns_by_conversation
        .values()
        .flat_map(|turns| py_tail(turns, recent).iter().map(|(id, _)| Id(id.clone())))
        .collect();
    let recent_now = if recent_ids.is_empty() {
        HashMap::new()
    } else {
        mentis_rules::now_reads(scope, &recent_ids)?
    };

    struct ConvRow {
        id: String,
        name: String,
        participants: usize,
        contributions: usize,
        topics: usize,
        last_activity: Option<f64>,
        awaiting_response: usize,
        recent_media: Vec<String>,
    }

    let mut conv_rows: Vec<ConvRow> = Vec::with_capacity(roots.len());
    let mut found: Vec<Py> = Vec::new();

    for (cid, _) in &roots {
        let reading = now_convs
            .get(&Id(cid.clone()))
            .filter(|r| !r.python_says)
            .ok_or_else(|| not_owned("a Conversation Python has to present"))?;
        let body = loads(&reading.body_json)
            .map(|body| crate::erased_shape(Some("conversation"), &reading.body_json, body))
            .ok_or_else(|| not_owned("a Conversation body Python has to read"))?;
        let name = body
            .get("name")
            .and_then(Py::as_str)
            .ok_or_else(|| not_owned("a Conversation with no text name"))?
            .to_owned();

        let turns = turns_by_conversation.remove(cid).unwrap_or_default();
        let turn_ids: Vec<String> = turns.iter().map(|(id, _)| id.clone()).collect();
        let [awaiting, failures] =
            conversation_live::response_rows_from_status(cid, &turn_ids, &mut statuses);
        let awaiting_count = awaiting.len();
        found.extend(awaiting);
        found.extend(failures);

        let tail = py_tail(&turns, recent);
        let mut media: BTreeSet<String> = BTreeSet::new();
        for (tid, _) in tail {
            let r = recent_now
                .get(&Id(tid.clone()))
                .filter(|r| !r.python_says)
                .ok_or_else(|| not_owned("a Turn Python has to present"))?;
            let tbody = loads(&r.body_json)
                .map(|body| crate::erased_shape(Some("contribution"), &r.body_json, body))
                .ok_or_else(|| not_owned("a Turn body Python has to read"))?;
            let Some(parts) = tbody.get("parts").and_then(Py::as_list) else {
                return Err(not_owned("a Turn without parts list"));
            };
            for part in parts {
                if !part.is_dict() {
                    return Err(not_owned("a Turn part that is not an object"));
                }
                let ptype = part.get("type");
                if ptype.and_then(Py::as_str) == Some("text") {
                    continue;
                }
                let label = match ptype {
                    Some(Py::Str(s)) if !s.is_empty() => s.clone(),
                    None | Some(Py::None) | Some(Py::Str(_)) => "untyped".to_owned(),
                    Some(v) if !v.truthy() => "untyped".to_owned(),
                    Some(_) => return Err(not_owned("a Turn part type that is not text")),
                };
                media.insert(label);
            }
        }

        let last_activity = turns.last().and_then(|(_, at)| *at);
        conv_rows.push(ConvRow {
            id: cid.clone(),
            name,
            participants: usize::try_from(people.get(cid).copied().unwrap_or(0)).unwrap_or(0),
            contributions: turns.len(),
            topics: topics.get(cid).map_or(0, Vec::len),
            last_activity,
            awaiting_response: awaiting_count,
            recent_media: media.into_iter().collect(),
        });
    }

    // Participants and how many conversations each participates in.
    let parts = participants_now(scope)?;
    let part_ids: Vec<&str> = parts.iter().map(|(id, _)| id.as_str()).collect();
    let mut part_convs: HashMap<String, HashSet<String>> = HashMap::new();
    if !part_ids.is_empty() {
        let list = mentis_rules::id_list(part_ids.iter().copied());
        scope.query(
            PARTICIPANT_CONVERSATIONS,
            &[Param::Text(&list)],
            &mut |row| {
                let who = reads::text(row, 0)?.unwrap_or_default();
                let conv = reads::text(row, 1)?.unwrap_or_default();
                part_convs.entry(who).or_default().insert(conv);
                Ok(Flow::Continue)
            },
        )?;
    }
    let mut part_rows: Vec<(String, usize)> = Vec::with_capacity(parts.len());
    for (pid, body) in &parts {
        let alias = body
            .get("alias")
            .and_then(Py::as_str)
            .ok_or_else(|| not_owned("a Participant with no text alias"))?
            .to_owned();
        let count = part_convs.get(pid).map_or(0, HashSet::len);
        part_rows.push((alias, count));
    }

    // Active executions from the live overlay.
    let token = read_token(scope);
    let active = overlay.active_executions(&token)?;
    let active_part_ids: Vec<Id> = active.iter().map(|ex| Id(ex.participant.clone())).collect();
    let active_aliases = if active_part_ids.is_empty() {
        HashMap::new()
    } else {
        lists::aliases_of(scope, &active_part_ids)?
    };

    // Participant filter on attention items (`or found` fallback).
    if let Some(p) = participant {
        let filtered: Vec<Py> = found
            .iter()
            .filter(|a| a.get("participant").and_then(Py::as_str) == Some(p))
            .cloned()
            .collect();
        if !filtered.is_empty() {
            found = filtered;
        }
    }

    // Stable sort by recency descending (`-(last_activity or 0)`) and by alias ascending.
    conv_rows.sort_by(|a, b| {
        let ka = -(a.last_activity.unwrap_or(0.0));
        let kb = -(b.last_activity.unwrap_or(0.0));
        ka.total_cmp(&kb)
    });
    part_rows.sort_by(|a, b| a.0.cmp(&b.0));

    let conversations_total = conv_rows.len();
    let shown_convs = &conv_rows[..conversations_total.min(CONVERSATIONS_CAP)];
    let conversations_omitted = conversations_total.saturating_sub(CONVERSATIONS_CAP);

    let participants_total = part_rows.len();
    let shown_parts = &part_rows[..participants_total.min(PARTICIPANTS_CAP)];
    let participants_omitted = participants_total.saturating_sub(PARTICIPANTS_CAP);

    let attention_total = found.len();
    let shown_attention = &found[..attention_total.min(ATTENTION_CAP)];
    let attention_omitted = attention_total.saturating_sub(ATTENTION_CAP);

    // `Brain.render(orientation)`.
    let mut lines = Vec::new();
    lines.push(format!("Brain: corpus {corpus_id}"));
    lines.push(format!(
        "{} conversations, {} durable participants, {} live executions",
        shown_convs.len(),
        shown_parts.len(),
        active.len()
    ));
    for c in shown_convs {
        let mut bits = vec![
            format!("{} contributions", c.contributions),
            format!("{} participants", c.participants),
        ];
        if c.topics > 0 {
            bits.push(format!("{} topics", c.topics));
        }
        if c.awaiting_response > 0 {
            bits.push(format!("{} awaiting response", c.awaiting_response));
        }
        if !c.recent_media.is_empty() {
            bits.push(format!("recent {}", c.recent_media.join("/")));
        }
        lines.push(format!("  [{}] {} - {}", c.id, c.name, bits.join(", ")));
    }
    for (alias, count) in shown_parts {
        lines.push(format!("  {alias}: in {count} conversation(s)"));
    }
    for ex in active {
        let alias = active_aliases
            .get(&ex.participant)
            .map(String::as_str)
            .unwrap_or(ex.participant.as_str());
        let runtime = ex.runtime.as_deref().unwrap_or("None");
        let where_text = ex.conversation.as_deref().unwrap_or("brain scope");
        lines.push(format!("  RUNNING {alias} on {runtime} at {where_text}"));
    }
    for a in shown_attention {
        let what = a.get("what").and_then(Py::as_str).unwrap_or_default();
        let detail = a.get("detail").and_then(Py::as_str).unwrap_or_default();
        lines.push(format!("  ATTENTION {what}: {detail}"));
    }
    if attention_omitted > 0 {
        lines.push(format!(
            "  ...and {attention_omitted} further items wanting attention, of {attention_total} in total"
        ));
    }
    if conversations_omitted > 0 {
        lines.push(format!(
            "  ...and {conversations_omitted} further conversations not listed, of {conversations_total} in total"
        ));
    }
    if participants_omitted > 0 {
        lines.push(format!(
            "  ...and {participants_omitted} further participants not listed, of {participants_total} in total"
        ));
    }
    lines.push(
        "Counts and names only; ask for a conversation's own orientation to see what was said there."
            .to_owned(),
    );
    Ok((lines.join("\n"), shown_convs.len()))
}
