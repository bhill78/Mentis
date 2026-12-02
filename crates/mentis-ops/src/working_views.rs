//! Scoped working views (`MIGRATION-PLAN.md`, "Scoped retrieval and incremental working views").
//!
//! A **working view** is a read model keyed by a scope (a conversation, a participant's
//! needs-you, a request's lineage, a Magnet), holding the `operational.seq` position it reflects.
//! On access it reads only the acts since that position that touch its scope, through the record's
//! indexes (`idx_operational_conversation (conversation, seq)`, `idx_operational_execution`, the
//! unique `id`), and never unrelated history. Every client of one scope shares one view, memory is
//! bounded ([`Registry::new`]'s `most`), and an evicted view is rebuilt from the record.
//!
//! **Authority is never served from a view.** Grants, consent, owner stop and erasure are checked
//! against the record at the current position by whoever decides them; a view holds none of them,
//! and what it says is only ever presented, with its position.
//!
//! [`OpenRuns`] is the first view: a conversation's open runs, by `Conversations.open_runs`'s one
//! rule (`closed_starts`) applied to the whole record, read incrementally.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::sync::{Arc, Mutex};

use mentis_record::{Flow, Param, ReadScope, Value};

use crate::OpError;

/// What a view is built and brought up to date by.
pub trait View: Send + 'static {
    type Scope: Clone + Eq + Hash + Send + Sync + std::fmt::Debug + 'static;

    /// An empty view of `scope`, at position 0.
    fn empty(scope: &Self::Scope) -> Self;

    /// Read what touches `scope` after `since` (exclusive), by index, within `read`. The view then
    /// reflects `read.position().operational`.
    fn refresh(
        &mut self,
        scope: &Self::Scope,
        read: &mut dyn ReadScope,
        since: u64,
    ) -> Result<(), OpError>;
}

struct Held<V> {
    position: u64,
    view: V,
}

struct Kept<V: View> {
    #[allow(clippy::type_complexity)]
    views: HashMap<V::Scope, (u64, Arc<Mutex<Held<V>>>)>,
    used: u64,
}

/// Views of one kind, by scope, at most `most` of them: the least recently used goes first.
pub struct Registry<V: View> {
    most: usize,
    kept: Mutex<Kept<V>>,
}

impl<V: View> Registry<V> {
    pub fn new(most: usize) -> Self {
        Self {
            most: most.max(1),
            kept: Mutex::new(Kept {
                views: HashMap::new(),
                used: 0,
            }),
        }
    }

    /// How many views are held now.
    pub fn len(&self) -> usize {
        self.kept
            .lock()
            .expect("no panic is held across this")
            .views
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn held(&self, scope: &V::Scope) -> Arc<Mutex<Held<V>>> {
        let mut kept = self.kept.lock().expect("no panic is held across this");
        kept.used += 1;
        let used = kept.used;
        if let Some((at, held)) = kept.views.get_mut(scope) {
            *at = used;
            return held.clone();
        }
        if kept.views.len() >= self.most
            && let Some(oldest) = kept
                .views
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(scope, _)| scope.clone())
        {
            kept.views.remove(&oldest);
        }
        let held = Arc::new(Mutex::new(Held {
            position: 0,
            view: V::empty(scope),
        }));
        kept.views.insert(scope.clone(), (used, held.clone()));
        held
    }

    /// `scope`'s view, brought up to `read`'s position, then given to `look` with the position it
    /// reflects. Two callers of one scope share the view and one refresh. A view never goes back:
    /// a scope older than what it reflects reads it as it is.
    pub fn with<R>(
        &self,
        scope: &V::Scope,
        read: &mut dyn ReadScope,
        look: impl FnOnce(&V, u64) -> R,
    ) -> Result<R, OpError> {
        let held = self.held(scope);
        let mut held = held.lock().expect("no panic is held across this");
        let now = read.position().operational;
        if now > held.position {
            let since = held.position;
            held.view.refresh(scope, read, since)?;
            held.position = now;
        }
        Ok(look(&held.view, held.position))
    }
}

/// `RUN_START`.
pub const RUN_START: &str = "execution-started";
/// `RUN_ENDS`: an end of any of these closes a run as `closed_starts` says.
pub const RUN_ENDS: [&str; 3] = ["result-returned", "delivery-failed", "result-recovered"];

/// One open run's start act, as far as a view of open runs holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenStart {
    pub seq: u64,
    pub id: String,
    pub actor: String,
    pub execution: String,
    pub turn: Option<String>,
    pub caused_by: Option<String>,
}

/// A conversation's open runs: starts in it that no end has closed, where an end closes a start
/// it names (`caused_by`, on the same handle) and every earlier start on its handle.
#[derive(Debug, Default)]
pub struct OpenRuns {
    open: BTreeMap<u64, OpenStart>,
}

/// The starts in one conversation after a position, by `idx_operational_conversation` (`+act`: never
/// by 0003's act index, which would read every start there is).
pub const STARTS_SINCE: &str = "SELECT seq, id, actor, execution, turn, caused_by FROM operational \
     WHERE conversation = ?1 AND seq > ?2 AND +act = 'execution-started' ORDER BY seq";
/// The ends on one handle after a position, by `idx_operational_execution`.
pub const ENDS_ON_SINCE: &str = "SELECT seq, caused_by FROM operational \
     WHERE execution = ?1 AND seq > ?2 \
     AND act IN ('result-returned','delivery-failed','result-recovered') ORDER BY seq";
/// One act's place and handle, by the unique `id`.
pub const ACT_PLACE: &str = "SELECT seq, execution, act FROM operational WHERE id = ?1";

/// Every start and end after a position, by the primary key: `SEARCH ... (rowid>?)`.
pub const RUN_ACTS_SINCE: &str = "SELECT seq, id, act, actor, execution, turn, caused_by FROM operational \
     WHERE seq > ?1 AND act IN ('execution-started','result-returned','delivery-failed','result-recovered') \
     ORDER BY seq";

/// Expectations recorded in one Conversation after a position. `+act` deliberately preserves the
/// Conversation/sequence access path: a current-work view must never visit expectations belonging
/// to unrelated Conversations merely because they share an act name.
pub const CONVERSATION_WORK_SINCE: &str = "SELECT seq, id, at, actor, turn, caused_by, detail FROM operational \
     WHERE conversation = ?1 AND seq > ?2 AND +act = 'expectation-recorded' ORDER BY seq";

/// The durable identity of one possible current-work item. Projection of its changing state is
/// layered on this kept, write-ordered set; the set itself is enough to prove that a Conversation
/// has never recorded work, without manufacturing an empty answer from a broad history scan.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordedWork {
    pub seq: u64,
    pub id: String,
    pub at: f64,
    pub actor: Option<String>,
    pub turn: Option<String>,
    pub caused_by: Option<String>,
    pub detail: Option<String>,
}

/// Work ever recorded in one Conversation, kept incrementally at the operational position.
///
/// This is intentionally the substrate of CurrentWork rather than a claim that every recorded
/// expectation is still outstanding. An empty view is a complete current answer; a non-empty view
/// must be projected through the work-state rules before it can be presented as outstanding.
#[derive(Debug, Default)]
pub struct ConversationWork {
    recorded: BTreeMap<u64, RecordedWork>,
}

impl ConversationWork {
    pub fn recorded(&self) -> impl Iterator<Item = &RecordedWork> {
        self.recorded.values()
    }

    pub fn snapshot(&self) -> Vec<RecordedWork> {
        self.recorded.values().cloned().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.recorded.is_empty()
    }

    pub fn len(&self) -> usize {
        self.recorded.len()
    }
}

impl View for ConversationWork {
    type Scope = String;

    fn empty(_scope: &Self::Scope) -> Self {
        Self::default()
    }

    fn refresh(
        &mut self,
        conversation: &Self::Scope,
        read: &mut dyn ReadScope,
        since: u64,
    ) -> Result<(), OpError> {
        let mut rows = Vec::new();
        read.query(
            CONVERSATION_WORK_SINCE,
            &[
                Param::Text(conversation),
                Param::Integer(i64::try_from(since).unwrap_or(i64::MAX)),
            ],
            &mut |row| {
                rows.push(RecordedWork {
                    seq: seq_of(row.value(0)?),
                    id: text(row.value(1)?).unwrap_or_default(),
                    at: match row.value(2)? {
                        Value::Real(at) => at,
                        Value::Integer(at) => at as f64,
                        _ => 0.0,
                    },
                    actor: text(row.value(3)?),
                    turn: text(row.value(4)?),
                    caused_by: text(row.value(5)?),
                    detail: text(row.value(6)?),
                });
                Ok(Flow::Continue)
            },
        )?;
        for work in rows {
            self.recorded.insert(work.seq, work);
        }
        Ok(())
    }
}

/// The record's open runs, everywhere: `Conversations.open_runs`, whose `closed_starts` it applies
/// to each start and end as it comes. One statement per refresh, reading only what came after its
/// position, by the primary key; nothing when nothing moved. The first build reads every start and
/// end there is, once per process (or per eviction): that is the explicit exception, said when it
/// happens.
///
/// Every start's place is kept (its seq and handle), open or not, since a later end names its
/// start; that grows with the runs ever started (a few bytes each), not with the record.
///
/// The same pass keeps the newest [`ENDS_KEPT`] ends, so the working surface's recently ended
/// runs (`working`'s `history(act=RUN_ENDS, newest_first=True, limit=recent * 3)`) are read from
/// the view and never by a pass over the whole table.
#[derive(Debug, Default)]
pub struct AllOpenRuns {
    open: BTreeMap<u64, OpenStart>,
    places: HashMap<String, (u64, String)>,
    /// Per handle, the furthest mark an end has set (`closed_starts`' `latest`).
    latest: HashMap<String, u64>,
    /// The newest ends, oldest first, at most [`ENDS_KEPT`].
    ends: VecDeque<RunEnd>,
    /// Starts recorded with no handle: never open by `closed_starts`, still runs' starts.
    unhandled: HashSet<String>,
}

/// How many ends the view keeps: `RECENT_ENDED * 3`, what `working` reads to find six runs.
pub const ENDS_KEPT: usize = 18;

/// One end act, as the view keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunEnd {
    pub seq: u64,
    pub id: String,
    pub caused_by: Option<String>,
}

impl AllOpenRuns {
    pub fn starts(&self) -> impl Iterator<Item = &OpenStart> {
        self.open.values()
    }

    pub fn len(&self) -> usize {
        self.open.len()
    }

    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// The newest ends, newest first: `history(act=RUN_ENDS, newest_first=True, limit=ENDS_KEPT)`.
    pub fn newest_ends(&self) -> impl Iterator<Item = &RunEnd> {
        self.ends.iter().rev()
    }

    /// Whether `id` is a run's start act (`_act(id)["act"] == RUN_START`).
    pub fn is_start(&self, id: &str) -> bool {
        self.places.contains_key(id) || self.unhandled.contains(id)
    }

    /// `working`'s recently ended runs: of the newest [`ENDS_KEPT`] ends, newest first, those that
    /// name a run's start (an end of a dispatch that failed before any run started is not a run),
    /// at most `most`. Each with the start it names.
    pub fn recently_ended(&self, most: usize) -> Vec<(&RunEnd, &str)> {
        self.newest_ends()
            .filter_map(|end| {
                let start = end.caused_by.as_deref()?;
                self.is_start(start).then_some((end, start))
            })
            .take(most)
            .collect()
    }
}

impl View for AllOpenRuns {
    type Scope = ();

    fn empty(_scope: &()) -> Self {
        Self::default()
    }

    fn refresh(
        &mut self,
        _scope: &(),
        read: &mut dyn ReadScope,
        since: u64,
    ) -> Result<(), OpError> {
        if since == 0 {
            eprintln!(
                "working view: building the record's open runs from every start and end (once)"
            );
        }
        let mut acts = Vec::new();
        read.query(
            RUN_ACTS_SINCE,
            &[Param::Integer(i64::try_from(since).unwrap_or(i64::MAX))],
            &mut |row| {
                acts.push((
                    seq_of(row.value(0)?),
                    text(row.value(1)?).unwrap_or_default(),
                    row.value(2)?.text() == Some(RUN_START),
                    text(row.value(3)?).unwrap_or_default(),
                    text(row.value(4)?),
                    text(row.value(5)?),
                    text(row.value(6)?),
                ));
                Ok(Flow::Continue)
            },
        )?;
        for (seq, id, is_start, actor, execution, turn, caused_by) in acts {
            if !is_start {
                if self.ends.len() == ENDS_KEPT {
                    self.ends.pop_front();
                }
                self.ends.push_back(RunEnd {
                    seq,
                    id: id.clone(),
                    caused_by: caused_by.clone(),
                });
            }
            let Some(execution) = execution else {
                // `closed_starts` knows a start only by a handle of its own, so a start with none
                // is never closed: `open_runs` lists it open for good, and so does this.
                if is_start {
                    self.unhandled.insert(id.clone());
                    self.open.insert(
                        seq,
                        OpenStart {
                            seq,
                            id,
                            actor,
                            execution: String::new(),
                            turn,
                            caused_by,
                        },
                    );
                }
                continue;
            };
            if is_start {
                self.places.insert(id.clone(), (seq, execution.clone()));
                // An end already further on, on this handle, closed it before it was read.
                if self.latest.get(&execution).is_none_or(|last| seq >= *last) {
                    self.open.insert(
                        seq,
                        OpenStart {
                            seq,
                            id,
                            actor,
                            execution,
                            turn,
                            caused_by,
                        },
                    );
                }
                continue;
            }
            let own = caused_by
                .as_ref()
                .and_then(|cause| self.places.get(cause).cloned());
            let mark = own.as_ref().map_or(seq, |(at, _)| *at);
            let named = own
                .as_ref()
                .filter(|(_, handle)| *handle == execution)
                .map(|(at, _)| *at);
            let held = self.latest.entry(execution.clone()).or_insert(mark);
            *held = (*held).max(mark);
            self.open.retain(|at, start| {
                start.execution != execution || !(named == Some(*at) || *at < mark)
            });
        }
        Ok(())
    }
}

fn text(value: Value<'_>) -> Option<String> {
    value
        .text()
        .map(str::to_owned)
        .filter(|text| !text.is_empty())
}

fn seq_of(value: Value<'_>) -> u64 {
    value
        .integer()
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0)
}

impl OpenRuns {
    /// The open starts, oldest first.
    pub fn starts(&self) -> impl Iterator<Item = &OpenStart> {
        self.open.values()
    }

    pub fn len(&self) -> usize {
        self.open.len()
    }

    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }
}

impl View for OpenRuns {
    type Scope = String;

    fn empty(_scope: &String) -> Self {
        Self::default()
    }

    fn refresh(
        &mut self,
        conversation: &String,
        read: &mut dyn ReadScope,
        since: u64,
    ) -> Result<(), OpError> {
        // 1. The starts recorded in this conversation since.
        let since_param = i64::try_from(since).unwrap_or(i64::MAX);
        let mut new = Vec::new();
        read.query(
            STARTS_SINCE,
            &[Param::Text(conversation), Param::Integer(since_param)],
            &mut |row| {
                let execution = text(row.value(3)?);
                if let (Some(id), Some(execution)) = (text(row.value(1)?), execution) {
                    new.push(OpenStart {
                        seq: seq_of(row.value(0)?),
                        id,
                        actor: text(row.value(2)?).unwrap_or_default(),
                        execution,
                        turn: text(row.value(4)?),
                        caused_by: text(row.value(5)?),
                    });
                }
                Ok(Flow::Continue)
            },
        )?;
        let fresh: HashSet<u64> = new.iter().map(|start| start.seq).collect();
        for start in new {
            self.open.insert(start.seq, start);
        }
        // 2. On each handle with an open start, the ends since that could close one: after `since`
        //    for a start already held (what came before was applied then), after the start itself
        //    for a new one (no end before a start closes it).
        let mut lower: HashMap<String, u64> = HashMap::new();
        for start in self.open.values() {
            let from = if fresh.contains(&start.seq) {
                start.seq
            } else {
                since
            };
            lower
                .entry(start.execution.clone())
                .and_modify(|at| *at = (*at).min(from))
                .or_insert(from);
        }
        let mut handles: Vec<(String, u64)> = lower.into_iter().collect();
        handles.sort();
        for (execution, from) in handles {
            let mut ends = Vec::new();
            read.query(
                ENDS_ON_SINCE,
                &[
                    Param::Text(&execution),
                    Param::Integer(i64::try_from(from).unwrap_or(i64::MAX)),
                ],
                &mut |row| {
                    ends.push((seq_of(row.value(0)?), text(row.value(1)?)));
                    Ok(Flow::Continue)
                },
            )?;
            for (end_seq, names) in ends {
                // Its own start, wherever it was recorded: its place marks how far the end closes.
                let own = match names {
                    Some(cause) => match self.open.values().find(|s| s.id == cause) {
                        Some(start) => Some((start.seq, start.execution.clone(), true)),
                        None => {
                            let mut found = None;
                            read.query(ACT_PLACE, &[Param::Text(&cause)], &mut |row| {
                                found = Some((
                                    seq_of(row.value(0)?),
                                    text(row.value(1)?).unwrap_or_default(),
                                    row.value(2)?.text() == Some(RUN_START),
                                ));
                                Ok(Flow::Stop)
                            })?;
                            found
                        }
                    },
                    None => None,
                };
                // `closed_starts` knows a start only by a handle of its own.
                let (mark, named) = match &own {
                    Some((seq, own_execution, true)) if !own_execution.is_empty() => {
                        (*seq, (*own_execution == execution).then_some(*seq))
                    }
                    _ => (end_seq, None),
                };
                self.open.retain(|seq, start| {
                    start.execution != execution || !(named == Some(*seq) || *seq < mark)
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mentis_record::{Position, RecordError, Row};

    /// A scope over rows held in memory, answering the three statements as SQLite would.
    #[allow(clippy::type_complexity)]
    struct Rows {
        rows: Vec<(
            u64,
            &'static str,
            &'static str,
            &'static str,
            Option<&'static str>,
            Option<&'static str>,
        )>,
        position: u64,
        statements: u32,
    }

    struct One<'a>(Vec<Value<'a>>);

    impl Row for One<'_> {
        fn column_count(&self) -> usize {
            self.0.len()
        }

        fn value(&self, column: usize) -> Result<Value<'_>, RecordError> {
            Ok(self.0[column])
        }
    }

    impl ReadScope for Rows {
        fn position(&self) -> Position {
            Position {
                entry: 0,
                operational: self.position,
                delivery: 0,
            }
        }

        fn query(
            &mut self,
            sql: &'static str,
            params: &[Param<'_>],
            each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
        ) -> Result<(), RecordError> {
            self.statements += 1;
            let int = |at: usize| match params[at] {
                Param::Integer(n) => n as u64,
                _ => unreachable!(),
            };
            let txt = |at: usize| match params[at] {
                Param::Text(t) => t,
                _ => unreachable!(),
            };
            let seen: Vec<_> = self.rows.iter().filter(|r| r.0 <= self.position).collect();
            for (seq, id, act, execution, conversation, caused_by) in seen {
                let row = if sql == CONVERSATION_WORK_SINCE {
                    (*conversation == Some(txt(0))
                        && *seq > int(1)
                        && *act == "expectation-recorded")
                        .then(|| {
                            vec![
                                Value::Integer(*seq as i64),
                                Value::Text(id.as_bytes()),
                                Value::Real(*seq as f64),
                                Value::Text(b"ent-actor"),
                                Value::Null,
                                Value::Null,
                                Value::Text(br#"{"expects":"result"}"#),
                            ]
                        })
                } else if sql == STARTS_SINCE {
                    (*conversation == Some(txt(0)) && *seq > int(1) && *act == RUN_START).then(
                        || {
                            vec![
                                Value::Integer(*seq as i64),
                                Value::Text(id.as_bytes()),
                                Value::Text(b"ent-actor"),
                                Value::Text(execution.as_bytes()),
                                Value::Null,
                                Value::Null,
                            ]
                        },
                    )
                } else if sql == ENDS_ON_SINCE {
                    (*execution == txt(0) && *seq > int(1) && RUN_ENDS.contains(act)).then(|| {
                        vec![
                            Value::Integer(*seq as i64),
                            caused_by.map_or(Value::Null, |c| Value::Text(c.as_bytes())),
                        ]
                    })
                } else {
                    (*id == txt(0)).then(|| {
                        vec![
                            Value::Integer(*seq as i64),
                            Value::Text(execution.as_bytes()),
                            Value::Text(act.as_bytes()),
                        ]
                    })
                };
                if let Some(row) = row
                    && each(&One(row))? == Flow::Stop
                {
                    break;
                }
            }
            Ok(())
        }

        fn statements(&self) -> u32 {
            self.statements
        }
    }

    fn open_ids(
        registry: &Registry<OpenRuns>,
        scope: &mut Rows,
        conversation: &str,
    ) -> Vec<String> {
        registry
            .with(&conversation.to_owned(), scope, |view, _| {
                view.starts().map(|s| s.id.clone()).collect()
            })
            .unwrap()
    }

    #[test]
    fn a_view_reads_only_what_came_since_and_closes_as_closed_starts_does() {
        let mut scope = Rows {
            rows: vec![
                (1, "opr-a", RUN_START, "inst-1", Some("c1"), None),
                (2, "opr-b", RUN_START, "inst-2", Some("c1"), None),
                (3, "opr-x", RUN_START, "inst-3", Some("c2"), None),
                (
                    4,
                    "end-a",
                    "result-returned",
                    "inst-1",
                    Some("c1"),
                    Some("opr-a"),
                ),
                // A later run on handle 2, in another conversation, ends: it closes opr-b too.
                (5, "opr-b2", RUN_START, "inst-2", Some("c2"), None),
                (
                    6,
                    "end-b2",
                    "delivery-failed",
                    "inst-2",
                    Some("c2"),
                    Some("opr-b2"),
                ),
                (7, "opr-c", RUN_START, "inst-1", Some("c1"), None),
            ],
            position: 3,
            statements: 0,
        };
        let registry = Registry::<OpenRuns>::new(8);
        assert_eq!(open_ids(&registry, &mut scope, "c1"), ["opr-a", "opr-b"]);
        scope.position = 4;
        assert_eq!(open_ids(&registry, &mut scope, "c1"), ["opr-b"]);
        scope.position = 7;
        assert_eq!(open_ids(&registry, &mut scope, "c1"), ["opr-c"]);
        let before = scope.statements;
        assert_eq!(open_ids(&registry, &mut scope, "c1"), ["opr-c"]);
        assert_eq!(scope.statements, before, "nothing moved: nothing is read");
        assert_eq!(registry.len(), 1, "one view, shared");
    }

    #[test]
    fn the_registry_is_bounded_and_an_evicted_view_is_rebuilt_alike() {
        let mut scope = Rows {
            rows: vec![
                (1, "opr-a", RUN_START, "inst-1", Some("c1"), None),
                (2, "opr-b", RUN_START, "inst-2", Some("c2"), None),
            ],
            position: 2,
            statements: 0,
        };
        let registry = Registry::<OpenRuns>::new(1);
        assert_eq!(open_ids(&registry, &mut scope, "c1"), ["opr-a"]);
        assert_eq!(open_ids(&registry, &mut scope, "c2"), ["opr-b"]);
        assert_eq!(registry.len(), 1);
        assert_eq!(open_ids(&registry, &mut scope, "c1"), ["opr-a"]);
    }

    #[test]
    fn conversation_work_is_kept_by_scope_and_only_reads_new_expectations() {
        let mut scope = Rows {
            rows: vec![
                (1, "exp-a", "expectation-recorded", "", Some("c1"), None),
                (2, "said", "turn-said", "", Some("c1"), None),
                (3, "exp-x", "expectation-recorded", "", Some("c2"), None),
                (4, "exp-b", "expectation-recorded", "", Some("c1"), None),
            ],
            position: 2,
            statements: 0,
        };
        let registry = Registry::<ConversationWork>::new(8);
        let conversation = "c1".to_owned();
        let ids = registry
            .with(&conversation, &mut scope, |view, _| {
                view.recorded()
                    .map(|work| work.id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(ids, ["exp-a"]);

        scope.position = 4;
        let ids = registry
            .with(&conversation, &mut scope, |view, _| {
                view.recorded()
                    .map(|work| work.id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(ids, ["exp-a", "exp-b"]);
        let before = scope.statements;
        registry.with(&conversation, &mut scope, |_, _| ()).unwrap();
        assert_eq!(scope.statements, before, "nothing moved: nothing is read");
    }
}
