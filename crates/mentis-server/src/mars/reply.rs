//! One fallback native answer Turn, transactionally posted before its run end.
//!
//! `respond` remains the deliberate answer owner. This is only the dispatch-completion fallback:
//! the writer transaction refuses when this execution already said an answer to the request, then
//! appends the plain-text contribution, its Conversation/reply links and `turn-said` together. It
//! does not inspect or apply outcome claims; callers route such text through completion policy.

use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{ActRecord, EntryRecord, Txn, WriteError, Writer};
use mentis_record::{Flow, Param};

#[derive(Clone, Debug)]
pub struct ReplyIds {
    pub turn: String,
    pub in_conversation: String,
    pub replies_to: String,
    pub said: String,
}

pub struct NativeReply {
    pub writer: Writer,
    pub start: ActRecord,
    pub ids: ReplyIds,
    pub at: f64,
    pub text: String,
    /// What actually typed it, e.g. `codex/session`.
    pub written_by: String,
    /// WHICH CHARACTERS OF THE REPLY MENTIS ADDED (Python's `turn-said` `said_span` /
    /// `appended`): the code-point span of the outcome claim's rendering, after the run's own text.
    pub appended: Option<Appended>,
}

/// A span of the reply's single text part Mentis wrote, in code points as Python counts them.
#[derive(Clone, Copy, Debug)]
pub struct Appended {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct PostedReply {
    pub turn: String,
    pub said: String,
}

impl NativeReply {
    pub fn commit(self) -> Result<PostedReply, String> {
        validate(&self)?;
        let start = self.start;
        let ids = self.ids;
        let at = self.at;
        let text = self.text;
        let written_by = self.written_by;
        let appended = self.appended;
        self.writer
            .run(move |tx| {
                let began = exact_start(tx, &start)?;
                fresh_ids(tx, &ids)?;
                if already_answered(tx, &start, began)? {
                    return Err(refused(
                        "this native execution already answered the request it carries",
                    ));
                }
                let conversation = start.conversation.as_deref().expect("validated");
                if superseded(tx, conversation)? {
                    return Err(refused("the Conversation has a later version"));
                }
                let (contribution, contribution_kind) = definition(tx, "contribution")?;
                turn_kind(&contribution_kind)?;
                let (in_conversation, _) = definition(tx, "in-conversation")?;
                let (replies_to, _) = definition(tx, "replies-to")?;
                let actor = start.actor.clone();
                let request = start.caused_by.clone().expect("validated");
                let request_turn = start.turn.clone().expect("validated");
                let execution = start.execution.clone().expect("validated");
                tx.append_entry(&EntryRecord {
                    id: ids.turn.clone(),
                    family: "entry".into(),
                    def_name: Some("contribution".into()),
                    def_version: Some(contribution),
                    body: dict([
                        (
                            "parts",
                            Py::List(vec![dict([
                                ("type", Py::str("text")),
                                ("text", Py::str(text)),
                            ])]),
                        ),
                        ("addressed_to", Py::List(Vec::new())),
                    ]),
                    attributed_to: actor.clone(),
                    written_by: Some(written_by.clone()),
                    recorded_at: at,
                    origin: None,
                    link_from: None,
                    link_to: None,
                    link_relation: None,
                    link_relation_version: None,
                })?;
                append_link(
                    tx,
                    &ids.in_conversation,
                    &ids.turn,
                    conversation,
                    "in-conversation",
                    in_conversation,
                    "said here",
                    &actor,
                    &written_by,
                    at,
                )?;
                append_link(
                    tx,
                    &ids.replies_to,
                    &ids.turn,
                    &request_turn,
                    "replies-to",
                    replies_to,
                    "answers",
                    &actor,
                    &written_by,
                    at,
                )?;
                tx.append_act(&ActRecord {
                    id: ids.said.clone(),
                    at,
                    actor,
                    act: "turn-said".into(),
                    conversation: Some(conversation.into()),
                    turn: Some(ids.turn.clone()),
                    execution: Some(execution),
                    runtime: None,
                    caused_by: Some(request.clone()),
                    because: Some("this execution's answer to the request it carries".into()),
                    about: Some(Py::List(Vec::new())),
                    detail: Some({
                        let mut detail = dict([
                            ("run", Py::str(&start.id)),
                            ("answers_request", Py::str(request)),
                            ("answers_turn", Py::str(request_turn)),
                        ]);
                        if let Some(appended) = appended {
                            let span = |start: usize, end: usize| {
                                dict([
                                    ("part", Py::int(0)),
                                    ("start", Py::int(start)),
                                    ("end", Py::int(end)),
                                ])
                            };
                            detail.set("said_span", span(0, appended.start));
                            let mut added = span(appended.start, appended.end);
                            added.set("what", Py::str("outcome-claim"));
                            detail.set("appended", Py::List(vec![added]));
                        }
                        detail
                    }),
                })?;
                Ok(PostedReply {
                    turn: ids.turn,
                    said: ids.said,
                })
            })
            .map_err(|error| format!("the native fallback reply was not committed: {error}"))
    }
}

fn validate(reply: &NativeReply) -> Result<(), String> {
    let start = &reply.start;
    if start.id.is_empty()
        || start.act != "execution-started"
        || start.actor.is_empty()
        || start.conversation.as_deref().is_none_or(str::is_empty)
        || start.turn.as_deref().is_none_or(str::is_empty)
        || start.execution.as_deref().is_none_or(str::is_empty)
        || start.runtime.as_deref().is_none_or(str::is_empty)
        || start.caused_by.as_deref().is_none_or(str::is_empty)
    {
        return Err("a native fallback reply needs its complete execution-started identity".into());
    }
    if !reply.at.is_finite() || reply.text.trim().is_empty() || reply.written_by.is_empty() {
        return Err(
            "a native fallback reply needs text, writer identity and a finite clock".into(),
        );
    }
    let values = [
        &reply.ids.turn,
        &reply.ids.in_conversation,
        &reply.ids.replies_to,
        &reply.ids.said,
    ];
    if values.iter().any(|id| id.is_empty()) {
        return Err("a native fallback reply needs all four fresh record ids".into());
    }
    let mut distinct = values.to_vec();
    distinct.sort();
    distinct.dedup();
    if distinct.len() != values.len() {
        return Err("a native fallback reply's record ids must be distinct".into());
    }
    Ok(())
}

fn exact_start(tx: &mut Txn<'_>, start: &ActRecord) -> Result<i64, WriteError> {
    const SQL: &str = "SELECT seq FROM operational WHERE id = ?1 AND act = 'execution-started' \
        AND actor = ?2 AND conversation = ?3 AND turn = ?4 AND execution = ?5 AND runtime = ?6 \
        AND caused_by = ?7 LIMIT 1";
    let mut found = None;
    tx.query(
        SQL,
        &[
            Param::Text(&start.id),
            Param::Text(&start.actor),
            Param::Text(start.conversation.as_deref().expect("validated")),
            Param::Text(start.turn.as_deref().expect("validated")),
            Param::Text(start.execution.as_deref().expect("validated")),
            Param::Text(start.runtime.as_deref().expect("validated")),
            Param::Text(start.caused_by.as_deref().expect("validated")),
        ],
        &mut |row| {
            found = row.value(0)?.integer();
            Ok(Flow::Stop)
        },
    )?;
    found.ok_or_else(|| refused("the exact native start is not in the record"))
}

fn already_answered(tx: &mut Txn<'_>, start: &ActRecord, began: i64) -> Result<bool, WriteError> {
    const SQL: &str = "SELECT 1 FROM operational WHERE act = 'turn-said' AND execution = ?1 \
        AND caused_by = ?2 AND seq > ?3 AND json_extract(detail, '$.answers_request') = ?2 \
        AND json_extract(detail, '$.run') = ?4 AND json_extract(detail, '$.answers_turn') = ?5 \
        LIMIT 1";
    let mut found = false;
    tx.query(
        SQL,
        &[
            Param::Text(start.execution.as_deref().expect("validated")),
            Param::Text(start.caused_by.as_deref().expect("validated")),
            Param::Integer(began),
            Param::Text(&start.id),
            Param::Text(start.turn.as_deref().expect("validated")),
        ],
        &mut |_| {
            found = true;
            Ok(Flow::Stop)
        },
    )?;
    Ok(found)
}

fn fresh_ids(tx: &mut Txn<'_>, ids: &ReplyIds) -> Result<(), WriteError> {
    const SQL: &str = "SELECT 1 FROM entry WHERE id = ?1 \
        UNION ALL SELECT 1 FROM operational WHERE id = ?1 LIMIT 1";
    for id in [&ids.turn, &ids.in_conversation, &ids.replies_to, &ids.said] {
        let mut found = false;
        tx.query(SQL, &[Param::Text(id)], &mut |_| {
            found = true;
            Ok(Flow::Stop)
        })?;
        if found {
            return Err(refused(format!("reply record id {id} is not fresh")));
        }
    }
    Ok(())
}

fn superseded(tx: &mut Txn<'_>, conversation: &str) -> Result<bool, WriteError> {
    const SQL: &str = "SELECT 1 FROM entry WHERE link_from = ?1 AND link_relation = 'supersedes' \
        LIMIT 1";
    let mut found = false;
    tx.query(SQL, &[Param::Text(conversation)], &mut |_| {
        found = true;
        Ok(Flow::Stop)
    })?;
    Ok(found)
}

fn definition(tx: &mut Txn<'_>, name: &str) -> Result<(i64, Py), WriteError> {
    const SQL: &str = "SELECT def_version, body FROM entry WHERE family = 'definition' AND def_name = ?1 \
        ORDER BY def_version DESC, seq LIMIT 1";
    let mut definition = None;
    tx.query(SQL, &[Param::Text(name)], &mut |row| {
        definition = row
            .value(0)?
            .integer()
            .zip(row.value(1)?.text().and_then(pyjson::loads));
        Ok(Flow::Stop)
    })?;
    definition.ok_or_else(|| refused(format!("the record has no readable {name} definition")))
}

fn turn_kind(kind: &Py) -> Result<(), WriteError> {
    match kind.get("fields") {
        None | Some(Py::None) => Ok(()),
        Some(Py::List(fields))
            if ["parts", "addressed_to"]
                .iter()
                .all(|want| fields.iter().any(|field| field.as_str() == Some(want))) =>
        {
            Ok(())
        }
        _ => Err(refused(
            "the current contribution Kind cannot hold a plain-text Turn",
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn append_link(
    tx: &mut Txn<'_>,
    id: &str,
    from: &str,
    to: &str,
    relation: &str,
    version: i64,
    reason: &str,
    actor: &str,
    written_by: &str,
    at: f64,
) -> Result<(), WriteError> {
    tx.append_entry(&EntryRecord {
        id: id.into(),
        family: "entry".into(),
        def_name: Some(relation.into()),
        def_version: Some(version),
        body: dict([("reason", Py::str(reason))]),
        attributed_to: actor.into(),
        written_by: Some(written_by.into()),
        recorded_at: at,
        origin: None,
        link_from: Some(from.into()),
        link_to: Some(to.into()),
        link_relation: Some(relation.into()),
        link_relation_version: Some(version),
    })?;
    Ok(())
}

fn refused(detail: impl Into<String>) -> WriteError {
    WriteError::Refused {
        detail: detail.into(),
    }
}
