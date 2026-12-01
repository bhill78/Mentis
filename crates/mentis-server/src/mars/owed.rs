//! `render_check.owed`: what a participant's earlier reply here will not render, told to its next
//! run in the same Conversation. When dispatch writes a reply at a run's exit that run is gone, so
//! its check stands on the `result-returned` act and is said, once, to a run that was starting
//! anyway: nothing is started or written for it.
//!
//! Said while that reply is still the participant's latest post there and no run of theirs has
//! started since, other than the one being told. Under-telling is the direction to be wrong in.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{Txn, WriteError, Writer};
use mentis_record::{Flow, Param};

/// The participant's latest run end in the Conversation.
pub const LAST_END: &str = "SELECT seq, turn, detail FROM operational WHERE conversation = ?1 \
     AND +actor = ?2 AND +act = 'result-returned' ORDER BY seq DESC LIMIT 1";
/// Whether another run of theirs started there since.
pub const STARTED_SINCE: &str = "SELECT 1 FROM operational WHERE conversation = ?1 AND seq > ?2 \
     AND +actor = ?3 AND +act = 'execution-started' AND id <> ?4 LIMIT 1";
/// Their latest post there, in the Conversation's own order (`turns`).
pub const LAST_POST: &str = "SELECT e.id FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_to = ?1 AND l.link_relation = 'in-conversation' AND e.family = 'entry' \
     AND e.def_name = 'contribution' AND e.link_relation IS NULL AND e.attributed_to = ?2 \
     ORDER BY e.recorded_at DESC, e.seq DESC LIMIT 1";

pub const STATEMENTS: &[&str] = &[LAST_END, STARTED_SINCE, LAST_POST];

/// The note for the run `started` of `participant` in `conversation`, opening with its own rule,
/// or empty. A record this cannot read says nothing, as Python's never raises.
pub fn note(
    writer: &Writer,
    root: &std::path::Path,
    participant: &str,
    conversation: &str,
    started: &str,
) -> String {
    let root = root.to_path_buf();
    let (participant, conversation, started) = (
        participant.to_owned(),
        conversation.to_owned(),
        started.to_owned(),
    );
    writer
        .run(move |tx| read(tx, &root, &participant, &conversation, &started))
        .ok()
        .flatten()
        .map_or_else(String::new, |said| format!("\n\n---\n{said}"))
}

fn read(
    tx: &mut Txn<'_>,
    root: &std::path::Path,
    participant: &str,
    conversation: &str,
    started: &str,
) -> Result<Option<String>, WriteError> {
    let mut last = None;
    tx.query(
        LAST_END,
        &[Param::Text(conversation), Param::Text(participant)],
        &mut |row| {
            let seq = row.value(0)?.integer();
            let turn = row.value(1)?.text().map(str::to_owned);
            let detail = row.value(2)?.text().and_then(pyjson::loads);
            last = seq.zip(turn).zip(detail);
            Ok(Flow::Stop)
        },
    )?;
    let Some(((since, turn), detail)) = last else {
        return Ok(None);
    };
    if turn.is_empty()
        || detail.get("response_owner").and_then(Py::as_str) != Some("dispatch-completion")
    {
        return Ok(None);
    }
    let Some(report) = detail.get("rendering").filter(|report| well_formed(report)) else {
        return Ok(None);
    };
    if report
        .get("problems")
        .and_then(Py::as_list)
        .is_none_or(<[Py]>::is_empty)
    {
        return Ok(None);
    }
    let mut again = false;
    tx.query(
        STARTED_SINCE,
        &[
            Param::Text(conversation),
            Param::Integer(since),
            Param::Text(participant),
            Param::Text(started),
        ],
        &mut |_| {
            again = true;
            Ok(Flow::Stop)
        },
    )?;
    if again {
        return Ok(None);
    }
    let mut latest = None;
    tx.query(
        LAST_POST,
        &[Param::Text(conversation), Param::Text(participant)],
        &mut |row| {
            latest = row.value(0)?.text().map(str::to_owned);
            Ok(Flow::Stop)
        },
    )?;
    if latest.as_deref() != Some(turn.as_str()) {
        return Ok(None);
    }
    let Some(words) = mentis_ops::render_report::said_of_posted(report) else {
        return Ok(None);
    };
    let mut rec = crate::artifacts::Rec::new(tx, root);
    let number = match crate::agent_post::number_in(&mut rec, conversation, &turn) {
        Ok(number) => number,
        Err(crate::artifacts::Stop::Write(error)) => return Err(error),
        Err(crate::artifacts::Stop::Forward(_)) => None,
    };
    let number = number
        .filter(|number| *number != 0)
        .map_or_else(String::new, |number| format!(" (#{number})"));
    Ok(Some(format!(
        "YOUR LAST REPLY HERE WILL NOT RENDER AS WRITTEN. Mentis posted Turn {turn}{number} from \
         what your run printed at exit, then checked its Markdown; that run had ended, so it is \
         said now, once. That Turn cannot be edited: if the fix matters, post again with it \
         corrected.\n{words}"
    )))
}

/// `report.get("checked")` and `not malformed(report)`.
fn well_formed(report: &Py) -> bool {
    let int = |value: Option<&Py>| matches!(value, Some(Py::Int(_)));
    let text = |value: Option<&Py>| matches!(value, Some(Py::Str(_)));
    let optional_text = |value: Option<&Py>| matches!(value, None | Some(Py::None | Py::Str(_)));
    report.get("checked").is_some_and(Py::truthy)
        && ["blocks", "errors", "warnings"]
            .iter()
            .all(|name| int(report.get(name)))
        && report
            .get("problems")
            .and_then(Py::as_list)
            .is_some_and(|problems| {
                problems.iter().all(|problem| {
                    problem.is_dict()
                        && int(problem.get("line"))
                        && ["block", "severity", "where", "message"]
                            .iter()
                            .all(|name| text(problem.get(name)))
                        && optional_text(problem.get("type"))
                        && optional_text(problem.get("fix"))
                        && matches!(problem.get("part"), None | Some(Py::Int(_)))
                })
            })
}
