//! Concrete production owner for the immediate native run-end boundary.
//!
//! A deliberate `respond` Turn wins. Otherwise a supplied non-empty native answer is posted by
//! the fallback transaction before the one end act is built. Failures never manufacture an
//! answer, but retain an already-committed deliberate answer on their evidence.

use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::Flow;
use mentis_record::write::{ActRecord, Writer};

use super::coordinator::EndBuilder;
use super::evidence::{Boundary, EndIdentity};
use super::reply::{NativeReply, ReplyIds};
use super::{DeliveryState, NativeOutcome};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Answered {
    turn: String,
    owner: &'static str,
}

pub fn end_builder(
    writer: Writer,
    start: &ActRecord,
    continuity: Option<super::continuity::Decision>,
) -> Result<EndBuilder, String> {
    let start = start.clone();
    let identity = EndIdentity::from_start(&start)?;
    Ok(Box::new(move |outcome| {
        let boundary = Boundary {
            id: fresh("opr"),
            at: now(),
        };
        let answered = answer_for(&writer, &start)?;
        if outcome.delivery.state != DeliveryState::Supplied || outcome.error.is_some() {
            return match answered {
                Some(answered) => identity.failed_answered(
                    boundary,
                    answered.turn,
                    answered.owner,
                    outcome,
                    continuity.as_ref(),
                ),
                None => identity.failed(boundary, outcome, continuity.as_ref()),
            };
        }
        if let Some(answered) = answered {
            return identity.returned(
                boundary,
                answered.turn,
                answered.owner,
                outcome,
                continuity.as_ref(),
            );
        }
        let text = collected_text(outcome);
        if text.trim().is_empty() {
            return identity.failed(boundary, outcome, continuity.as_ref());
        }
        let reply = NativeReply {
            writer: writer.clone(),
            start: start.clone(),
            ids: ReplyIds {
                turn: fresh("ent"),
                in_conversation: fresh("lnk"),
                replies_to: fresh("lnk"),
                said: fresh("opr"),
            },
            at: boundary.at,
            text,
            written_by: wrote_it(&start, outcome),
        }
        .commit()?;
        identity.returned(
            boundary,
            reply.turn,
            "dispatch-completion",
            outcome,
            continuity.as_ref(),
        )
    }))
}

fn answer_for(writer: &Writer, start: &ActRecord) -> Result<Option<Answered>, String> {
    let run = start.id.clone();
    let execution = start.execution.clone().unwrap_or_default();
    let request = start.caused_by.clone().unwrap_or_default();
    let request_turn = start.turn.clone().unwrap_or_default();
    writer
        .run(move |tx| {
            let mut answer = None;
            tx.query(
                "SELECT a.turn FROM operational a JOIN operational s ON s.id = ?1 \
                 WHERE s.act = 'execution-started' AND a.seq > s.seq \
                 AND a.act = 'turn-said' AND a.execution = ?2 AND a.caused_by = ?3 \
                 AND json_extract(a.detail, '$.run') = ?1 \
                 AND json_extract(a.detail, '$.answers_request') = ?3 \
                 AND json_extract(a.detail, '$.answers_turn') = ?4 \
                 ORDER BY a.seq LIMIT 1",
                &[
                    mentis_record::Param::Text(&run),
                    mentis_record::Param::Text(&execution),
                    mentis_record::Param::Text(&request),
                    mentis_record::Param::Text(&request_turn),
                ],
                &mut |row| {
                    answer = row
                        .value(0)?
                        .text()
                        .filter(|turn| !turn.is_empty())
                        .map(|turn| Answered {
                            turn: turn.to_owned(),
                            owner: "respond",
                        });
                    Ok(Flow::Stop)
                },
            )?;
            Ok(answer)
        })
        .map_err(|error| format!("the native answer owner could not be read: {error}"))
}

fn collected_text(outcome: &NativeOutcome) -> String {
    let mut text = String::new();
    for update in &outcome.updates {
        let payload = update
            .message
            .pointer("/params/update")
            .unwrap_or(&update.message);
        if payload
            .get("sessionUpdate")
            .and_then(serde_json::Value::as_str)
            == Some("agent_message_chunk")
            && let Some(chunk) = payload
                .pointer("/content/text")
                .and_then(serde_json::Value::as_str)
        {
            text.push_str(chunk);
        }
    }
    text
}

fn wrote_it(start: &ActRecord, outcome: &NativeOutcome) -> String {
    let runtime = start.runtime.as_deref().unwrap_or("runtime");
    match outcome
        .session
        .as_deref()
        .filter(|session| !session.is_empty())
    {
        Some(session) => format!("{runtime}/{session}"),
        None => runtime.to_owned(),
    }
}

fn fresh(prefix: &str) -> String {
    let uuid =
        crate::session_grant::uuid4().unwrap_or_else(|_| format!("{:032x}", now().to_bits()));
    format!("{prefix}-{}", uuid.replace('-', ""))
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}
