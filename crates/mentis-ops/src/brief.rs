//! The durable, shared half of a worker `brief`.
//!
//! Python composes this foundation from the record and then adds `outstanding_work` from its kept
//! `CurrentWork` model. Rust owns the bounded ordinary record-complete subset and forwards richer
//! live work whole; it never substitutes an empty list. Every read below is keyed by the named
//! Conversation (or by the small vocabulary catalogue); unrelated Turns are never walked.

use std::collections::{BTreeMap, HashMap, HashSet};

use mentis_record::{Flow, Id, Param, ReadClass, ReadScope, RecordReader};
use mentis_rules::standing_many;
use sha2::{Digest, Sha256};

use crate::owner_decisions::{OwnerDecisions, OwnerDecisionsArgs};
use crate::pyjson::{Py, dict, loads};
use crate::vocabulary::{Ground, Vocabulary};
use crate::window::reads::{self, text};
use crate::working_views::RecordedWork;
use crate::{OpError, ReadOp, ReadRequest, python};

const CONVERSATION: &str = "SELECT body FROM entry WHERE id = ?1 AND family = 'entry' \
     AND def_name = 'conversation' AND link_relation IS NULL LIMIT 1";
const WHOLE_BRAIN: &str = "SELECT id FROM entry WHERE +family = 'entry' \
     AND def_name = 'whole-brain' AND link_relation IS NULL ORDER BY seq";
const PARTICIPANTS: &str = "SELECT id,link_from FROM entry WHERE link_relation = 'participates-in' \
     AND link_to = ?1 ORDER BY seq LIMIT 65";
const PARTICIPANT_BODIES: &str = "SELECT id,body FROM entry WHERE +family = 'entry' \
     AND link_relation IS NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const PARTICIPANT_EXECUTIONS: &str = "SELECT actor,detail FROM operational WHERE conversation = ?1 \
     AND act = 'execution-started' AND actor IN (SELECT value FROM json_each(?2)) ORDER BY seq";
const PLACEMENTS: &str = "SELECT id,link_from,link_to,body,recorded_at FROM entry \
     WHERE link_relation = 'scoped-to' AND link_to IN (SELECT value FROM json_each(?1)) \
     ORDER BY seq LIMIT 65";
/// Every Participant once: a renamed one's later versions are that Participant's alias.
const PARTICIPANT_COUNT: &str = "SELECT COUNT(*) FROM entry e WHERE e.def_name = 'participant' \
     AND +e.family = 'entry' AND e.link_relation IS NULL AND NOT EXISTS (SELECT 1 FROM entry v \
     WHERE v.link_from = e.id AND v.link_relation = (SELECT def_name FROM entry \
     WHERE family = 'definition' AND json_extract(body, '$.substrate_role') = 'supersedes' \
     ORDER BY seq LIMIT 1))";
const BRAIN_PLACEMENTS: &str = "SELECT id,link_from,link_to FROM entry \
     WHERE link_relation = 'scoped-to' AND link_to IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const PLACED_ENTRIES: &str = "SELECT id,def_name,body FROM entry WHERE +family = 'entry' \
     AND link_relation IS NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const MATERIAL: &str = "SELECT id,def_name,body,recorded_at FROM entry WHERE +family = 'entry' \
     AND link_relation IS NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY recorded_at,seq";
const RECENT: &str = "SELECT e.id,e.body FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_relation = 'in-conversation' AND l.link_to = ?1 AND e.family = 'entry' \
       AND e.def_name = 'contribution' AND e.link_relation IS NULL \
       AND NOT EXISTS (SELECT 1 FROM entry s WHERE s.link_to = l.id AND s.link_relation = \
         (SELECT body FROM entry WHERE def_name = 'superseding-relation' LIMIT 1)) \
     ORDER BY e.recorded_at DESC,e.seq DESC LIMIT 5";
const CONTRIBUTIONS: &str = "SELECT COUNT(*) FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_relation = 'in-conversation' AND l.link_to = ?1 \
       AND e.family = 'entry' AND e.def_name = 'contribution' AND e.link_relation IS NULL";
const GOVERNING_EVIDENCE: &str = "SELECT 1 FROM entry WHERE \
     (link_from IN (SELECT value FROM json_each(?1)) \
       AND link_relation IN ('derived-from','extracted-from','outcome-of','in-context')) \
     OR (link_to IN (SELECT value FROM json_each(?1)) \
       AND (link_relation IN ('outcome-of','disputes') OR \
         (link_relation = 'supports' AND NOT COALESCE(json_extract(body,'$.sets_aside'),0)))) \
     LIMIT 1";
const WORK_TURNS: &str = "SELECT id,body FROM entry WHERE +family='entry' \
     AND +def_name='contribution' AND link_relation IS NULL \
     AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const WORK_TURN_CHANGES: &str = "SELECT link_to,link_relation FROM entry \
     WHERE link_to IN (SELECT value FROM json_each(?1)) \
       AND link_relation IN ('supersedes','deletes') ORDER BY seq LIMIT 1";
const OWNER_REPLY_TURNS: &str = "SELECT id,attributed_to FROM entry \
     WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const OWNER_REPLY_REQUESTS: &str = "SELECT id,turn,at,detail FROM operational \
     WHERE turn IN (SELECT value FROM json_each(?1)) AND actor=?2 \
       AND act='expectation-recorded' ORDER BY seq";

/// The statements specific to this projection. The shared standing, alias, vocabulary and decision
/// readers register their own statements with the door-wide plan guard.
pub const STATEMENTS: &[&str] = &[
    CONVERSATION,
    WHOLE_BRAIN,
    PARTICIPANTS,
    PARTICIPANT_BODIES,
    PARTICIPANT_EXECUTIONS,
    PLACEMENTS,
    MATERIAL,
    RECENT,
    CONTRIBUTIONS,
    GOVERNING_EVIDENCE,
    WORK_TURNS,
    WORK_TURN_CHANGES,
    OWNER_REPLY_TURNS,
    OWNER_REPLY_REQUESTS,
];

fn stored_ids(values: &[crate::stored::Stored]) -> Result<Vec<String>, OpError> {
    values
        .iter()
        .map(|value| {
            value.string()?.ok_or_else(|| OpError::NotOwned {
                why: "brief CurrentWork reply is not an id".into(),
            })
        })
        .collect()
}

/// `threads.owner_replied_later` for ordinary, undelegated work. Each round is bounded to 64
/// requests and the same twelve rounds as Python; every read is by named Turn/request ids.
fn owner_replied_later(
    scope: &mut dyn ReadScope,
    answers: Vec<String>,
    owner: &str,
) -> Result<Option<String>, OpError> {
    let mut answer_frontier = answers;
    let mut seen = HashSet::new();
    let mut latest: Option<(f64, String, String)> = None;
    for _ in 0..12 {
        if answer_frontier.is_empty() {
            break;
        }
        if answer_frontier.len() > 64 {
            return Err(OpError::NotOwned {
                why: "brief CurrentWork has too many continuation answers".into(),
            });
        }
        let answers: Vec<&str> = answer_frontier.iter().map(String::as_str).collect();
        let reply_links = reads::links_to(scope, reads::REPLIES_TO, &answers)?;
        let reply_ids: Vec<&str> = reply_links.iter().map(|link| link.from.as_str()).collect();
        if reply_ids.is_empty() {
            break;
        }
        let reply_list = mentis_rules::id_list(reply_ids.iter().copied());
        let mut owner_turns = HashSet::new();
        scope.query(OWNER_REPLY_TURNS, &[Param::Text(&reply_list)], &mut |row| {
            let id = text(row, 0)?.unwrap_or_default();
            if text(row, 1)?.as_deref() == Some(owner) {
                owner_turns.insert(id);
            }
            Ok(Flow::Continue)
        })?;
        if owner_turns.is_empty() {
            break;
        }
        let turns: Vec<&str> = owner_turns.iter().map(String::as_str).collect();
        let turn_list = mentis_rules::id_list(turns.iter().copied());
        let mut found = Vec::new();
        scope.query(
            OWNER_REPLY_REQUESTS,
            &[Param::Text(&turn_list), Param::Text(owner)],
            &mut |row| {
                let id = text(row, 0)?.unwrap_or_default();
                let turn = text(row, 1)?.unwrap_or_default();
                let at = match row.value(2)? {
                    mentis_record::Value::Real(at) => at,
                    mentis_record::Value::Integer(at) => at as f64,
                    _ => 0.0,
                };
                let detail = text(row, 3)?.unwrap_or_default();
                let ordinary = serde_json::from_str::<serde_json::Value>(&detail)
                    .ok()
                    .and_then(|value| value.as_object().cloned())
                    .is_some_and(|detail| {
                        detail
                            .get("expects")
                            .is_none_or(|value| value.as_str() == Some("result"))
                            && !detail.contains_key("form")
                    });
                if ordinary && seen.insert(id.clone()) {
                    found.push((at, turn, id));
                }
                Ok(Flow::Continue)
            },
        )?;
        if found.is_empty() {
            break;
        }
        for (at, turn, request) in &found {
            if latest.as_ref().is_none_or(|held| *at >= held.0) {
                latest = Some((*at, turn.clone(), request.clone()));
            }
        }
        let requests: Vec<String> = found.into_iter().map(|(_, _, request)| request).collect();
        if requests.len() > 64 {
            return Err(OpError::NotOwned {
                why: "brief CurrentWork has too many continuation requests".into(),
            });
        }
        let states = crate::expectation_states::states(scope, &requests)?;
        if states.len() != requests.len() {
            return Err(OpError::NotOwned {
                why: "brief CurrentWork continuation moved while read".into(),
            });
        }
        answer_frontier = states
            .iter()
            .map(|state| stored_ids(&state.replies_from_expected))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect();
    }
    Ok(latest.map(|(_, turn, request)| format!("owner replied: {turn} → {request}")))
}

/// The ordinary, record-complete subset of CurrentWork used by a compact brief.
///
/// Rich work remains one whole-answer forward. This owns only root result expectations with a
/// plain, unedited text Turn and no form, withdrawal or other live-only shape. Pending, replied,
/// failed and explicitly met rows are record-complete; replied work also follows ordinary owner
/// continuations. Unstarted direct delegated children are rolled into their parent, including an
/// owner obligation carried by that child. Reads are batched over at most 64 candidates already
/// selected by the kept Conversation view, so unrelated history cannot affect their cost. Durable
/// open runs still forward because live observation changes their CurrentWork group and order.
pub fn ordinary_outstanding(
    scope: &mut dyn ReadScope,
    recorded: &[RecordedWork],
) -> Result<Vec<Py>, OpError> {
    if recorded.len() > 64 {
        return Err(OpError::NotOwned {
            why: "brief has more than 64 recorded work candidates".into(),
        });
    }
    if recorded.is_empty() {
        return Ok(Vec::new());
    }
    let ordinary = recorded.iter().all(|work| {
        work.turn.as_deref().is_some_and(|turn| !turn.is_empty())
            && work.detail.as_deref().is_some_and(|detail| {
                serde_json::from_str::<serde_json::Value>(detail)
                    .ok()
                    .and_then(|value| value.as_object().cloned())
                    .is_some_and(|detail| {
                        detail.get("expects").and_then(|value| value.as_str()) == Some("result")
                            && !detail.contains_key("form")
                            && !detail.contains_key("proposed_work")
                    })
            })
    });
    if !ordinary {
        return Err(OpError::NotOwned {
            why: "brief CurrentWork has a non-ordinary request".into(),
        });
    }

    let ids: Vec<String> = recorded.iter().map(|work| work.id.clone()).collect();
    let states = crate::expectation_states::states(scope, &ids)?;
    if states.len() != recorded.len() {
        return Err(OpError::NotOwned {
            why: "brief CurrentWork candidates moved while read".into(),
        });
    }
    let owner = crate::window::classify::owner_of(scope)?.ok_or_else(|| OpError::NotOwned {
        why: "brief CurrentWork record names no owner".into(),
    })?;

    let recorded_by_id: HashMap<&str, &RecordedWork> = recorded
        .iter()
        .map(|work| (work.id.as_str(), work))
        .collect();
    let mut delegated_children = HashMap::new();
    for state in &states {
        for delegation in &state.delegations {
            let child = delegation
                .expectation
                .string()?
                .ok_or_else(|| OpError::NotOwned {
                    why: "brief CurrentWork delegation does not name a child request".into(),
                })?;
            let child_work =
                recorded_by_id
                    .get(child.as_str())
                    .ok_or_else(|| OpError::NotOwned {
                        why: "brief CurrentWork delegation leaves the Conversation view".into(),
                    })?;
            if child_work.caused_by.as_deref() != Some(state.expectation.as_str())
                || delegated_children
                    .insert(child.clone(), state.expectation.clone())
                    .is_some()
            {
                return Err(OpError::NotOwned {
                    why: "brief CurrentWork has a non-ordinary delegation tree".into(),
                });
            }
        }
    }
    for work in recorded {
        match work.caused_by.as_deref() {
            None => {}
            Some(parent)
                if delegated_children
                    .get(work.id.as_str())
                    .is_some_and(|held| held == parent) => {}
            Some(_) => {
                return Err(OpError::NotOwned {
                    why: "brief CurrentWork has a non-ordinary child request".into(),
                });
            }
        }
    }

    for state in &states {
        let is_child = delegated_children.contains_key(state.expectation.as_str());
        if state.form.is_some()
            || state.input.is_some()
            || state.withdrawn.is_some()
            || state.lapsed.is_some()
            || (state.response_present
                && state.satisfied_by.is_empty()
                && state.replies_from_expected.is_empty())
            || !state.durable_open.is_empty()
            || (is_child
                && (!state.delegations.is_empty()
                    || state.response_present
                    || !state.failures.is_empty()))
        {
            return Err(OpError::NotOwned {
                why: "brief CurrentWork has live or rich state".into(),
            });
        }
    }

    let turns: Vec<&str> = recorded
        .iter()
        .filter_map(|work| work.turn.as_deref())
        .collect();
    let asked = mentis_rules::id_list(turns.iter().copied());
    let reply_links = reads::links_to(scope, reads::REPLIES_TO, &turns)?;
    let mut reply_times = HashMap::new();
    for link in &reply_links {
        reply_times.insert(link.from.as_str(), reads::as_f64(&link.recorded_at));
    }
    let mut changed = false;
    scope.query(WORK_TURN_CHANGES, &[Param::Text(&asked)], &mut |_row| {
        changed = true;
        Ok(Flow::Stop)
    })?;
    if changed {
        return Err(OpError::NotOwned {
            why: "brief CurrentWork has an edited or deleted Turn".into(),
        });
    }
    let mut bodies = HashMap::new();
    scope.query(WORK_TURNS, &[Param::Text(&asked)], &mut |row| {
        let id = text(row, 0)?.unwrap_or_default();
        let body = text(row, 1)?.unwrap_or_default();
        bodies.insert(id, body);
        Ok(Flow::Continue)
    })?;

    let by_id: HashMap<&str, &crate::expectation_states::ExpectationState> = states
        .iter()
        .map(|state| (state.expectation.as_str(), state))
        .collect();
    let mut out = Vec::new();
    for work in recorded {
        if delegated_children.contains_key(work.id.as_str()) {
            continue;
        }
        let state = by_id
            .get(work.id.as_str())
            .ok_or_else(|| OpError::NotOwned {
                why: "brief CurrentWork candidate disappeared".into(),
            })?;
        if !state.satisfied_by.is_empty() {
            continue;
        }
        let turn = work.turn.as_deref().unwrap_or_default();
        let body = loads(bodies.get(turn).ok_or_else(|| OpError::NotOwned {
            why: "brief CurrentWork Turn is unavailable".into(),
        })?)
        .ok_or_else(|| OpError::NotOwned {
            why: "brief CurrentWork Turn body is not JSON".into(),
        })?;
        let parts = match body.get("parts") {
            Some(Py::List(parts)) => parts,
            _ => {
                return Err(OpError::NotOwned {
                    why: "brief CurrentWork Turn has no plain parts".into(),
                });
            }
        };
        let mut words = String::new();
        for part in parts {
            if part.get("type").and_then(Py::as_str) != Some("text") {
                return Err(OpError::NotOwned {
                    why: "brief CurrentWork Turn has rich parts".into(),
                });
            }
            words.push_str(part.get("text").and_then(Py::as_str).unwrap_or(""));
        }
        let title = python::first_line(&words, 120);
        // Markdown cleanup and leading-mention removal stay with Python until their exact renderer
        // is shared. Plain titles are already byte-identical.
        if title.is_empty()
            || title.starts_with('@')
            || title
                .chars()
                .any(|c| matches!(c, '#' | '*' | '_' | '`' | '[' | ']' | '~'))
        {
            return Err(OpError::NotOwned {
                why: "brief CurrentWork title needs Python rendering".into(),
            });
        }
        let child_needs_owner = delegated_children.iter().any(|(child, parent)| {
            parent == &work.id
                && by_id.get(child.as_str()).is_some_and(|child| {
                    child.expected_of.as_deref() == Some(owner.as_str()) && !child.response_present
                })
        });
        let needs_owner = (state.expected_of.as_deref() == Some(owner.as_str())
            && !state.response_present)
            || child_needs_owner;
        let group = usize::from(!needs_owner);
        let replies = stored_ids(&state.replies_from_expected)?;
        let at = replies
            .iter()
            .filter_map(|reply| reply_times.get(reply.as_str()))
            .fold(work.at, |held, at| held.max(*at))
            .max(state.latest_activity.as_ref().map_or(work.at, |act| act.at));
        let later = owner_replied_later(scope, replies, &owner)?;
        let mut row = dict([("id", Py::str(&work.id)), ("title", Py::str(&title))]);
        if let Some(later) = later {
            row.set("owner_replied", Py::str(&later));
        }
        out.push((group, at, work.seq, row));
    }
    out.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    Ok(out.into_iter().map(|(_, _, _, row)| row).collect())
}

#[derive(Clone)]
struct Material {
    id: String,
    kind: String,
    body: Py,
    recorded_at: f64,
}

fn body_string(body: &Py, field: &str) -> Result<Option<String>, OpError> {
    match body.get(field) {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(value)) => Ok(Some(value.clone())),
        _ => Err(OpError::NotOwned {
            why: format!("brief foundation has a non-text {field}"),
        }),
    }
}

fn participants(scope: &mut dyn ReadScope, conversation: &str) -> Result<Vec<Py>, OpError> {
    let mut links = Vec::new();
    scope.query(PARTICIPANTS, &[Param::Text(conversation)], &mut |row| {
        links.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    if links.len() == 65 {
        return Err(OpError::NotOwned {
            why: "brief has more than 64 participant placements".into(),
        });
    }
    let link_ids: Vec<Id> = links.iter().map(|(id, _)| Id(id.clone())).collect();
    let standing = standing_many(scope, &link_ids, None)?;
    let mut ids: Vec<String> = links
        .into_iter()
        .filter(|(link, _)| {
            standing
                .get(&Id(link.clone()))
                .is_none_or(|state| state.superseded_by.is_empty())
        })
        .map(|(_, participant)| participant)
        .collect();
    ids.sort();
    ids.dedup();
    let aliases = crate::views::aliases(scope, &ids)?;
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    let mut declared = HashMap::new();
    if !ids.is_empty() {
        let mut bodies = Vec::new();
        scope.query(PARTICIPANT_BODIES, &[Param::Text(&list)], &mut |row| {
            bodies.push((
                text(row, 0)?.unwrap_or_default(),
                text(row, 1)?.unwrap_or_default(),
            ));
            Ok(Flow::Continue)
        })?;
        for (id, body) in bodies {
            let body = loads(&body).ok_or_else(|| OpError::NotOwned {
                why: "participant body is not JSON".into(),
            })?;
            declared.insert(id, body_string(&body, "persona")?);
        }
    }
    let mut executed: HashMap<String, Option<String>> = HashMap::new();
    if !ids.is_empty() {
        let mut executions = Vec::new();
        scope.query(
            PARTICIPANT_EXECUTIONS,
            &[Param::Text(conversation), Param::Text(&list)],
            &mut |row| {
                executions.push((
                    text(row, 0)?.unwrap_or_default(),
                    text(row, 1)?.unwrap_or_default(),
                ));
                Ok(Flow::Continue)
            },
        )?;
        for (actor, detail) in executions {
            let detail = loads(&detail).ok_or_else(|| OpError::NotOwned {
                why: "execution detail is not JSON".into(),
            })?;
            executed.insert(actor, body_string(&detail, "persona")?);
        }
    }
    Ok(ids
        .into_iter()
        .map(|id| {
            let persona = declared
                .get(&id)
                .cloned()
                .flatten()
                .or_else(|| executed.get(&id).cloned().flatten());
            dict([
                ("id", Py::str(&id)),
                (
                    "alias",
                    Py::str(aliases.get(&id).map_or(id.as_str(), String::as_str)),
                ),
                ("persona", Py::opt_str(persona.as_deref())),
            ])
        })
        .collect())
}

fn decisions(scope: &mut dyn ReadScope, conversation: &str) -> Result<Vec<Py>, OpError> {
    let request = ReadRequest {
        args: OwnerDecisionsArgs {
            conversation: conversation.to_owned(),
        },
        cursor: None,
        limit: Some(5),
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(5),
    };
    let page = OwnerDecisions
        .read(scope, &request)?
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| OpError::NotOwned {
            why: "brief owner decisions moved while read".into(),
        })?;
    Ok(page
        .open
        .into_iter()
        .map(|row| {
            dict([
                ("id", Py::str(&row.expectation)),
                ("title", Py::str(&row.question)),
            ])
        })
        .collect())
}

fn governance(
    scope: &mut dyn ReadScope,
    conversation: &str,
) -> Result<(Vec<Py>, Vec<Py>, Vec<Py>), OpError> {
    let mut whole = Vec::new();
    scope.query(WHOLE_BRAIN, &[], &mut |row| {
        whole.push(text(row, 0)?.unwrap_or_default());
        Ok(Flow::Continue)
    })?;
    let mut targets = vec![conversation.to_owned()];
    targets.extend(whole.iter().cloned());
    let target_list = mentis_rules::id_list(targets.iter().map(String::as_str));
    let mut raw = Vec::new();
    scope.query(PLACEMENTS, &[Param::Text(&target_list)], &mut |row| {
        let body = text(row, 3)?
            .and_then(|body| loads(&body))
            .unwrap_or_else(|| dict([]));
        raw.push((
            reads::Link {
                id: text(row, 0)?.unwrap_or_default(),
                from: text(row, 1)?.unwrap_or_default(),
                to: text(row, 2)?.unwrap_or_default(),
                attributed_to: None,
                recorded_at: Py::None,
            },
            body,
        ));
        Ok(Flow::Continue)
    })?;
    if raw.len() == 65 {
        return Err(OpError::NotOwned {
            why: "brief has more than 64 governance placements".into(),
        });
    }
    let bodies: HashMap<String, Py> = raw
        .iter()
        .map(|(link, body)| (link.id.clone(), body.clone()))
        .collect();
    let live = reads::in_force(scope, raw.into_iter().map(|(link, _)| link).collect())?;
    let whole: HashSet<String> = whole.into_iter().collect();
    let mut scopes: HashMap<String, (bool, bool)> = HashMap::new();
    let mut delivery: HashMap<(String, &'static str), Option<String>> = HashMap::new();
    for link in live {
        let place = if link.to == conversation {
            "conversation"
        } else if whole.contains(&link.to) {
            "whole-brain"
        } else {
            continue;
        };
        let state = scopes.entry(link.from.clone()).or_default();
        if place == "conversation" {
            state.0 = true;
        } else {
            state.1 = true;
        }
        let declared = bodies
            .get(&link.id)
            .map(|body| body_string(body, "delivery"))
            .transpose()?
            .flatten();
        delivery.insert((link.from, place), declared);
    }
    let ids: Vec<String> = scopes.keys().cloned().collect();
    if ids.is_empty() {
        return Ok((Vec::new(), Vec::new(), Vec::new()));
    }
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    let mut material = BTreeMap::new();
    let mut held = Vec::new();
    scope.query(MATERIAL, &[Param::Text(&list)], &mut |row| {
        held.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
            text(row, 2)?.unwrap_or_default(),
            reads::as_f64(&reads::number(row, 3)?),
        ));
        Ok(Flow::Continue)
    })?;
    for (id, kind, body, recorded_at) in held {
        let item = Material {
            id,
            kind,
            body: loads(&body).ok_or_else(|| OpError::NotOwned {
                why: "material body is not JSON".into(),
            })?,
            recorded_at,
        };
        material.insert((item.recorded_at.to_bits(), item.id.clone()), item);
    }
    let vocabulary = Vocabulary::read(scope)?.kinds()?;
    let named: Vec<Id> = ids.iter().cloned().map(Id).collect();
    let standing = standing_many(scope, &named, None)?;
    let mut governing = Vec::new();
    let mut workflows = Vec::new();
    let mut disciplines = Vec::new();
    for item in material.into_values() {
        let Some(definition) = vocabulary.get(&item.kind) else {
            continue;
        };
        if definition.ground()? != Ground::DirectsWork
            || !standing
                .get(&Id(item.id.clone()))
                .is_some_and(|state| state.stands)
        {
            continue;
        }
        let (here, everywhere) = scopes[&item.id];
        let content = crate::conversation_live::content_of(&item.body, definition)?;
        let about = body_string(&item.body, "about")?.unwrap_or_default();
        let name = body_string(&item.body, "name")?.unwrap_or_default();
        let title = python::first_line(
            [
                content.as_str(),
                about.as_str(),
                name.as_str(),
                item.id.as_str(),
            ]
            .into_iter()
            .find(|value| !value.is_empty())
            .unwrap_or(&item.id),
            160,
        );
        let shown_delivery = delivery
            .get(&(item.id.clone(), "conversation"))
            .cloned()
            .flatten()
            .filter(|value| !value.is_empty())
            .or_else(|| {
                delivery
                    .get(&(item.id.clone(), "whole-brain"))
                    .cloned()
                    .flatten()
                    .filter(|value| !value.is_empty())
            })
            .unwrap_or_else(|| "full".to_owned());
        let mut placed = Vec::new();
        if here {
            placed.push(Py::str("conversation"));
        }
        if everywhere {
            placed.push(Py::str("whole-brain"));
        }
        governing.push(dict([
            ("id", Py::str(&item.id)),
            ("title", Py::str(&title)),
            ("delivery", Py::str(&shown_delivery)),
            ("scope", Py::List(placed)),
        ]));
        let reference = dict([
            ("id", Py::str(&item.id)),
            ("kind", Py::str(&item.kind)),
            ("title", Py::str(&title)),
            ("delivery", Py::str("reference")),
        ]);
        if item.kind == "workflow" {
            workflows.push(reference);
        } else if item.kind == "discipline" {
            disciplines.push(reference);
        }
    }
    Ok((governing, workflows, disciplines))
}

fn recent(scope: &mut dyn ReadScope, conversation: &str) -> Result<Vec<Py>, OpError> {
    let mut held = Vec::new();
    scope.query(RECENT, &[Param::Text(conversation)], &mut |row| {
        held.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    // `contributions` presents each Turn as it now reads: an edited one under its root's id with
    // its current words, a deleted one blanked. The row read here is the root's own, so either
    // is Python's.
    let ids = Py::List(held.iter().map(|(id, _)| Py::str(id)).collect()).dumps();
    let mut changed = false;
    scope.query(WORK_TURN_CHANGES, &[Param::Text(&ids)], &mut |_| {
        changed = true;
        Ok(Flow::Stop)
    })?;
    if changed {
        return Err(OpError::NotOwned {
            why: "a recent Turn was edited or deleted".into(),
        });
    }
    let mut rows = Vec::new();
    for (id, body) in held {
        let body = loads(&body).ok_or_else(|| OpError::NotOwned {
            why: "Turn body is not JSON".into(),
        })?;
        let parts = body
            .get("parts")
            .and_then(Py::as_list)
            .ok_or_else(|| OpError::NotOwned {
                why: "Turn parts are not a list".into(),
            })?;
        let mut words = String::new();
        for part in parts {
            if part.get("type").and_then(Py::as_str) == Some("text") {
                let Some(value) = part.get("text").and_then(Py::as_str) else {
                    return Err(OpError::NotOwned {
                        why: "Turn text is not text".into(),
                    });
                };
                words.push_str(value);
                words.push(' ');
            }
        }
        rows.push(dict([
            ("id", Py::str(&id)),
            ("summary", Py::str(python::first_line(words.trim(), 120))),
        ]));
    }
    rows.reverse();
    Ok(rows)
}

/// `len(all_participants())`.
pub fn participant_count(scope: &mut dyn ReadScope) -> Result<i64, OpError> {
    let mut count = 0;
    scope.query(PARTICIPANT_COUNT, &[], &mut |row| {
        count = row.value(0)?.integer().unwrap_or_default();
        Ok(Flow::Stop)
    })?;
    Ok(count)
}

/// `Surface._applicable_governance()` with no Conversation: standing material placed on the whole
/// Brain whose Kind directs work, each by id and title.
pub fn brain_wide_governance(scope: &mut dyn ReadScope) -> Result<Vec<Py>, OpError> {
    let mut whole = Vec::new();
    scope.query(WHOLE_BRAIN, &[], &mut |row| {
        whole.push(text(row, 0)?.unwrap_or_default());
        Ok(Flow::Continue)
    })?;
    if whole.is_empty() {
        return Ok(Vec::new());
    }
    whole.sort();
    let list = mentis_rules::id_list(whole.iter().map(String::as_str));
    let mut placed = Vec::new();
    scope.query(BRAIN_PLACEMENTS, &[Param::Text(&list)], &mut |row| {
        placed.push(reads::Link {
            id: text(row, 0)?.unwrap_or_default(),
            from: text(row, 1)?.unwrap_or_default(),
            to: text(row, 2)?.unwrap_or_default(),
            attributed_to: None,
            recorded_at: Py::None,
        });
        Ok(Flow::Continue)
    })?;
    let live = reads::in_force(scope, placed)?;
    if live.is_empty() {
        return Ok(Vec::new());
    }
    let list = mentis_rules::id_list(live.iter().map(|link| link.from.as_str()));
    let mut held = Vec::new();
    scope.query(PLACED_ENTRIES, &[Param::Text(&list)], &mut |row| {
        held.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
            text(row, 2)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    let vocabulary = Vocabulary::read(scope)?.kinds()?;
    // Each whole-Brain destination in id order, its material in the record's; one piece once.
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    for destination in &whole {
        let here: HashSet<&str> = live
            .iter()
            .filter(|link| &link.to == destination)
            .map(|link| link.from.as_str())
            .collect();
        for (at, (id, kind, _)) in held.iter().enumerate() {
            let directs = match vocabulary.get(kind) {
                Some(definition) => definition.ground()? == Ground::DirectsWork,
                None => false,
            };
            if directs && here.contains(id.as_str()) && seen.insert(id.as_str()) {
                ordered.push(at);
            }
        }
    }
    let named: Vec<Id> = ordered.iter().map(|at| Id(held[*at].0.clone())).collect();
    let standing = standing_many(scope, &named, None)?;
    let mut rows = Vec::new();
    for at in ordered {
        let (id, kind, body) = &held[at];
        if !standing.get(&Id(id.clone())).is_some_and(|state| state.stands) {
            continue;
        }
        let body = loads(body).ok_or_else(|| OpError::NotOwned {
            why: "material body is not JSON".into(),
        })?;
        let definition = &vocabulary[kind];
        let mut title = formed_title(&body, definition)?;
        if title.is_empty() {
            let content = crate::conversation_live::content_of(&body, definition)?;
            title = python::first_line(&content, 160).to_string();
        }
        if title.is_empty() {
            title = id.clone();
        }
        rows.push(dict([
            ("id", Py::str(id)),
            ("title", Py::str(&title)),
            ("scope", Py::List(vec![Py::str("whole-brain")])),
        ]));
    }
    Ok(rows)
}

/// Compose `orientation.foundation` without its live `outstanding_work` addition.
pub fn durable_foundation(
    record: &dyn RecordReader,
    class: ReadClass,
    conversation: &str,
    access_scope: &str,
) -> Result<Py, OpError> {
    let mut scope = record.read_scope(class)?;
    let mut body = None;
    scope.query(CONVERSATION, &[Param::Text(conversation)], &mut |row| {
        body = text(row, 0)?.and_then(|body| loads(&body));
        Ok(Flow::Stop)
    })?;
    let body = body.ok_or_else(|| OpError::NotFound {
        what: conversation.to_owned(),
    })?;
    let name = body_string(&body, "name")?
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| conversation.to_owned());
    let about = body_string(&body, "about")?.unwrap_or_default();
    let people = participants(&mut *scope, conversation)?;
    let open = decisions(&mut *scope, conversation)?;
    let (governing, workflows, disciplines) = governance(&mut *scope, conversation)?;
    let recent = recent(&mut *scope, conversation)?;
    Ok(dict([
        ("conversation", Py::str(conversation)),
        ("name", Py::str(&name)),
        ("about", Py::str(&about)),
        ("scope", Py::str(access_scope)),
        ("participants", Py::List(people)),
        ("open_owner_decisions", Py::List(open)),
        ("applicable_workflows", Py::List(workflows)),
        ("applicable_disciplines", Py::List(disciplines)),
        ("standing_governance", Py::List(governing)),
        ("recent_context", Py::List(recent)),
    ]))
}

#[derive(Clone)]
struct BriefComponent {
    id: String,
    kind: String,
    scope: String,
    text: String,
    title: String,
    level: String,
    condition: Option<String>,
    why: String,
}

fn formed_title(
    body: &Py,
    definition: &crate::vocabulary::KindDefinition,
) -> Result<String, OpError> {
    if !loads(definition.form.text()).is_some_and(|form| form.truthy()) {
        return Ok(String::new());
    }
    let mut declared = Vec::new();
    for field in definition.fields.items_or_none()? {
        declared.extend(field.string()?);
    }
    Ok(["name", "about"]
        .into_iter()
        .filter(|wanted| declared.iter().any(|field| field == wanted))
        .filter_map(|name| body.get(name).and_then(Py::as_str))
        .map(python::strip)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" — "))
}

fn render_component(component: &BriefComponent) -> String {
    if component.level == "conditional" {
        let lead = if component.title.is_empty() {
            "Applies".to_owned()
        } else {
            format!("{} — applies", component.title)
        };
        return format!(
            "[governs · {} · conditional] {lead} when: {}. Read it in full with \
             resolve(\"{}\") before acting under it. (reference: {})",
            component.kind,
            component.condition.as_deref().unwrap_or_default(),
            component.id,
            component.id
        );
    }
    let tag = format!("[governs · {}]", component.kind);
    let body = if component.title.is_empty() {
        format!("{tag} {}", component.text)
    } else {
        format!("{tag} {}\n{}", component.title, component.text)
    };
    format!("{body}\n(reference: {})", component.id)
}

/// Compose the caller-specific, record-only part of a basic prepared brief.
///
/// This owns the ordinary checked Participant with no named Persona, Workflow, request or work
/// question. Those shapes retain Python's richer composition until their own record readers move.
/// The public brief also still needs the kept CurrentWork attachment before it can use this answer.
pub fn durable_agent(
    record: &dyn RecordReader,
    class: ReadClass,
    conversation: &str,
    participant: &str,
) -> Result<Py, OpError> {
    let mut scope = record.read_scope(class)?;
    let mut whole = Vec::new();
    scope.query(WHOLE_BRAIN, &[], &mut |row| {
        whole.push(text(row, 0)?.unwrap_or_default());
        Ok(Flow::Continue)
    })?;
    let mut targets = vec![conversation.to_owned()];
    targets.extend(whole.iter().cloned());
    let target_list = mentis_rules::id_list(targets.iter().map(String::as_str));
    let mut placed = Vec::new();
    scope.query(PLACEMENTS, &[Param::Text(&target_list)], &mut |row| {
        placed.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
            text(row, 2)?.unwrap_or_default(),
            text(row, 3)?
                .and_then(|body| loads(&body))
                .unwrap_or_else(|| dict([])),
            reads::as_f64(&reads::number(row, 4)?),
        ));
        Ok(Flow::Continue)
    })?;
    if placed.len() == 65 {
        return Err(OpError::NotOwned {
            why: "brief has more than 64 governance placements".into(),
        });
    }
    let link_ids: Vec<Id> = placed.iter().map(|row| Id(row.0.clone())).collect();
    let link_standing = standing_many(&mut *scope, &link_ids, None)?;
    let whole: HashSet<String> = whole.into_iter().collect();
    // Newest live placement at each composed scope decides delivery. `placed` is in append order,
    // so the ordinal is Python's tie breaker after recorded_at.
    let mut by_scope: HashMap<(String, String), (f64, usize, Py)> = HashMap::new();
    for (ordinal, (link, source, target, body, at)) in placed.iter().enumerate() {
        if link_standing
            .get(&Id(link.clone()))
            .is_some_and(|state| !state.superseded_by.is_empty())
        {
            continue;
        }
        let named_scope = if target == conversation {
            format!("conversation:{conversation}")
        } else if whole.contains(target) {
            "whole-brain".to_owned()
        } else {
            continue;
        };
        let key = (source.clone(), named_scope);
        let replace = by_scope
            .get(&key)
            .is_none_or(|(held_at, held_ordinal, _)| (*at, ordinal) > (*held_at, *held_ordinal));
        if replace {
            by_scope.insert(key, (*at, ordinal, body.clone()));
        }
    }
    let mut here: Vec<String> = by_scope
        .keys()
        .filter(|(_, named_scope)| named_scope.starts_with("conversation:"))
        .map(|(source, _)| source.clone())
        .collect();
    here.sort();
    here.dedup();
    let here_set: HashSet<String> = here.iter().cloned().collect();
    let mut everywhere: Vec<String> = by_scope
        .keys()
        .filter(|(_, named_scope)| named_scope == "whole-brain")
        .map(|(source, _)| source.clone())
        .filter(|source| !here_set.contains(source))
        .collect();
    everywhere.sort();
    everywhere.dedup();
    let mut ordered = here;
    ordered.extend(everywhere);
    if ordered.is_empty() {
        return Ok(dict([
            ("for", Py::str(participant)),
            ("persona", Py::None),
            ("workflow", Py::None),
            ("delivered", Py::str("")),
            ("levels", Py::List(Vec::new())),
            ("withheld", Py::List(Vec::new())),
            (
                "task_gravity",
                dict([
                    ("setting", Py::str("ask")),
                    ("label", Py::str("Asks before pursuing side work")),
                    ("generation", Py::int(0)),
                    ("may_pursue_next", Py::Bool(false)),
                ]),
            ),
        ]));
    }
    let list = mentis_rules::id_list(ordered.iter().map(String::as_str));
    let mut raw = Vec::new();
    scope.query(MATERIAL, &[Param::Text(&list)], &mut |row| {
        raw.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
            text(row, 2)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    let materials: HashMap<String, (String, Py)> = raw
        .into_iter()
        .map(|(id, kind, body)| {
            let body = loads(&body).ok_or_else(|| OpError::NotOwned {
                why: "brief governing body is not JSON".into(),
            })?;
            Ok((id, (kind, body)))
        })
        .collect::<Result<_, OpError>>()?;
    let named: Vec<Id> = ordered.iter().cloned().map(Id).collect();
    let standing = standing_many(&mut *scope, &named, None)?;
    let mut has_evidence = false;
    scope.query(GOVERNING_EVIDENCE, &[Param::Text(&list)], &mut |_| {
        has_evidence = true;
        Ok(Flow::Stop)
    })?;
    if has_evidence {
        return Err(OpError::NotOwned {
            why: "brief governing evidence composition has not moved yet".into(),
        });
    }
    let vocabulary = Vocabulary::read(&mut *scope)?.kinds()?;
    let mut components = Vec::new();
    let mut withheld = Vec::new();
    for id in ordered {
        let Some((kind, body)) = materials.get(&id) else {
            return Err(OpError::NotOwned {
                why: "brief governing entry moved while read".into(),
            });
        };
        let Some(definition) = vocabulary.get(kind) else {
            continue;
        };
        if definition.ground()? != Ground::DirectsWork {
            continue;
        }
        let state = standing
            .get(&Id(id.clone()))
            .ok_or_else(|| OpError::NotOwned {
                why: "brief governing standing moved while read".into(),
            })?;
        let scope_name = if here_set.contains(&id) {
            format!("conversation:{conversation}")
        } else {
            "whole-brain".to_owned()
        };
        if !state.stands {
            let mut row = dict([
                ("source_kind", Py::str(kind)),
                ("source_id", Py::str(&id)),
                (
                    "why",
                    Py::str(if state.superseded_by.is_empty() {
                        "not established"
                    } else {
                        "superseded"
                    }),
                ),
            ]);
            if scope_name == "whole-brain" {
                row.set("scope", Py::str("whole-brain"));
                if let Py::Dict(items) = &mut row {
                    let scope = items.pop().unwrap();
                    items.insert(2, scope);
                }
            }
            withheld.push(row);
            continue;
        }
        let placement = by_scope
            .get(&(id.clone(), scope_name.clone()))
            .map(|(_, _, body)| body)
            .ok_or_else(|| OpError::NotOwned {
                why: "brief placement moved while read".into(),
            })?;
        let declared = body_string(placement, "delivery")?;
        let declared_condition =
            match body_string(placement, "when")?.filter(|value| !value.trim().is_empty()) {
                Some(condition) => Some(condition),
                None => body_string(body, "about")?.filter(|value| !value.trim().is_empty()),
            };
        let (level, why) = match declared.as_deref() {
            None => (
                "full",
                "its placement declares no delivery, so it is delivered in full, as before",
            ),
            Some("full") => ("full", "placed with delivery full"),
            Some("reference") => (
                "reference",
                "placed by reference: it stands, and the run is given where to read it rather than the text",
            ),
            Some("conditional") if declared_condition.is_none() => (
                "full",
                "placed conditional, but no condition is recorded to state, so it is delivered in full",
            ),
            Some("conditional")
                if declared_condition
                    .as_ref()
                    .is_some_and(|value| value.chars().count() > 240) =>
            {
                (
                    "full",
                    "its condition is longer than 240 characters and cannot be represented safely in shorthand, so it is delivered in full",
                )
            }
            Some("conditional") => (
                "conditional",
                "placed conditional, and nothing says its condition applies to this work",
            ),
            Some(_) => {
                return Err(OpError::NotOwned {
                    why: "brief placement delivery Python has to interpret".into(),
                });
            }
        };
        components.push(BriefComponent {
            id,
            kind: kind.clone(),
            scope: scope_name,
            text: crate::conversation_live::content_of(body, definition)?,
            title: formed_title(body, definition)?,
            level: level.to_owned(),
            condition: (declared.as_deref() == Some("conditional"))
                .then_some(declared_condition)
                .flatten(),
            why: why.to_owned(),
        });
    }
    let mut contribution_count = 0usize;
    scope.query(CONTRIBUTIONS, &[Param::Text(conversation)], &mut |row| {
        contribution_count = reads::as_f64(&reads::number(row, 0)?) as usize;
        Ok(Flow::Stop)
    })?;
    if contribution_count > 4 {
        withheld.push(dict([
            ("source_kind", Py::str("contribution")),
            ("source_id", Py::None),
            (
                "why",
                Py::str(&format!(
                    "{} earlier contributions not included in compact orientation",
                    contribution_count - 4
                )),
            ),
        ]));
    }
    let mut blocks = Vec::new();
    let mut references = Vec::new();
    for component in &components {
        if component.level == "reference" {
            references.push(if component.title.is_empty() {
                component.id.clone()
            } else {
                format!("{} ({})", component.id, component.title)
            });
        } else {
            blocks.push(render_component(component));
        }
    }
    if !references.is_empty() {
        blocks.push(format!(
            "Also standing, by reference: {}",
            references.join(", ")
        ));
    }
    let levels = components
        .iter()
        .map(|component| {
            dict([
                ("id", Py::str(&component.id)),
                ("kind", Py::str(&component.kind)),
                ("scope", Py::str(&component.scope)),
                ("level", Py::str(&component.level)),
                ("condition", Py::opt_str(component.condition.as_deref())),
                ("why", Py::str(&component.why)),
            ])
        })
        .collect();
    Ok(dict([
        ("for", Py::str(participant)),
        ("persona", Py::None),
        ("workflow", Py::None),
        ("delivered", Py::str(blocks.join("\n\n"))),
        ("levels", Py::List(levels)),
        ("withheld", Py::List(withheld)),
        (
            "task_gravity",
            dict([
                ("setting", Py::str("ask")),
                ("label", Py::str("Asks before pursuing side work")),
                ("generation", Py::int(0)),
                ("may_pursue_next", Py::Bool(false)),
            ]),
        ),
    ]))
}

fn rows<'a>(value: &'a Py, field: &str) -> Result<&'a [Py], OpError> {
    match value.get(field) {
        None | Some(Py::None) => Ok(&[]),
        Some(Py::List(rows)) => Ok(rows),
        _ => Err(OpError::NotOwned {
            why: format!("brief {field} is not a list"),
        }),
    }
}

fn required<'a>(value: &'a Py, field: &str) -> Result<&'a str, OpError> {
    value
        .get(field)
        .and_then(Py::as_str)
        .ok_or_else(|| OpError::NotOwned {
            why: format!("brief {field} is not text"),
        })
}

fn brain_wide(row: &Py) -> Result<bool, OpError> {
    let placed = rows(row, "scope")?;
    Ok(!placed.is_empty()
        && placed
            .iter()
            .all(|scope| scope.as_str().is_some_and(|scope| scope.contains("whole"))))
}

fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Render the three stable-prefix blocks from a durable foundation plus its caller-specific part.
/// The caller-specific composer is still moving; keeping this pure makes its parity independently
/// testable and prevents the eventual live CurrentWork attachment from changing rendering rules.
pub fn blocks(shared: &Py, mine: &Py) -> Result<Vec<Py>, OpError> {
    let mut governance: Vec<&Py> = rows(shared, "standing_governance")?.iter().collect();
    governance.sort_by_key(|row| row.get("id").and_then(Py::as_str).unwrap_or(""));
    let line = |row: &Py| -> Result<String, OpError> {
        Ok(format!(
            "- {} [{}] {}",
            required(row, "id")?,
            row.get("delivery")
                .and_then(Py::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or("full"),
            required(row, "title")?
        ))
    };
    let mut brain = vec!["# Standing on the whole Brain".to_owned()];
    for row in &governance {
        if brain_wide(row)? {
            brain.push(line(row)?);
        }
    }

    let mut conversation = vec![format!("# Conversation: {}", required(shared, "name")?)];
    if let Some(about) = shared
        .get("about")
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty())
    {
        conversation.push(about.to_owned());
    }
    let mut here = Vec::new();
    for row in &governance {
        if !brain_wide(row)? {
            here.push(line(row)?);
        }
    }
    if !here.is_empty() {
        conversation.push("\n## Standing governance here".to_owned());
        conversation.extend(here);
    }
    for (label, field) in [
        (
            "Workflows that apply (by reference)",
            "applicable_workflows",
        ),
        (
            "Disciplines that apply (by reference)",
            "applicable_disciplines",
        ),
    ] {
        let mut applicable: Vec<&Py> = rows(shared, field)?.iter().collect();
        applicable.sort_by_key(|row| row.get("id").and_then(Py::as_str).unwrap_or(""));
        if !applicable.is_empty() {
            conversation.push(format!("\n## {label}"));
            for row in applicable {
                conversation.push(format!(
                    "- {} {}",
                    required(row, "id")?,
                    required(row, "title")?
                ));
            }
        }
    }
    conversation.push("\n## Participants".to_owned());
    let mut participants: Vec<&Py> = rows(shared, "participants")?.iter().collect();
    participants.sort_by_key(|row| row.get("id").and_then(Py::as_str).unwrap_or(""));
    for row in participants {
        let id = required(row, "id")?;
        let alias = row
            .get("alias")
            .and_then(Py::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or(id);
        let persona = row
            .get("persona")
            .and_then(Py::as_str)
            .filter(|value| !value.is_empty());
        conversation.push(match persona {
            Some(persona) => format!("- {alias} (as Persona {persona})"),
            None => format!("- {alias}"),
        });
    }
    if let Some(why) = shared
        .get("outstanding_work_why_not")
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty())
    {
        conversation.push("\n## Outstanding work".to_owned());
        conversation.push(format!("- not available yet: {why}"));
    } else {
        let outstanding = rows(shared, "outstanding_work")?;
        if !outstanding.is_empty() {
            conversation.push("\n## Outstanding work".to_owned());
            let mut shown = 0usize;
            let mut used = 0usize;
            for row in outstanding.iter().take(20) {
                let mut item = format!("- {} {}", required(row, "id")?, required(row, "title")?);
                if row.get("recorded_since").is_some_and(Py::truthy) {
                    item.push_str(" (recorded just now; its state is not read yet)");
                }
                if let Some(replied) = row.get("owner_replied").and_then(Py::as_str) {
                    item.push_str(&format!(
                        " [{replied}: the owner has since replied to a later round of this work]"
                    ));
                }
                if shown > 0 && used + item.chars().count() > 4000 {
                    break;
                }
                used += item.chars().count() + 1;
                shown += 1;
                conversation.push(item);
            }
            if outstanding.len() > shown {
                conversation.push(format!(
                    "- and {} more not shown; work_overview conversation={} lists them",
                    outstanding.len() - shown,
                    required(shared, "conversation")?
                ));
            }
        }
    }
    if let Some(Py::Dict(_)) = shared.get("outstanding_work_standing") {
        let standing = shared.get("outstanding_work_standing").unwrap();
        let mut line = format!(
            "- (as of {}; the record is at {}",
            required(standing, "as_of")?,
            required(standing, "record_at")?
        );
        if let Some(failed) = standing.get("failed").and_then(Py::as_str) {
            line.push_str(&format!("; the last update failed: {failed}"));
        }
        line.push(')');
        conversation.push(line);
    }
    let decisions = rows(shared, "open_owner_decisions")?;
    if !decisions.is_empty() {
        conversation.push("\n## Open owner decisions".to_owned());
        for row in decisions {
            conversation.push(format!(
                "- {} {}",
                required(row, "id")?,
                required(row, "title")?
            ));
        }
    }
    let recent = rows(shared, "recent_context")?;
    if !recent.is_empty() {
        conversation.push("\n## Recent posts".to_owned());
        for row in recent {
            conversation.push(format!(
                "- {} {}",
                required(row, "id")?,
                required(row, "summary")?
            ));
        }
    }

    let gravity = mine.get("task_gravity").unwrap_or(&Py::None);
    let label = gravity.get("label").and_then(Py::as_str).unwrap_or("None");
    let generation = gravity
        .get("generation")
        .map(Py::dumps)
        .unwrap_or_else(|| "0".to_owned());
    let mut agent = vec![
        "# For you".to_owned(),
        format!("Task Gravity for this run: {label} (this work is generation {generation})."),
    ];
    if let Some(reply) = mine
        .get("in_reply_to")
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty())
    {
        agent.extend([String::new(), reply.to_owned()]);
    }
    if let Some(delivered) = mine
        .get("delivered")
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty())
    {
        agent.extend([String::new(), delivered.to_owned()]);
    }

    Ok([
        ("brain", brain.join("\n")),
        ("conversation", conversation.join("\n")),
        ("agent", agent.join("\n")),
    ]
    .into_iter()
    .map(|(tier, text)| {
        dict([
            ("tier", Py::str(tier)),
            ("text", Py::str(&text)),
            ("digest", Py::str(digest(&text))),
        ])
    })
    .collect())
}

fn ids_of(rows: &[Py], field: &str) -> Result<Vec<Py>, OpError> {
    rows.iter()
        .map(|row| Ok(Py::str(required(row, field)?)))
        .collect()
}

/// References named by the prepared blocks, in the roles on which a caller can act.
pub fn identifiers(shared: &Py, mine: &Py) -> Result<Py, OpError> {
    let governing = rows(mine, "levels")?
        .iter()
        .map(|row| {
            Ok(dict([
                ("id", Py::str(required(row, "id")?)),
                ("kind", Py::str(required(row, "kind")?)),
                ("level", Py::str(required(row, "level")?)),
            ]))
        })
        .collect::<Result<Vec<_>, OpError>>()?;
    Ok(dict([
        ("governing", Py::List(governing)),
        (
            "outstanding_work",
            Py::List(ids_of(rows(shared, "outstanding_work")?, "id")?),
        ),
        (
            "open_owner_decisions",
            Py::List(ids_of(rows(shared, "open_owner_decisions")?, "id")?),
        ),
        (
            "recent_posts",
            Py::List(ids_of(rows(shared, "recent_context")?, "id")?),
        ),
        (
            "workflows",
            Py::List(ids_of(rows(shared, "applicable_workflows")?, "id")?),
        ),
        (
            "disciplines",
            Py::List(ids_of(rows(shared, "applicable_disciplines")?, "id")?),
        ),
    ]))
}

/// Python's compact public brief shape for the ordinary durable composition.
///
/// The caller supplies the checked Participant's alias and the cache observation because neither
/// is part of the durable composition itself. `blocks` remains the sole renderer, so the compact
/// answer and the independently tested prepared form cannot drift.
pub fn compact(
    shared: &Py,
    mine: &Py,
    participant: &str,
    alias: Option<&str>,
    cache_hit: bool,
) -> Result<Py, OpError> {
    let blocks = blocks(shared, mine)?;
    let rendered = blocks
        .iter()
        .map(|block| required(block, "text"))
        .collect::<Result<Vec<_>, _>>()?
        .join("\n\n---\n\n");
    let summaries = blocks
        .iter()
        .map(|block| {
            let text = required(block, "text")?;
            Ok(dict([
                ("tier", Py::str(required(block, "tier")?)),
                ("digest", Py::str(required(block, "digest")?)),
                ("chars", Py::int(text.chars().count() as i64)),
            ]))
        })
        .collect::<Result<Vec<_>, OpError>>()?;
    Ok(dict([
        ("for", Py::str(participant)),
        ("for_alias", Py::opt_str(alias)),
        ("conversation", Py::str(required(shared, "conversation")?)),
        ("name", Py::str(required(shared, "name")?)),
        (
            "task_gravity",
            mine.get("task_gravity").cloned().unwrap_or(Py::None),
        ),
        (
            "prepared",
            dict([
                ("blocks", Py::List(summaries)),
                ("rendered", Py::str(&rendered)),
                ("ids", identifiers(shared, mine)?),
            ]),
        ),
        (
            "detail",
            Py::str("compact; pass detail=true for the structured brief and orientation"),
        ),
        (
            "cache",
            dict([("hit", Py::Bool(cache_hit)), ("coalesced", Py::Bool(false))]),
        ),
    ]))
}

/// The checked caller's alias when the durable foundation proves that caller is a current
/// participant. A caller outside the Conversation needs the global alias reader and is not part of
/// the ordinary compact slice yet.
pub fn participant_alias<'a>(
    shared: &'a Py,
    participant: &str,
) -> Result<Option<&'a str>, OpError> {
    for row in rows(shared, "participants")? {
        if row.get("id").and_then(Py::as_str) == Some(participant) {
            return Ok(row.get("alias").and_then(Py::as_str));
        }
    }
    Err(OpError::NotOwned {
        why: "brief caller is not a current Conversation participant".into(),
    })
}
