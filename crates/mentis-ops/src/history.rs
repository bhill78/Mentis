//! `history` with no `set`: `Surface.history`, `worker.py:1744`. `participant` is the actor asked
//! about, a filter, and has nothing to do with who is calling.
//!
//! STABLE PAGING (Caretaker C2, 2026-12-07): acts come newest first, in the record's append order
//! (`seq`), and `before` names the last act of the page already read: the next page is the acts
//! the same filters keep that were recorded before it. Acts recorded later never move an older
//! page, so walking back with `before` reads every matching act exactly once. `not_returned`
//! counts what is still older than the page; the door says `next` while it is not zero. `more`
//! stays `None`: the cursor is the act id the caller already holds, not an opaque one. The
//! deleted marking's sentence is the door's: the row holds `deleted` and `deleted_material`.
//!
//! WORK AND EXECUTION (C2): `work` names an act -- normally a request -- and reads it and every
//! act caused by it, transitively (its delegations and their runs, results, returns, deliveries,
//! claims and permissions), and every act of each run started in it; `execution` reads one run's
//! acts. The other filters then narrow either, and both together read that run's acts within the
//! work.
//!
//! RECORDED PROVENANCE, AND HOW FAR IT GOES (D2 f, 2026-12-11): an act of an execution whose start
//! the record holds says, in `provenance`, how its runtime and host were recorded -- a run Mentis
//! dispatched (`execution-started`): `launch` mentis, `runtime_source` server-bound,
//! `host_source` node-bound; a hand-started session (`manual-session-started`/`-renewed`):
//! native-cli, session-claimed, client-claimed. Read from the execution's start, never stored
//! (`worker.PROVENANCE`, `_launches`).

use std::collections::HashMap;

use mentis_record::{Flow, Id, Param, ReadScope, Value};
use mentis_rules::{STATEMENTS, Seen, Versioned};
use serde::Serialize;

use crate::acts::{Act, COLUMNS, text};
use crate::stored::{Stored, python_says};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, act_columns};

/// Whether `about` and `detail` are JSON, which `json.loads` raises on for every row it is handed,
/// returned or not.
macro_rules! act_rows {
    ($where:literal) => {
        concat!(
            "SELECT ",
            act_columns!(),
            ", json_valid(about) AND json_valid(detail) FROM operational ",
            $where,
            "ORDER BY seq DESC"
        )
    };
}

const ALL: &str = act_rows!("");
/// A participant's acts, by `idx_operational_actor`: `Store.operational(actor=...)`, so neither side
/// walks every act to keep one actor's.
const BY_ACTOR: &str = act_rows!("WHERE actor = ?1 ");
const IN_CONVERSATION: &str = act_rows!("WHERE conversation = ?1 ");
const ON_TURN: &str = act_rows!("WHERE turn = ?1 ");
const IN_CONVERSATION_ON_TURN: &str = act_rows!("WHERE conversation = ?1 AND turn = ?2 ");
/// One run's acts, by `idx_operational_execution`.
const OF_EXECUTION: &str = act_rows!("WHERE execution = ?1 ");
/// A line of work: the act, everything caused by it transitively (`idx_operational_caused_by`
/// per level), and every act of each run started in it (`idx_operational_execution`). Every step
/// is driven from the work itself (`CROSS JOIN` keeps the tree outermost), so its cost follows the
/// size of the work, never the Brain's (`work_plan_is_scoped_by_the_work` checks the plan).
pub const OF_WORK: &str = concat!(
    "WITH RECURSIVE tree(id) AS (SELECT id FROM operational WHERE id = ?1 ",
    "UNION SELECT o.id FROM tree t CROSS JOIN operational o ON o.caused_by = t.id), ",
    "runs(execution) AS (SELECT DISTINCT o.execution FROM tree t CROSS JOIN operational o ",
    "ON o.id = t.id WHERE o.act = 'execution-started' AND o.execution IS NOT NULL ",
    "AND o.execution != '') ",
    "SELECT ",
    act_columns!(),
    ", json_valid(about) AND json_valid(detail), seq FROM operational ",
    "WHERE id IN (SELECT id FROM tree) ",
    "UNION SELECT ",
    act_columns!(),
    ", json_valid(about) AND json_valid(detail), seq FROM operational ",
    "WHERE execution IN (SELECT execution FROM runs) ",
    "ORDER BY seq DESC"
);

/// `producing_act`: the first `produced` link to each artifact whose act exists.
const PRODUCING: &str = concat!(
    "SELECT l.link_to, ",
    "o.id, o.act, o.at, o.actor, o.conversation, o.turn, o.execution, o.runtime, o.because, ",
    "o.caused_by, o.about, o.detail ",
    "FROM entry l JOIN operational o ON o.id = l.link_from ",
    "WHERE l.link_relation = 'produced' AND l.link_to IN (SELECT value FROM json_each(?1)) ",
    "ORDER BY l.seq"
);

/// `_result_turns`, for every execution at once: each result with what its run was started by.
const RESULTS: &str = "SELECT r.execution, r.turn, s.caused_by, s.id FROM operational r \
     LEFT JOIN operational s ON s.id = r.caused_by \
     WHERE +r.act = 'result-returned' AND r.execution IN (SELECT value FROM json_each(?1)) \
     ORDER BY r.seq";

/// `_launches`: how each execution these acts name was started, by `idx_operational_execution`.
pub const LAUNCHES: &str = "SELECT execution, act FROM operational \
     WHERE execution IN (SELECT value FROM json_each(?1)) \
     AND +act IN ('manual-session-started', 'manual-session-renewed', 'execution-started')";

/// `worker.PROVENANCE`: how far an act's recorded runtime and host are to be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Provenance {
    pub launch: &'static str,
    pub runtime_source: &'static str,
    pub host_source: &'static str,
}

/// A run Mentis dispatched: its runtime bound and its node placed by the server.
pub const DISPATCHED: Provenance = Provenance {
    launch: "mentis",
    runtime_source: "server-bound",
    host_source: "node-bound",
};

/// A hand-started session: its runtime and host as the session claimed them.
pub const NATIVE_CLI: Provenance = Provenance {
    launch: "native-cli",
    runtime_source: "session-claimed",
    host_source: "client-claimed",
};

/// `artifacts.RETURNED`, `artifacts.SUBMITTED`.
const RETURNED: &str = "artifact-returned";
const SUBMITTED: &str = "artifact-submitted";

/// `PAGE`, when no limit was given.
const DEFAULT_LIMIT: u32 = 40;

/// History.
#[derive(Clone, Copy, Debug, Default)]
pub struct History;

impl History {
    /// The most one read returns. Python has no cap and a budget needs one, so above this Python
    /// answers.
    pub const MOST: u32 = 1000;
}

/// Filters, all optional.
#[derive(Clone, Debug, Default)]
pub struct HistoryArgs {
    pub conversation: Option<String>,
    pub turn: Option<String>,
    pub participant: Option<String>,
    /// A line of work, by the act that began it (normally a request).
    pub work: Option<String>,
    /// One run, by its execution.
    pub execution: Option<String>,
    /// The last act of the page already read: the acts recorded before it.
    pub before: Option<String>,
}

/// What a deleted Turn or Conversation an artifact came in on says about it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DeletedMark {
    pub what: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub when: f64,
    pub by: Option<String>,
}

/// One act, as recorded.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ActRow {
    pub id: String,
    pub act: Option<String>,
    pub at: f64,
    pub actor: Option<String>,
    pub actor_alias: Option<String>,
    pub conversation: Option<String>,
    pub turn: Option<String>,
    pub execution: Option<String>,
    pub runtime: Option<String>,
    pub because: Option<String>,
    pub caused_by: Option<String>,
    pub about: Stored,
    pub detail: Stored,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted: Option<DeletedMark>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_material: Option<String>,
    /// How its execution was launched, where the record holds that execution's start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
}

/// The answer's one row: `matched` is every act the filters kept, beside the page returned.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HistoryPage {
    pub acts: Vec<ActRow>,
    pub matched: u64,
    pub not_returned: u64,
    /// `before` named no act these filters keep: the door refuses, saying so.
    #[serde(skip)]
    pub before_unknown: bool,
}

/// `if conversation:`: an empty filter is no filter.
fn given(filter: &Option<String>) -> Option<&str> {
    filter.as_deref().filter(|value| !value.is_empty())
}

impl ReadOp for History {
    type Args = HistoryArgs;
    type Row = HistoryPage;

    const NAME: &'static str = "history";
    /// The position, the acts, the actors' aliases, and for acts about an artifact what produced
    /// it, the results of those runs, and how the Conversation and Turns concerned now read.
    const BUDGET: Budget = Budget {
        statements: 5 + 2 * STATEMENTS,
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<HistoryArgs>,
    ) -> Result<ReadAnswer<HistoryPage>, OpError> {
        let as_of = scope.position();
        let limit = request.limit.unwrap_or(DEFAULT_LIMIT);
        if limit > History::MOST {
            return Err(python_says("a limit over what one read returns here"));
        }
        let limit = limit as usize;
        let args = &request.args;
        let participant = given(&args.participant);
        let (conversation, turn) = (given(&args.conversation), given(&args.turn));
        let (work, execution) = (given(&args.work), given(&args.execution));
        let before = given(&args.before);
        // With `work` or `execution`, that statement scopes the read and the other filters narrow
        // it row by row (Python: the same filters in its statement, or on the work's acts).
        let narrowed = work.is_some() || execution.is_some();
        let (statement, params): (&'static str, Vec<Param<'_>>) = match (work, execution) {
            (Some(work), _) => (OF_WORK, vec![Param::Text(work)]),
            (None, Some(execution)) => (OF_EXECUTION, vec![Param::Text(execution)]),
            (None, None) => match (conversation, turn) {
                (None, None) => match participant {
                    Some(actor) => (BY_ACTOR, vec![Param::Text(actor)]),
                    None => (ALL, Vec::new()),
                },
                (Some(conversation), None) => (IN_CONVERSATION, vec![Param::Text(conversation)]),
                (None, Some(turn)) => (ON_TURN, vec![Param::Text(turn)]),
                (Some(conversation), Some(turn)) => (
                    IN_CONVERSATION_ON_TURN,
                    vec![Param::Text(conversation), Param::Text(turn)],
                ),
            },
        };

        let mut acts: Vec<Act> = Vec::new();
        let mut matched = 0u64;
        let mut older = 0u64;
        let mut passed = before.is_none();
        let mut unreadable = false;
        scope.query(statement, &params, &mut |row| {
            // Python decodes every act of a work it read before narrowing it.
            if work.is_some() {
                unreadable |= !matches!(row.value(COLUMNS)?, Value::Integer(1));
            }
            // Python reads the actor's acts only (`actor=` in its statement), so an act of anybody
            // else is never handed to `json.loads`, and can't make the answer Python's to say.
            if let Some(wanted) = participant
                && text(row, 3)?.as_deref() != Some(wanted)
            {
                return Ok(Flow::Continue);
            }
            if narrowed
                && ((conversation.is_some() && text(row, 4)?.as_deref() != conversation)
                    || (turn.is_some() && text(row, 5)?.as_deref() != turn)
                    // `work` and `execution` together: that run's acts within the work.
                    || (work.is_some()
                        && execution.is_some()
                        && text(row, 6)?.as_deref() != execution))
            {
                return Ok(Flow::Continue);
            }
            unreadable |= !matches!(row.value(COLUMNS)?, Value::Integer(1));
            matched += 1;
            if !passed {
                passed = text(row, 0)?.as_deref() == before;
                return Ok(Flow::Continue);
            }
            if acts.len() < limit {
                acts.push(Act::read(row, 0)?);
            } else {
                older += 1;
            }
            Ok(Flow::Continue)
        })?;
        if unreadable {
            return Err(python_says("an act this can't read"));
        }
        if !passed {
            return Ok(ReadAnswer {
                rows: vec![HistoryPage {
                    acts: Vec::new(),
                    matched,
                    not_returned: 0,
                    before_unknown: true,
                }],
                as_of,
                more: None,
                not_searched: Vec::new(),
            });
        }

        let mut actors: Vec<Id> = acts
            .iter()
            .filter_map(|a| a.actor.clone().filter(|actor| !actor.is_empty()))
            .map(Id)
            .collect();
        actors.sort();
        actors.dedup();
        let seen = mentis_rules::reads(scope, &actors, Versioned::Participants)?;

        // The artifacts each row is about, in its order, the first marked being the one it says.
        let mut about: Vec<Vec<String>> = Vec::with_capacity(acts.len());
        let mut artifacts: Vec<String> = Vec::new();
        for act in &acts {
            let mut here = Vec::new();
            for item in act.about_items()? {
                if let Some(text) = item.string()?
                    && text.starts_with("adm-")
                {
                    artifacts.push(text.clone());
                    here.push(text);
                }
            }
            about.push(here);
        }
        let marks = deleted_marks(scope, &artifacts)?;
        let launched = launches(scope, &acts)?;

        let mut rows = Vec::with_capacity(acts.len());
        for (act, artifacts) in acts.iter().zip(about) {
            let actor_alias = match act.actor.as_deref().filter(|actor| !actor.is_empty()) {
                None => None,
                Some(actor) => {
                    let id = Id(actor.to_owned());
                    Some(
                        mentis_rules::alias_of(seen.get(&id), &id)
                            .ok_or_else(|| python_says("an actor this can't read"))?,
                    )
                }
            };
            let mark = artifacts
                .iter()
                .find_map(|artifact| marks.get(artifact).map(|mark| (artifact, mark)));
            rows.push(ActRow {
                id: act.id.clone(),
                act: act.act.clone(),
                at: act.at,
                actor: act.actor.clone(),
                actor_alias,
                conversation: act.conversation.clone(),
                turn: act.turn.clone(),
                execution: act.execution.clone(),
                runtime: act.runtime.clone(),
                because: act.because.clone(),
                caused_by: act.caused_by.clone(),
                about: act.about()?.clone(),
                detail: act.detail()?.clone(),
                deleted: mark.map(|(_, mark)| mark.clone()),
                deleted_material: mark.map(|(artifact, _)| artifact.clone()),
                provenance: act
                    .execution
                    .as_deref()
                    .and_then(|execution| launched.get(execution).copied()),
            });
        }
        Ok(ReadAnswer {
            rows: vec![HistoryPage {
                acts: rows,
                matched,
                not_returned: older,
                before_unknown: false,
            }],
            as_of,
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// `_launches`: each execution these acts name whose start the record holds, as it was launched
/// (a session's start wins over a run's, as Python's read lets it). One statement, or none.
fn launches(
    scope: &mut dyn ReadScope,
    acts: &[Act],
) -> Result<HashMap<String, Provenance>, OpError> {
    let mut executions: Vec<&str> = acts
        .iter()
        .filter_map(|act| act.execution.as_deref())
        .filter(|execution| !execution.is_empty())
        .collect();
    executions.sort_unstable();
    executions.dedup();
    let mut out = HashMap::new();
    if executions.is_empty() {
        return Ok(out);
    }
    let asked = mentis_rules::id_list(executions.into_iter());
    scope.query(LAUNCHES, &[Param::Text(&asked)], &mut |row| {
        if let (Some(execution), Some(act)) = (text(row, 0)?, text(row, 1)?) {
            if act == "execution-started" {
                out.entry(execution).or_insert(DISPATCHED);
            } else {
                out.insert(execution, NATIVE_CLI);
            }
        }
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

/// `_deletion`: the record of an entry that now reads as deleted.
fn deletion(seen: &HashMap<Id, Seen>, reference: &str) -> Result<Option<DeletedMark>, OpError> {
    let Some(entry) = seen.get(&Id(reference.to_owned())) else {
        return Ok(None);
    };
    if entry.reading.python_says {
        return Err(python_says("an entry this can't read"));
    }
    let Some(deleted) = &entry.reading.deleted else {
        return Ok(None);
    };
    let what = match entry.kind.as_deref() {
        Some("contribution") => "turn".to_owned(),
        Some(kind) => kind.to_owned(),
        None => "entry".to_owned(),
    };
    Ok(Some(DeletedMark {
        what,
        reference: reference.to_owned(),
        when: deleted.at,
        by: deleted.by.as_ref().map(|by| by.0.clone()),
    }))
}

/// `artifacts.deleted_from` of each artifact, those it marks only. Two statements and one read of
/// what they name, or nothing for no artifacts.
fn deleted_marks(
    scope: &mut dyn ReadScope,
    artifacts: &[String],
) -> Result<HashMap<String, DeletedMark>, OpError> {
    let mut marks = HashMap::new();
    if artifacts.is_empty() {
        return Ok(marks);
    }
    let asked = mentis_rules::id_list(artifacts.iter().map(String::as_str));
    let mut made: HashMap<String, Act> = HashMap::new();
    scope.query(PRODUCING, &[Param::Text(&asked)], &mut |row| {
        if let Some(artifact) = text(row, 0)? {
            let act = Act::read(row, 1)?;
            made.entry(artifact).or_insert(act);
        }
        Ok(Flow::Continue)
    })?;
    made.retain(|_, act| act.is(RETURNED) || act.is(SUBMITTED));
    if made.is_empty() {
        return Ok(marks);
    }

    let mut executions: Vec<&str> = made
        .values()
        .filter(|act| act.is(RETURNED))
        .filter_map(|act| act.execution.as_deref())
        .filter(|execution| !execution.is_empty())
        .collect();
    executions.sort_unstable();
    executions.dedup();
    let mut results: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
    if !executions.is_empty() {
        let asked = mentis_rules::id_list(executions.iter().copied());
        scope.query(RESULTS, &[Param::Text(&asked)], &mut |row| {
            // A result whose start the record doesn't hold counts for nothing.
            if let (Some(execution), Some(turn), Some(_)) =
                (text(row, 0)?, text(row, 1)?, text(row, 3)?)
                && !turn.is_empty()
            {
                results
                    .entry(execution)
                    .or_default()
                    .push((turn, text(row, 2)?));
            }
            Ok(Flow::Continue)
        })?;
    }

    // Every Turn that carried it, in `deleted_from`'s order.
    let mut carriers: HashMap<&str, Vec<String>> = HashMap::new();
    let mut named: Vec<Id> = Vec::new();
    for (artifact, act) in &made {
        let mut here = Vec::new();
        here.extend(act.turn.clone());
        if act.is(RETURNED)
            && let Some(execution) = act.execution.as_deref()
        {
            for (turn, started_by) in results.get(execution).map_or(&[][..], Vec::as_slice) {
                if *started_by == act.caused_by {
                    here.push(turn.clone());
                }
            }
        }
        here.retain(|turn| !turn.is_empty());
        let mut unique = Vec::with_capacity(here.len());
        for turn in here {
            if !unique.contains(&turn) {
                unique.push(turn);
            }
        }
        named.extend(unique.iter().cloned().map(Id));
        if let Some(conversation) = act.conversation.as_deref().filter(|c| !c.is_empty()) {
            named.push(Id(conversation.to_owned()));
        }
        carriers.insert(artifact, unique);
    }
    named.sort();
    named.dedup();
    let seen = mentis_rules::reads(scope, &named, Versioned::All)?;

    for (artifact, act) in &made {
        if let Some(conversation) = act.conversation.as_deref().filter(|c| !c.is_empty())
            && let Some(gone) = deletion(&seen, conversation)?
        {
            marks.insert(artifact.clone(), gone);
            continue;
        }
        let turns = &carriers[artifact.as_str()];
        if turns.is_empty() {
            continue;
        }
        let mut any_live = false;
        for turn in turns {
            let Some(entry) = seen.get(&Id(turn.clone())) else {
                continue;
            };
            if entry.reading.python_says {
                return Err(python_says("a Turn this can't read"));
            }
            any_live |= entry.reading.deleted.is_none();
        }
        if !any_live && let Some(gone) = deletion(&seen, &turns[0])? {
            marks.insert(artifact.clone(), gone);
        }
    }
    Ok(marks)
}
