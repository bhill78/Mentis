//! `posting.already_carried`: what the same person already has being carried in a Conversation,
//! said to the carrier of a new request, so a follow-up about that work is handed to it
//! (`attach_follow_up`) rather than carried twice. Appended to the words a run is told its work
//! in, so it is Python's text exactly.

use mentis_record::{Flow, Param, ReadScope};

use super::orientation::{Later, owner_replied_later};
use super::reader::Reader;
use crate::{OpError, python};

/// What one author asked in one Conversation, by the Conversation's index: it grows with that
/// Conversation, never with the Brain.
const ASKED: &str = "SELECT id, at, turn, caused_by, detail FROM operational \
     WHERE conversation = ?1 AND +actor = ?2 AND +act = 'expectation-recorded' ORDER BY seq";

pub(super) const STATEMENTS: &[&str] = &[ASKED];

/// The most rows, and characters of rows (review R6).
const ROWS: usize = 8;
const CHARS: usize = 2400;
/// `_first_words`' limit.
const WORDS: usize = 160;

struct Row {
    expectation: String,
    at: f64,
    turn: Option<String>,
}

/// `already_carried(cv, conversation, author, besides=, turn=, continues=)`: empty when nothing
/// is being carried.
pub fn already_carried(
    scope: &mut dyn ReadScope,
    conversation: &str,
    author: &str,
    besides: &str,
    turn: Option<&str>,
    continues: Option<&str>,
) -> Result<String, OpError> {
    let mut asked: Vec<Row> = Vec::new();
    let mut odd = false;
    scope.query(
        ASKED,
        &[Param::Text(conversation), Param::Text(author)],
        &mut |row| {
            let id = crate::acts::text(row, 0)?.unwrap_or_default();
            let at = crate::acts::real(row, 1)?;
            let asked_on = crate::acts::text(row, 2)?;
            let cause = crate::acts::text(row, 3)?;
            let detail = crate::acts::text(row, 4)?;
            // Not work delegated under a request, nor a decision or an input asked of somebody.
            if id == besides
                || cause.is_some_and(|cause| !cause.is_empty())
                || turn.is_some_and(|turn| asked_on.as_deref() == Some(turn))
                || continues == Some(id.as_str())
            {
                return Ok(Flow::Continue);
            }
            let detail = match detail.as_deref() {
                None => None,
                Some(text) => {
                    let parsed = crate::pyjson::loads(text);
                    odd |= parsed.is_none();
                    parsed
                }
            };
            let expects = detail.as_ref().and_then(|detail| detail.get("expects"));
            if matches!(
                expects.and_then(crate::pyjson::Py::as_str),
                Some("decision" | "input")
            ) {
                return Ok(Flow::Continue);
            }
            asked.push(Row {
                expectation: id,
                at,
                turn: asked_on,
            });
            Ok(Flow::Continue)
        },
    )?;
    if odd {
        return Err(super::reader::not_owned(
            "a request whose detail is not JSON",
        ));
    }
    if asked.is_empty() {
        return Ok(String::new());
    }
    let ids: Vec<String> = asked.iter().map(|row| row.expectation.clone()).collect();
    let states = crate::expectation_states::states(scope, &ids)?;
    let mut open: Vec<(Row, String)> = Vec::new();
    for row in asked {
        let state = states
            .iter()
            .find(|state| state.expectation == row.expectation)
            .ok_or_else(|| super::reader::not_owned("a request whose state is not read"))?;
        if !state.satisfied_by.is_empty() || state.withdrawn.is_some() {
            continue;
        }
        let Some(carrier) = state.expected_of.clone().filter(|c| !c.is_empty()) else {
            continue;
        };
        open.push((row, carrier));
    }
    if open.is_empty() {
        return Ok(String::new());
    }
    let owner = crate::window::classify::owner_of(scope)?;
    // Newest first; equal instants stay in write order, as Python's stable sort leaves them.
    open.sort_by(|a, b| b.0.at.total_cmp(&a.0.at));
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0;
    let mut reader = Reader::new(scope);
    for (row, carrier) in open.iter().take(ROWS) {
        let later = match owner.as_deref() {
            Some(owner) if !owner.is_empty() && owner == author => {
                owner_replied_later(&mut reader, &row.expectation, owner)?
            }
            _ => None,
        };
        let mut line = format!("- request {}", row.expectation);
        let number = match row.turn.as_deref() {
            Some(turn) => crate::activity::turn_number(reader.scope, turn)?,
            None => crate::pyjson::Py::None,
        };
        if number.truthy() {
            line.push_str(&format!(" (#{})", number.dumps()));
        }
        let alias = reader.alias(carrier)?;
        let alias = if alias.is_empty() { carrier } else { &alias };
        line.push_str(&format!(
            ", carried by {alias}: {}",
            first_words(&mut reader, row.turn.as_deref())?
        ));
        if let Some(Later { turn, request, .. }) = later {
            line.push_str(&format!(
                " [owner replied: {turn} → {request}: the owner has since replied to a later \
                 round of this work]"
            ));
        }
        let long = line.chars().count();
        if !lines.is_empty() && used + long > CHARS {
            break;
        }
        used += long + 1;
        lines.push(line);
    }
    let left = open.len() - lines.len();
    if left > 0 {
        lines.push(format!(
            "- and {left} more not shown (older); work_overview conversation={conversation} lists \
             them all"
        ));
    }
    Ok(format!(
        "\n\nAlready being carried in this Conversation for the same person, newest first (a \
         follow-up about one of these is handed to it with attach_follow_up; a separate request \
         is carried as its own):\n{}",
        lines.join("\n")
    ))
}

/// `_first_words`: the opening words of the Turn as it was recorded, on one line.
fn first_words(reader: &mut Reader<'_>, turn: Option<&str>) -> Result<String, OpError> {
    let Some(turn) = turn else {
        return Ok(String::new());
    };
    let Some(entry) = reader.entry(turn)? else {
        return Ok(String::new());
    };
    let words = crate::post_search::flow_text(&entry.body)?;
    let said = words
        .split(python::is_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if said.chars().count() <= WORDS {
        return Ok(said);
    }
    let cut: String = said.chars().take(WORDS - 1).collect();
    Ok(format!("{cut}…"))
}
