//! `GET /api/activity` (M1): every Participant, each with its open runs in `/api/working`'s words
//! (the same rows, read once: [`crate::working`]), whether it is working now, its newest acts, its
//! Conversations and what its live execution is on.
//!
//! The live executions are what the front holds (the dispatcher's, as it said them); everything
//! else is the record's, read by the participant rows, the actor index (the newest six acts of
//! each, in one statement), `participates-in` links of the listed ids, and each Turn's place.
//! Whatever `/api/working`'s full form forwards, this forwards too.

use std::collections::HashMap;
use std::sync::Arc;

use mentis_record::{Flow, Param, ReadScope};

use crate::asked::get;
use crate::lists::{PARTICIPANT_CONVERSATIONS, participants_now};
use crate::overlay::ActiveExecution;
use crate::pyjson::{Py, dict};
use crate::stored::python_says;
use crate::window::collections::PyRow;
use crate::working::{MOST_OPEN, ROW_STATEMENTS, WorkingArgs, working};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest};

/// Each Participant's newest six acts, newest first, Participants in the order given: through the
/// actor index, six rows each however many acts somebody has.
pub const NEWEST_ACTS: &str = "SELECT w.key, o.id, o.act, o.at, o.conversation, o.turn, o.because \
     FROM json_each(?1) w JOIN operational o ON o.id IN \
     (SELECT id FROM operational WHERE actor = w.value ORDER BY seq DESC LIMIT 6) \
     ORDER BY w.key, o.seq DESC";
/// An execution's newest fifty acts, newest first (`operational(execution=, newest_first=True,
/// limit=50)`), by `idx_operational_execution`.
pub const EXECUTION_ACTS: &str = "SELECT id, at, conversation, turn FROM operational \
     WHERE execution = ?1 ORDER BY seq DESC LIMIT 50";
/// `conversation_of`: the Conversation a Turn's first `in-conversation` link names.
pub const CONVERSATION_OF: &str = "SELECT link_to FROM entry WHERE link_from = ?1 \
     AND link_relation = 'in-conversation' ORDER BY seq LIMIT 1";
/// `home_ranks(conversation, home=IN_CONVERSATION, kind=CONTRIBUTION)[turn]`: ids and times only.
pub const TURN_RANK: &str = "WITH home AS (SELECT DISTINCT e.id, e.seq, e.recorded_at \
     FROM entry l JOIN entry e ON e.id = l.link_from WHERE l.link_to = ?1 \
     AND l.link_relation = 'in-conversation' AND e.family = 'entry' AND e.def_name = 'contribution' \
     AND e.link_relation IS NULL) \
     SELECT n FROM (SELECT id, ROW_NUMBER() OVER (ORDER BY recorded_at, seq) n FROM home) WHERE id = ?2";

/// The most live executions answered here.
pub const MOST_LIVE: usize = 64;

const NOTE: &str = "live executions are machine-local: this server sees the ones it started. A \
     Participant existing is not an agent running.";

/// What `/api/activity` is answered from besides the record.
pub struct ActivityArgs {
    pub working: WorkingArgs,
    /// `cv.active_executions()`, as the front holds them.
    pub active: Arc<Vec<ActiveExecution>>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Activity;

fn text(row: &dyn mentis_record::Row, column: usize) -> Result<Py, mentis_record::RecordError> {
    Ok(Py::opt_str(crate::acts::text(row, column)?.as_deref()))
}

/// `cv.turn_number(turn)`.
fn turn_number(scope: &mut dyn ReadScope, turn: &str) -> Result<Py, OpError> {
    let mut conversation = None;
    scope.query(CONVERSATION_OF, &[Param::Text(turn)], &mut |row| {
        conversation = crate::acts::text(row, 0)?;
        Ok(Flow::Stop)
    })?;
    let Some(conversation) = conversation else {
        return Ok(Py::None);
    };
    let mut number = Py::None;
    scope.query(
        TURN_RANK,
        &[Param::Text(&conversation), Param::Text(turn)],
        &mut |row| {
            if let Some(n) = row.value(0)?.integer() {
                number = Py::int(n);
            }
            Ok(Flow::Stop)
        },
    )?;
    Ok(number)
}

/// `_working_on(st, ex)`: the Turn the newest act of this execution names, or the gap.
fn working_on(scope: &mut dyn ReadScope, ex: &ActiveExecution) -> Result<(Py, Py), OpError> {
    let mut named = None;
    scope.query(EXECUTION_ACTS, &[Param::Text(&ex.reference)], &mut |row| {
        let turn = crate::acts::text(row, 3)?;
        if turn.as_deref().is_some_and(|turn| !turn.is_empty()) {
            named = Some((
                crate::acts::text(row, 0)?,
                crate::acts::real(row, 1)?,
                crate::acts::text(row, 2)?,
                turn.unwrap_or_default(),
            ));
            return Ok(Flow::Stop);
        }
        Ok(Flow::Continue)
    })?;
    let Some((id, at, conversation, turn)) = named else {
        return Ok((
            Py::None,
            Py::str(
                "no act of this execution names a Turn, so the record does not say what it is \
                 working on",
            ),
        ));
    };
    let conversation = conversation
        .filter(|c| !c.is_empty())
        .or_else(|| ex.conversation.clone());
    let number = turn_number(scope, &turn)?;
    Ok((
        dict([
            ("turn", Py::Str(turn)),
            ("number", number),
            ("conversation", Py::opt_str(conversation.as_deref())),
            ("since", Py::Float(at)),
            ("from_act", Py::opt_str(id.as_deref())),
        ]),
        Py::None,
    ))
}

/// The members of a `/api/working` row each run entry carries, in its order.
const RUN_KEYS: [&str; 17] = [
    "run",
    "state",
    "words",
    "at",
    "source",
    "held_here",
    "activity",
    "activity_at",
    "stopping",
    "permission",
    "permissions",
    "conversation",
    "turn",
    "runtime",
    "model_requested",
    "delegated_from",
    "workers",
];

impl ReadOp for Activity {
    type Args = ActivityArgs;
    type Row = PyRow;
    const NAME: &'static str = "activity";
    /// The working rows, the participants (with what a renamed one reads as), their newest acts and
    /// links, a Turn's place for each open run, and each live execution's acts and Turn.
    const BUDGET: Budget = Budget {
        statements: 2
            + MOST_OPEN as u32 * (ROW_STATEMENTS + 2)
            + 4
            + mentis_rules::STATEMENTS
            + MOST_LIVE as u32 * 3,
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let args = &request.args;
        if args.active.len() > MOST_LIVE {
            return Err(python_says(
                "more live executions than one answer here reads",
            ));
        }
        let answer = working(scope, &args.working, 0)?;
        // each run under its actor, in `/api/working`'s order
        let mut by_actor: HashMap<String, Vec<Py>> = HashMap::new();
        for r in answer.get("open").and_then(Py::as_list).unwrap_or_default() {
            let mut entry = Py::Dict(
                RUN_KEYS
                    .iter()
                    .map(|key| ((*key).to_owned(), get(r, key).clone()))
                    .collect(),
            );
            let live =
                get(r, "held_here").truthy() && get(r, "state").as_str() != Some("runtime-ended");
            entry.set("live", Py::Bool(live));
            let on = match get(r, "turn") {
                Py::Str(turn) if !turn.is_empty() => dict([
                    ("turn", Py::str(turn.as_str())),
                    ("number", turn_number(scope, turn)?),
                    ("conversation", get(r, "conversation").clone()),
                    ("since", get(r, "started_at").clone()),
                ]),
                _ => Py::None,
            };
            entry.set("working_on", on);
            if let Some(actor) = get(r, "actor").as_str() {
                by_actor.entry(actor.to_owned()).or_default().push(entry);
            }
        }
        // `{e.participant: e for e in active_executions()}`: the last of one participant's stands
        let mut live: HashMap<&str, &ActiveExecution> = HashMap::new();
        for ex in args.active.iter() {
            live.insert(ex.participant.as_str(), ex);
        }
        let people = participants_now(scope)?;
        let ids = Py::List(people.iter().map(|(id, _)| Py::str(id.as_str())).collect()).dumps();
        let mut newest: HashMap<usize, Vec<Py>> = HashMap::new();
        scope.query(NEWEST_ACTS, &[Param::Text(&ids)], &mut |row| {
            let at = row.value(0)?.integer().unwrap_or(-1);
            let act = dict([
                ("id", text(row, 1)?),
                ("act", text(row, 2)?),
                ("at", Py::Float(crate::acts::real(row, 3)?)),
                ("conversation", text(row, 4)?),
                ("turn", text(row, 5)?),
                ("because", text(row, 6)?),
            ]);
            newest
                .entry(usize::try_from(at).unwrap_or(usize::MAX))
                .or_default()
                .push(act);
            Ok(Flow::Continue)
        })?;
        let mut conversations: HashMap<String, Vec<String>> = HashMap::new();
        scope.query(
            PARTICIPANT_CONVERSATIONS,
            &[Param::Text(&ids)],
            &mut |row| {
                let from = crate::acts::text(row, 0)?.unwrap_or_default();
                let to = crate::acts::text(row, 1)?.unwrap_or_default();
                conversations.entry(from).or_default().push(to);
                Ok(Flow::Continue)
            },
        )?;
        let mut rows = Vec::with_capacity(people.len());
        for (at, (id, body)) in people.iter().enumerate() {
            let (Some(alias), Some(about)) = (body.get("alias"), body.get("about")) else {
                return Err(python_says("a participant Python raises on"));
            };
            let runs = by_actor.remove(id).unwrap_or_default();
            let ex = live.get(id.as_str()).copied();
            let has_live = ex.is_some() || runs.iter().any(|r| get(r, "live").truthy());
            let mut convs = conversations.remove(id).unwrap_or_default();
            convs.sort();
            convs.dedup();
            let (on, gap) = match ex {
                Some(ex) => working_on(scope, ex)?,
                None => (Py::None, Py::None),
            };
            let opt = |value: Option<&String>| Py::opt_str(value.map(String::as_str));
            rows.push(dict([
                ("runs", Py::List(runs)),
                ("participant", Py::str(id.as_str())),
                ("alias", alias.clone()),
                ("about", about.clone()),
                ("has_live_execution", Py::Bool(has_live)),
                ("execution", opt(ex.map(|ex| &ex.reference))),
                ("runtime", opt(ex.and_then(|ex| ex.runtime.as_ref()))),
                (
                    "scope",
                    match ex {
                        Some(ex) if ex.conversation.as_deref().is_none_or(str::is_empty) => {
                            Py::str("brain")
                        }
                        Some(_) => Py::str("conversation"),
                        None => Py::None,
                    },
                ),
                (
                    "conversation",
                    opt(ex.and_then(|ex| ex.conversation.as_ref())),
                ),
                (
                    "recent_acts",
                    Py::List(newest.remove(&at).unwrap_or_default()),
                ),
                (
                    "conversations",
                    Py::List(convs.into_iter().map(Py::Str).collect()),
                ),
                ("working_on", on),
                ("working_on_gap", gap),
            ]));
        }
        Ok(ReadAnswer {
            rows: vec![PyRow(dict([
                ("activity", Py::List(rows)),
                ("note", Py::str(NOTE)),
            ]))],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}
