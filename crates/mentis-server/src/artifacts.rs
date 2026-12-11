//! `read_artifact` and `return_artifact` as the agent door answers them: `worker._operate`'s two
//! branches, `worker._artifact_bytes`, `mentis.artifacts` (`hold`, `describe`, `treatment`,
//! `reachable`, `available` and the reach rules under them) and `mentis.spine.held`'s `put`, byte
//! for byte, on the M2 writer (M3).
//!
//! **Reach is read from the record inside the writer's transaction,** never from a view: what a run
//! may read is decided where the supply act is written. Every read is a point read by an indexed
//! column (`operational.id`, `caused_by`, `turn`, `execution`; `entry.id`, `link_to`), scoped to the
//! request's own line, its Turns and the artifact asked for (`STATEMENTS`, planned by
//! `tests/door_query_plans.rs`).
//!
//! **What this can't be sure Python would say, it forwards before writing anything,** and before a
//! byte is put in `artifacts/`:
//! - a Magnet, session or Quick Ask grant at the door (the mirror holds none of their reach), though
//!   the Quick Ask reach is here for when it does ([`quick_reach`]);
//! - an asking Turn carrying an object reference whose address was not read ahead of the job
//!   (`objectref.for_request`; the door and dispatch read them first), a request that declared
//!   it waits on other work (`awaited_returns`, whose continuation line reads authority), a
//!   `draws-on` link that could offer the artifact (the grant's `delivered` is not mirrored);
//! - a person's attachment no longer on the Turn it came in on (Python then reads every Turn of the
//!   Conversation for another);
//! - a question of a decision form, base64 Python's decoder reads its own way, a held blob that
//!   doesn't hash to its name, a value of a type Python would spell with `str()`.

use std::collections::{HashMap, HashSet};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use mentis_ops::rules;
use mentis_ops::rules::permitted::TRANSIENT_SCOPE;
use mentis_record::pyjson::{self, Py};
use mentis_record::write::opkeys::{self, Call, Keyed};
use mentis_record::write::{ActRecord, EntryRecord, Txn, WriteError};
use mentis_record::{Flow, Id, Param, Position, ReadScope, RecordError, Row, Value};
use sha2::{Digest, Sha256};

use crate::leases::{Answer, Forward, is_py_space, plain_refusal, structured};

/// The ops this answers.
pub const MOVED: [&str; 2] = ["read_artifact", "return_artifact"];

/// The write of a Magnet's one exchange (`scope.EXCHANGE_WRITES`) this module answers for a
/// Magnet-scoped grant too, confined first inside its op key (`magnet_scope::decide`).
pub const MAGNET_SERVED: [&str; 1] = ["return_artifact"];

const PARTICIPATES_IN: &str = "participates-in";
const IN_CONVERSATION: &str = "in-conversation";
const RETURNED: &str = "artifact-returned";
const SUBMITTED: &str = "artifact-submitted";
const SUPPLIED: &str = "artifact-supplied";
const RESTRICTED: &str = "work-restricted";
const EXPECTATION: &str = "expectation-recorded";
/// What ends a run, naming its start (`caused_by`): what [`Contribution`] counts a run ended by.
const RUN_ENDS: [&str; 3] = ["result-returned", "delivery-failed", "result-recovered"];
const PRODUCED: &str = "produced";
const PURGED: &str = "purged";
const LOCATOR: &str = "sha256:";
/// `held.MAX_BYTES`.
pub const MAX_BYTES: usize = 25 * 1024 * 1024;
/// `artifacts.READ_IMAGE_MAX`.
pub const READ_IMAGE_MAX: usize = 5 * 1024 * 1024;
const EXECUTION_REQUEST_ACTS: [&str; 3] =
    ["work-delegated", "work-discovered", "decision-requested"];
const OBJECT_PART: &str = "object";
const BULK_ENVELOPE: &str = "bulk_source";
const REACH_CONVERSATION: &str = "conversation";
const REACH_WORK: &str = "work";

const SUPPLY_BECAUSE: &str =
    "bytes sent to the execution's tool process on request; whether they were used is not observed";
const NAME_NOTE: &str =
    "the name is metadata supplied by whoever sent it; the digest is the identity";
const RETURN_NOTE: &str = "Mentis now holds these bytes. Refer to the artifact by `ref`, not by \
     its path; the path is gone with your workspace.";

// -- the statements, each by an index ------------------------------------------------------------

macro_rules! act_cols {
    () => {
        "id, act, at, actor, conversation, turn, execution, runtime, because, caused_by, about, detail, seq"
    };
}

const ACT_BY_ID: &str = concat!("SELECT ", act_cols!(), " FROM operational WHERE id = ?1");
const ACTS_CAUSED_BY: &str = concat!(
    "SELECT ",
    act_cols!(),
    " FROM operational WHERE caused_by = ?1 ORDER BY seq"
);
const ACTS_ON_TURN: &str = concat!(
    "SELECT ",
    act_cols!(),
    " FROM operational WHERE turn = ?1 ORDER BY seq"
);
const ACTS_OF_EXECUTION: &str = concat!(
    "SELECT ",
    act_cols!(),
    " FROM operational WHERE execution = ?1 ORDER BY seq"
);
const ACTS_OF_ACTOR: &str = concat!(
    "SELECT ",
    act_cols!(),
    " FROM operational WHERE actor = ?1 ORDER BY seq"
);
const ACTS_OF_KIND: &str = concat!(
    "SELECT ",
    act_cols!(),
    " FROM operational WHERE act = ?1 ORDER BY seq"
);
const ENTRY_BY_ID: &str =
    "SELECT id, family, def_name, body, attributed_to, written_by, recorded_at FROM entry WHERE id = ?1";
const LINKS_TO: &str =
    "SELECT id, link_from FROM entry WHERE link_to = ?1 AND link_relation = ?2 ORDER BY seq";
/// An entry's write position (`SELECT seq FROM entry WHERE id = ?`).
const ENTRY_SEQ: &str = "SELECT seq FROM entry WHERE id = ?1";
/// `current_definition(name)`: the highest version, the first written of equals.
const RELATION_VERSION: &str = "SELECT def_version FROM entry WHERE family = 'definition' \
     AND def_name = ?1 ORDER BY def_version DESC, seq LIMIT 1";
/// `corpus.links(relation=relation, frm=from)`: (link id, to, body), in append order.
const LINKS_FROM: &str =
    "SELECT id, link_to, body FROM entry WHERE link_from = ?1 AND link_relation = ?2 ORDER BY seq";
/// `knowing_of(corpus, kind)`: the Kind's current definition's body.
const KNOWING: &str = "SELECT body FROM entry WHERE family = 'definition' AND def_name = ?1 \
     ORDER BY def_version DESC, seq LIMIT 1";
/// Whether the record holds any `draws-on` link: a link's definition is its Relation.
const ANY_DRAWS_ON: &str =
    "SELECT 1 FROM entry WHERE def_name = 'draws-on' AND link_relation = 'draws-on' LIMIT 1";

/// Every statement this module runs itself (the presented-version reads are `mentis-rules`').
pub const STATEMENTS: [&str; 11] = [
    LINKS_FROM,
    KNOWING,
    ACT_BY_ID,
    ACTS_CAUSED_BY,
    ACTS_ON_TURN,
    ACTS_OF_EXECUTION,
    ACTS_OF_KIND,
    ENTRY_BY_ID,
    LINKS_TO,
    RELATION_VERSION,
    ANY_DRAWS_ON,
];

// -- the job's world -------------------------------------------------------------------------------

/// Who the grant acts as, and for what: the mirror's identity. Routing only; reach is the record's.
#[derive(Clone, Debug, Default)]
pub struct Grant {
    pub scope: String,
    pub participant: Option<String>,
    pub execution: Option<String>,
    pub runtime: Option<String>,
    pub expectation: Option<String>,
    pub conversation: Option<String>,
    /// What the run was told, by source id (`authority._shape`'s `delivered`). `None` where the
    /// mirror doesn't carry it.
    pub delivered: Option<Vec<String>>,
    /// The operations the grant was minted with (the mirror's), which the owner's later word may
    /// change: what the record says now is read in the job (`turns::admitted`).
    pub operations: Option<Vec<String>>,
    /// The run's `execution-started` act (`grant["run"]`).
    pub run: Option<String>,
    /// The Persona this run wears, provenance on material it records.
    pub persona: Option<String>,
    /// Where a hand-started session says it runs (`grant["host"]`, a claim): written on its acts
    /// as `detail.host_claimed`.
    pub host: Option<String>,
}

/// What the job needs from outside the record: the clock, the Brain's directory (for its held
/// bytes), and fresh ids (`_new_id(prefix)`).
pub struct World<'a> {
    pub now: f64,
    pub root: &'a Path,
    pub new_id: &'a mut dyn FnMut(&str) -> String,
}

pub(crate) enum Stop {
    Forward(&'static str),
    Write(WriteError),
}

impl From<WriteError> for Stop {
    fn from(e: WriteError) -> Stop {
        Stop::Write(e)
    }
}

pub(crate) type R<T> = Result<T, Stop>;

pub(crate) fn fwd<T>(why: &'static str) -> R<T> {
    Err(Stop::Forward(why))
}

/// An act as `_act_of` gives it.
#[derive(Clone, Debug)]
pub(crate) struct Act {
    pub(crate) id: String,
    pub(crate) act: String,
    pub(crate) actor: Option<String>,
    pub(crate) conversation: Option<String>,
    pub(crate) turn: Option<String>,
    pub(crate) execution: Option<String>,
    pub(crate) runtime: Option<String>,
    pub(crate) caused_by: Option<String>,
    pub(crate) because: Option<String>,
    /// `at`, as stored (a real; an integer read as one).
    pub(crate) at: f64,
    pub(crate) about: Py,
    pub(crate) detail: Py,
    /// Its place in the record's append order (`_write_order`).
    pub(crate) seq: i64,
}

impl Act {
    pub(crate) fn is(&self, act: &str) -> bool {
        self.act == act
    }

    /// `x in (a["about"] or ())`, for a list. Anything else forwards.
    pub(crate) fn about_has(&self, id: &str) -> R<bool> {
        match &self.about {
            Py::None => Ok(false),
            Py::List(items) => Ok(items.iter().any(|i| i.as_str() == Some(id))),
            _ => fwd("an act whose `about` isn't a list"),
        }
    }

    pub(crate) fn about_first(&self) -> R<Option<&Py>> {
        match &self.about {
            Py::None => Ok(None),
            Py::List(items) => Ok(items.first()),
            _ => fwd("an act whose `about` isn't a list"),
        }
    }

    /// `(a["detail"] or {}).get(key)`.
    pub(crate) fn detail_get(&self, key: &str) -> R<Option<&Py>> {
        match &self.detail {
            Py::Dict(_) => Ok(self.detail.get(key)),
            d if !d.truthy() => Ok(None),
            _ => fwd("an act whose `detail` isn't an object"),
        }
    }

    /// The detail's text value at `key`, `None` when absent or falsy. A truthy non-text forwards.
    pub(crate) fn detail_text(&self, key: &str) -> R<Option<String>> {
        match self.detail_get(key)? {
            None => Ok(None),
            Some(v) if !v.truthy() => Ok(None),
            Some(Py::Str(s)) => Ok(Some(s.clone())),
            Some(_) => fwd("a detail value that isn't text"),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) family: Option<String>,
    pub(crate) def_name: Option<String>,
    pub(crate) body: Py,
    pub(crate) attributed_to: Option<String>,
    pub(crate) written_by: Option<String>,
    pub(crate) recorded_at: f64,
}

/// What `describe(ref, verify=False)` says of a ref, short of whether the file is there.
#[derive(Clone, Debug)]
enum Possession {
    Unknown,
    NotAnArtifact,
    NotHeld,
    Purged,
    Held(Box<HeldBody>),
}

#[derive(Clone, Debug)]
pub(crate) struct ManagedHeld {
    pub(crate) digest: String,
    pub(crate) size: Py,
    pub(crate) media_type: Py,
    pub(crate) source: Py,
    pub(crate) door: Py,
    pub(crate) bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
struct HeldBody {
    digest: String,
    size: Py,
    payload_type: Py,
    source: Py,
    name: Py,
    door: Py,
}

impl Possession {
    fn state(&self) -> &'static str {
        match self {
            Possession::Unknown => "unknown",
            Possession::NotAnArtifact => "not-an-artifact",
            Possession::NotHeld => "not-held",
            Possession::Purged => "purged",
            Possession::Held(_) => "held",
        }
    }

    fn is_held(&self) -> bool {
        matches!(self, Possession::Held(_))
    }
}

/// A `ReadScope` over the job's own transaction, for `mentis-rules`' presented-version reads.
pub(crate) struct InTxn<'a, 'b> {
    pub(crate) tx: &'a mut Txn<'b>,
    pub(crate) n: u32,
}

impl ReadScope for InTxn<'_, '_> {
    fn position(&self) -> Position {
        Position::default()
    }

    fn query(
        &mut self,
        sql: &'static str,
        params: &[Param<'_>],
        each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
    ) -> Result<(), RecordError> {
        self.n += 1;
        self.tx
            .query(sql, params, each)
            .map_err(|e| RecordError::Sqlite {
                detail: e.to_string(),
            })
    }

    fn statements(&self) -> u32 {
        self.n
    }
}

/// How a Turn now reads, as far as reach asks.
#[derive(Clone, Debug)]
pub(crate) struct Now {
    pub(crate) body: Py,
    pub(crate) deleted: bool,
    /// `Some(edited_by)` when there is more than one version.
    pub(crate) edited_by: Option<Option<String>>,
    pub(crate) current: String,
}

/// Where a [`Rec`] reads: the writer's own transaction (a job, which may also append), or a read
/// scope beside the writer (`mentis_ops::current_work`'s projection, which never writes). Every
/// reader method reads through [`Source::query`]; only a job's writes reach the transaction, through
/// `Deref`, and a reading `Rec` that tried to write would be a defect: it panics rather than write.
pub(crate) enum Source<'t, 's> {
    Write(&'t mut Txn<'s>),
    Read(&'t mut dyn ReadScope),
}

impl<'s> Source<'_, 's> {
    /// A read: inside the transaction, seeing its own appends, or at the scope's position.
    pub(crate) fn query(
        &mut self,
        sql: &'static str,
        params: &[Param<'_>],
        each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
    ) -> Result<(), WriteError> {
        match self {
            Source::Write(tx) => tx.query(sql, params, each),
            Source::Read(scope) => {
                scope
                    .query(sql, params, each)
                    .map_err(|e| WriteError::Refused {
                        detail: e.to_string(),
                    })
            }
        }
    }

}

/// What a [`Rec`] has read ([`Rec::read_set`]).
#[derive(Debug, Default)]
pub(crate) struct ReadSet<'a> {
    /// Every node whose children were read.
    pub(crate) parents: Vec<&'a str>,
    /// Those children: (id, Turn, execution).
    pub(crate) acts: Vec<(&'a str, Option<&'a str>, Option<&'a str>)>,
    /// Those children whole, for what their details name.
    pub(crate) details: Vec<&'a Act>,
    /// Every act read by its id.
    pub(crate) by_id: Vec<&'a Act>,
    /// Every entry read, as it is or as it now reads.
    pub(crate) entries: Vec<&'a str>,
    /// What readings shared with other items stand for here ([`Rec::contribute`]).
    pub(crate) contributions: &'a [std::sync::Arc<Contribution>],
    /// Runs read whose end the record holds though it was not read ([`Rec::close_runs`]).
    pub(crate) ended_runs: Option<&'a HashSet<String>>,
    /// What a narrow read depends on in place of all it was handed ([`Rec::delegations_of`]).
    pub(crate) depends: Option<&'a HashSet<String>>,
}

/// What a reading depends on, as the kept items count it (`work_items::kept`): the ids a write
/// would reach it by, and what it says of runs. A reading that is done once for many items
/// ([`Rec::scratch_read`]) leaves this for each of them, so each depends on what the reading
/// read, however it came by the answer.
#[derive(Debug, Default)]
pub(crate) struct Contribution {
    /// Every node whose children were read.
    pub(crate) parents: HashSet<String>,
    pub(crate) under: HashSet<String>,
    /// (id, Turn) of each expectation read: its Turn counts where its children were read too.
    pub(crate) expectations: Vec<(String, String)>,
    /// Runs started, and the runs an end names.
    pub(crate) starts: HashSet<String>,
    pub(crate) ends: HashSet<String>,
}

impl Contribution {
    /// What `set` stands for.
    pub(crate) fn of(set: &ReadSet<'_>) -> Contribution {
        let mut out = Contribution::default();
        out.parents.extend(set.parents.iter().map(|p| (*p).to_owned()));
        out.under.extend(set.parents.iter().map(|p| (*p).to_owned()));
        for (id, turn, execution) in &set.acts {
            out.under.insert((*id).to_owned());
            out.under
                .extend(turn.iter().filter(|t| !t.is_empty()).map(|t| (*t).to_owned()));
            out.under.extend(
                execution
                    .iter()
                    .filter(|e| !e.is_empty())
                    .map(|e| (*e).to_owned()),
            );
        }
        for a in set.details.iter().chain(set.by_id.iter()) {
            if a.is("expectation-recorded")
                && let Some(turn) = a.turn.as_deref().filter(|t| !t.is_empty())
            {
                out.expectations.push((a.id.clone(), turn.to_owned()));
            }
            for key in ["form", "response_set", "picked_up_under", "carried_under"] {
                if let Ok(Some(Py::Str(id))) = a.detail_get(key)
                    && !id.is_empty()
                {
                    out.under.insert(id.clone());
                }
            }
        }
        for e in &set.entries {
            out.under.insert(format!("name:{e}"));
        }
        out.ends.extend(set.ended_runs.into_iter().flatten().cloned());
        out.under.extend(set.depends.into_iter().flatten().cloned());
        for a in &set.details {
            if RUN_ENDS.contains(&a.act.as_str())
                && let Some(started) = a.caused_by.as_deref()
            {
                out.ends.insert(started.to_owned());
            }
            if a.is("execution-started") {
                out.starts.insert(a.id.clone());
            }
        }
        out
    }

    pub(crate) fn merge(&mut self, other: &Contribution) {
        self.parents.extend(other.parents.iter().cloned());
        self.under.extend(other.under.iter().cloned());
        self.expectations.extend(other.expectations.iter().cloned());
        self.starts.extend(other.starts.iter().cloned());
        self.ends.extend(other.ends.iter().cloned());
    }

    /// An expectation's Turn counts where its children were read; and whether a run no end names
    /// was read (`moves`).
    pub(crate) fn settle(&mut self) -> bool {
        for (id, turn) in &self.expectations {
            if self.parents.contains(id) {
                self.under.insert(turn.clone());
            }
        }
        self.starts.iter().any(|s| !self.ends.contains(s))
    }
}

/// A [`Rec`]'s source as a `ReadScope`, for the readers `mentis-ops` and `mentis-rules` share
/// (`expectation_state` at its full width, presented versions): the transaction's own reads in a
/// job, the scope's beside the writer.
pub(crate) struct SourceScope<'a, 't, 's> {
    source: &'a mut Source<'t, 's>,
    n: u32,
}

impl ReadScope for SourceScope<'_, '_, '_> {
    fn position(&self) -> Position {
        match &*self.source {
            Source::Write(_) => Position::default(),
            Source::Read(scope) => scope.position(),
        }
    }

    fn query(
        &mut self,
        sql: &'static str,
        params: &[Param<'_>],
        each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
    ) -> Result<(), RecordError> {
        self.n += 1;
        match &mut *self.source {
            Source::Write(tx) => tx.query(sql, params, each).map_err(|e| RecordError::Sqlite {
                detail: e.to_string(),
            }),
            Source::Read(scope) => scope.query(sql, params, each),
        }
    }

    fn statements(&self) -> u32 {
        self.n
    }
}

impl<'s> std::ops::Deref for Source<'_, 's> {
    type Target = Txn<'s>;

    fn deref(&self) -> &Txn<'s> {
        match self {
            Source::Write(tx) => tx,
            Source::Read(_) => panic!("a Rec reading beside the writer has no transaction"),
        }
    }
}

impl<'s> std::ops::DerefMut for Source<'_, 's> {
    fn deref_mut(&mut self) -> &mut Txn<'s> {
        match self {
            Source::Write(tx) => tx,
            Source::Read(_) => panic!("a Rec reading beside the writer has no transaction"),
        }
    }
}

/// The record, read through the transaction, each question asked once per job.
pub(crate) struct Rec<'t, 's> {
    pub(crate) tx: Source<'t, 's>,
    pub(crate) root: PathBuf,
    acts: HashMap<String, Option<Act>>,
    children: HashMap<String, Vec<Act>>,
    entries: HashMap<String, Option<Entry>>,
    held: HashMap<String, Possession>,
    now: HashMap<String, Option<Now>>,
    /// What every act of this call by its actor also says (`act_annotations`), set by the Turn
    /// writers' job for a hand-started session.
    pub(crate) annotation: Option<crate::turns::Annotation>,
    /// Turn places shared with other readings beside the writer at the same position; never set
    /// on a writer's job, whose own writes would move them.
    shared_places: Option<std::sync::Arc<crate::work_items::Places>>,
    /// What readings done for many items stand for in this one.
    contributions: Vec<std::sync::Arc<Contribution>>,
    /// Runs read whose end the record holds though it was not read ([`Rec::close_runs`]).
    ended_runs: HashSet<String>,
    /// What narrow reads depend on, in place of all they were handed ([`Rec::delegations_of`]).
    depends: HashSet<String>,
    /// What an op answers after its key is recorded (`record_outcome`'s learning and rendering:
    /// its request and its Turn's text), left here for the job.
    pub(crate) after: Option<(String, String)>,
    /// The text of a Turn an op wrote whose render check is answered after its key is recorded
    /// (`delegate`: Python keys the write inside the op, then checks the Turn), so a resend is
    /// answered without it.
    pub(crate) rendered_after: Option<String>,
    /// The refusal an op answers with is one it found after writing (`record_outcome`'s
    /// approval): the job writes none of it (`leases::refused_unwritten`).
    pub(crate) refused: bool,
    /// The answer is a raise Python makes outside any transaction of the op's own (an
    /// `attach_follow_up` whose resumption's words may not be read): what the op wrote before it
    /// stands, as Python committed it, unless the call is keyed, whose transaction `keyed` rolls
    /// back whole ([`Self::refused`] then).
    pub(crate) raised: bool,
    /// The Caretaker awareness this call's grant was found to have (`read_access::caretaker`),
    /// keyed by the grant's identity: read once per call, not once per reference (review N5).
    /// Cleared with the other readings by [`Self::forget`].
    pub(crate) read_access: Option<(String, crate::read_access::ReadAccess)>,
    /// What the render engine said of the exact object addresses this job's asking Turns name,
    /// read before the job (`objectref::read_ahead`), never inside it. `None`: nothing was read
    /// ahead, and an object reference on an asking Turn forwards.
    pub(crate) objects: Option<crate::objectref::Readings>,
}

pub(crate) fn text_col(row: &dyn Row, i: usize) -> Result<Option<String>, RecordError> {
    Ok(match row.value(i)? {
        Value::Null => None,
        v => v.text().map(str::to_owned),
    })
}

pub(crate) fn json_col(row: &dyn Row, i: usize) -> Result<Option<Py>, RecordError> {
    Ok(match row.value(i)? {
        Value::Null => Some(Py::None),
        v => v.text().and_then(pyjson::loads),
    })
}

impl<'t, 's> Rec<'t, 's> {
    pub(crate) fn new(tx: &'t mut Txn<'s>, root: &Path) -> Self {
        Rec::over(Source::Write(tx), root)
    }

    /// A `Rec` reading beside the writer, at `scope`'s position. It never writes.
    pub(crate) fn reading(scope: &'t mut dyn ReadScope, root: &Path) -> Self {
        Rec::over(Source::Read(scope), root)
    }

    /// This `Rec`'s source, as a read scope (see [`SourceScope`]).
    pub(crate) fn scope(&mut self) -> SourceScope<'_, 't, 's> {
        SourceScope {
            source: &mut self.tx,
            n: 0,
        }
    }

    fn over(tx: Source<'t, 's>, root: &Path) -> Self {
        Rec {
            tx,
            root: root.to_path_buf(),
            acts: HashMap::new(),
            children: HashMap::new(),
            entries: HashMap::new(),
            held: HashMap::new(),
            now: HashMap::new(),
            annotation: None,
            shared_places: None,
            contributions: Vec::new(),
            ended_runs: HashSet::new(),
            depends: HashSet::new(),
            after: None,
            rendered_after: None,
            refused: false,
            raised: false,
            objects: None,
            read_access: None,
        }
    }

    /// Share Turn places read at this position (a `Rec` reading beside the writer only).
    pub(crate) fn share_places(&mut self, shared: std::sync::Arc<crate::work_items::Places>) {
        if matches!(self.tx, Source::Read(_)) {
            self.shared_places = Some(shared);
        }
    }

    /// This Conversation's Turn places from those shared, read and kept where they weren't;
    /// `None` where nothing is shared.
    pub(crate) fn shared_places_of(
        &mut self,
        conversation: &str,
    ) -> R<Option<std::sync::Arc<mentis_ops::conversation_window::TurnPlaces>>> {
        let Some(shared) = self.shared_places.clone() else {
            return Ok(None);
        };
        let mut scope = self.scope();
        let position = scope.position();
        if let Some(held) = shared.at(position, conversation) {
            return Ok(Some(held));
        }
        let read = match mentis_ops::conversation_window::TurnPlaces::read(&mut scope, conversation)
        {
            Ok(read) => std::sync::Arc::new(read),
            // as a statement's own failure is worded (`Source::query`)
            Err(mentis_ops::OpError::Record(error)) => {
                return Err(Stop::Write(WriteError::Refused {
                    detail: error.to_string(),
                }));
            }
            Err(_) => return fwd("a Conversation's Turns this can't read"),
        };
        shared.keep(position, conversation, read.clone());
        Ok(Some(read))
    }

    /// RUNS READ WITHOUT THEIR ENDS, closed from the record: every run start among the children
    /// read whose end (an act naming it, [`Contribution`]'s ends) was not read too is asked of the
    /// record, so [`Contribution::settle`] says a run no end names only of a run the record has not
    /// ended, as Python's `_project` counts runs among the descendants it reads. Without this, a
    /// reading that lists a request's acts (a wait's children, the Persona's delegation under a
    /// parent) and never its runs' acts made the item "moving" for runs long ended; with the
    /// review verdicts' index (whose runs no item reads now: `outcomes::verdict_index`) that was
    /// 3,460 of TEST's 7,221 items, every one projected again at each change in what is observed
    /// of runs (ops-model-lag, 2026-12-08).
    ///
    /// No dependency is added: an end written later names its start (`caused_by`), which the
    /// reading already depends on, having read it.
    pub(crate) fn close_runs(&mut self) -> R<()> {
        let mut ended: HashSet<&str> = HashSet::new();
        let mut starts: Vec<&str> = Vec::new();
        for a in self.children.values().flatten() {
            if a.is("execution-started") {
                starts.push(&a.id);
            } else if RUN_ENDS.contains(&a.act.as_str())
                && let Some(started) = a.caused_by.as_deref()
            {
                ended.insert(started);
            }
        }
        let open: Vec<String> = starts
            .into_iter()
            .filter(|s| !ended.contains(s) && !self.ended_runs.contains(*s))
            .map(str::to_owned)
            .collect();
        for start in open {
            let kids = self.acts_shared(0, ACTS_CAUSED_BY, &start)?;
            if kids.iter().any(|a| {
                RUN_ENDS.contains(&a.act.as_str()) && a.caused_by.as_deref() == Some(start.as_str())
            }) {
                self.ended_runs.insert(start);
            }
        }
        Ok(())
    }

    /// What this `Rec` has read, by reference: every node whose children it read, those children
    /// (each with its Turn and execution), every act it read by id, and every entry. What a kept
    /// projection depends on (`mentis_ops::current_work::items`).
    pub(crate) fn read_set(&self) -> ReadSet<'_> {
        let mut out = ReadSet::default();
        for (parent, kids) in &self.children {
            out.parents.push(parent);
            for a in kids {
                out.acts.push((&a.id, a.turn.as_deref(), a.execution.as_deref()));
                out.details.push(a);
            }
        }
        for got in self.acts.values().flatten() {
            out.by_id.push(got);
        }
        out.entries.extend(self.entries.keys().map(String::as_str));
        out.entries.extend(self.now.keys().map(String::as_str));
        out.contributions = &self.contributions;
        out.ended_runs = Some(&self.ended_runs);
        out.depends = Some(&self.depends);
        out
    }

    /// This reading depends on what a reading done for many items read ([`Contribution`]).
    pub(crate) fn contribute(&mut self, c: std::sync::Arc<Contribution>) {
        if !self.contributions.iter().any(|held| std::sync::Arc::ptr_eq(held, &c)) {
            self.contributions.push(c);
        }
    }

    /// `read` on a `Rec` of its own over this one's scope, and what that read. `None` where this
    /// reads in a transaction: what a job reads it reads itself.
    pub(crate) fn scratch_read<T>(
        &mut self,
        read: impl FnOnce(&mut Rec<'_, '_>) -> R<T>,
    ) -> R<Option<(T, Contribution)>> {
        let root = self.root.clone();
        let shared = self.shared_places.clone();
        match &mut self.tx {
            Source::Read(scope) => {
                let mut own = Rec::reading(&mut **scope, &root);
                own.shared_places = shared;
                let got = read(&mut own)?;
                let said = Contribution::of(&own.read_set());
                Ok(Some((got, said)))
            }
            Source::Write(_) => Ok(None),
        }
    }

    /// The review verdicts as read for every item at this position, where acts are shared.
    pub(crate) fn shared_verdicts(&self) -> Option<(std::sync::Arc<crate::work_items::Places>, Position)> {
        match (&self.shared_places, &self.tx) {
            (Some(shared), Source::Read(scope)) => Some((shared.clone(), scope.position())),
            _ => None,
        }
    }

    /// The Brain's root directory.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Forget what was read, after the job has written: a level's children (and an id looked up
    /// before it was written) read again from the transaction.
    pub(crate) fn forget(&mut self) {
        self.read_access = None;
        self.acts.clear();
        self.children.clear();
        self.entries.clear();
        self.now.clear();
    }

    /// `versions.presented(corpus, read([id])[0])["body"]`, or `None` for no entry.
    pub(crate) fn presented_body(&mut self, id: &str) -> R<Option<Py>> {
        Ok(self.presented(id)?.map(|n| n.body))
    }

    /// `flow_text(versions.presented(...).body.parts)`, with a missing or deleted entry absent.
    /// Inline references contribute their displayed characters exactly as Python's editor text.
    pub(crate) fn presented_flow_text(&mut self, id: &str) -> R<Option<String>> {
        let Some(now) = self.presented(id)? else {
            return Ok(None);
        };
        if now.deleted {
            return Ok(None);
        }
        let parts = match &now.body {
            Py::Dict(_) => match now.body.get("parts") {
                None | Some(Py::None) => return Ok(Some(String::new())),
                Some(Py::List(parts)) => parts,
                Some(_) => return fwd("presented Turn parts that aren't a list"),
            },
            _ => return fwd("a presented Turn body that isn't an object"),
        };
        let mut text = String::new();
        for part in parts {
            let Some(kind) = part.get("type").and_then(Py::as_str) else {
                continue;
            };
            if matches!(
                kind,
                "text" | "topic" | "turn" | "conversation" | "acquired" | "object"
            ) && let Some(value) = part.get("text")
            {
                match value {
                    Py::Str(value) => text.push_str(value),
                    Py::None => {}
                    _ => return fwd("a presented Turn part whose text isn't text"),
                }
            }
        }
        Ok(Some(text))
    }

    fn acts_by(&mut self, sql: &'static str, key: &str) -> R<Vec<Act>> {
        let mut out = Vec::new();
        let mut odd = false;
        self.tx.query(sql, &[Param::Text(key)], &mut |row| {
            let (Some(id), Some(act)) = (text_col(row, 0)?, text_col(row, 1)?) else {
                odd = true;
                return Ok(Flow::Stop);
            };
            let (Some(about), Some(detail)) = (json_col(row, 10)?, json_col(row, 11)?) else {
                odd = true;
                return Ok(Flow::Stop);
            };
            out.push(Act {
                id,
                act,
                actor: text_col(row, 3)?,
                conversation: text_col(row, 4)?,
                turn: text_col(row, 5)?,
                execution: text_col(row, 6)?,
                runtime: text_col(row, 7)?,
                caused_by: text_col(row, 9)?,
                because: text_col(row, 8)?,
                at: match row.value(2)? {
                    Value::Real(x) => x,
                    Value::Integer(n) => n as f64,
                    _ => f64::NAN,
                },
                about,
                detail,
                seq: row.value(12)?.integer().unwrap_or(-1),
            });
            Ok(Flow::Continue)
        })?;
        if odd {
            return fwd("an act this can't read");
        }
        Ok(out)
    }

    /// `cv._act(id)`.
    pub(crate) fn act(&mut self, id: Option<&str>) -> R<Option<Act>> {
        let Some(id) = id.filter(|i| !i.is_empty()) else {
            return Ok(None);
        };
        if let Some(got) = self.acts.get(id) {
            return Ok(got.clone());
        }
        let got = self.acts_by(ACT_BY_ID, id)?.into_iter().next();
        self.acts.insert(id.to_owned(), got.clone());
        Ok(got)
    }

    /// `_expectation_act`.
    pub(crate) fn expectation(&mut self, id: Option<&str>) -> R<Option<Act>> {
        Ok(self.act(id)?.filter(|a| a.is(EXPECTATION)))
    }

    /// `cv._children(id)`: `operational(caused_by=id)`.
    pub(crate) fn children(&mut self, id: &str) -> R<Vec<Act>> {
        if let Some(got) = self.children.get(id) {
            return Ok(got.clone());
        }
        // read by another item at this position: held, and counted read by this one all the same
        let got = self.acts_shared(0, ACTS_CAUSED_BY, id)?;
        self.children.insert(id.to_owned(), got.clone());
        Ok(got)
    }

    /// The acts under `parent` of these kinds, in write order: a NARROW READ of another request's
    /// acts. It depends only on an act of these kinds written under `parent` later
    /// (`under:<parent>:<kind>`, placed by `current_work::item_refs`) -- never on all of
    /// `parent`'s acts, which hold its runs: reading those made every request a coordinator
    /// delegated move with each event of its runs (TEST's largest family: 140 items, 12-13 s a
    /// run event; review round 3 prep). Nor on the acts it gives: acts are never rewritten (a
    /// permanent deletion rebuilds), and what is under them is read, where it is, by a read of its
    /// own -- depending on them made each request below a coordinator move with every act its
    /// siblings wrote (review round 3, R3-F1).
    pub(crate) fn kinds_under(&mut self, parent: &str, kinds: &[&str]) -> R<Vec<Act>> {
        let tags: Vec<String> = kinds.iter().map(|k| format!("under:{parent}:{k}")).collect();
        self.acts_under(parent, &tags, &|a: &Act| kinds.contains(&a.act.as_str()))
    }

    /// The acts under `parent` that `keep` keeps, in write order, depending only on `tags`: the
    /// placings (`under:<parent>:<kind>[:<actor>]`, `current_work::item_refs`) of every act `keep`
    /// could keep that is written later. [`Rec::kinds_under`] by kind; `turns::owner_words` by
    /// kind and its owner (R3-F2).
    pub(crate) fn acts_under(
        &mut self,
        parent: &str,
        tags: &[String],
        keep: &dyn Fn(&Act) -> bool,
    ) -> R<Vec<Act>> {
        for tag in tags {
            self.depends.insert(tag.clone());
        }
        let under = match self.children.get(parent) {
            Some(held) => held.clone(),
            None => self.acts_shared(0, ACTS_CAUSED_BY, parent)?,
        };
        Ok(under.into_iter().filter(|a| keep(a)).collect())
    }

    /// This reading depends on `id` though it read nothing by it: a tag a later write is placed by
    /// (`outcomes::verdict_tags`).
    pub(crate) fn depend_on(&mut self, id: &str) {
        self.depends.insert(id.to_owned());
    }

    /// The delegations under `parent` that name `child` (`work-delegated`, `child` in `about`), in
    /// write order: what the Persona `child` wears is read from (`completion.is_review_work`,
    /// `trunk_status._persona`). A NARROW READ: it depends on `child` alone -- a delegation written
    /// later names it -- never on all of `parent`'s acts, which it is handed and which hold
    /// `parent`'s runs. Reading them as children made every item that asked (and, through the
    /// review verdicts' index, every met item) move with `parent`'s runs (ops-model-lag review 1).
    ///
    /// A delegation whose `about` is not a list (a single value, anything else) is read as the
    /// rebuild reads it -- it forwards -- and is placed by its parent as `about-odd:<parent>`
    /// (`current_work::item_refs`), which this read depends on (review round 2, R2-F3).
    pub(crate) fn delegations_of(&mut self, parent: &str, child: &str) -> R<Vec<Act>> {
        self.depends.insert(child.to_owned());
        self.depends.insert(format!("about-odd:{parent}"));
        let under = match self.children.get(parent) {
            Some(held) => held.clone(),
            None => self.acts_shared(0, ACTS_CAUSED_BY, parent)?,
        };
        let mut out = Vec::new();
        for a in under {
            if a.is("work-delegated") && a.about_has(child)? {
                out.push(a);
            }
        }
        Ok(out)
    }

    /// `acts_by`, read once for items projected at one position where acts are shared.
    fn acts_shared(&mut self, which: u8, sql: &'static str, key: &str) -> R<Vec<Act>> {
        let shared = match (&self.shared_places, &self.tx) {
            (Some(shared), Source::Read(scope)) => Some((shared.clone(), scope.position())),
            _ => None,
        };
        if let Some((shared, position)) = &shared
            && let Some(held) = shared.acts_at(*position, which, key)
        {
            return Ok(held.as_ref().clone());
        }
        let got = self.acts_by(sql, key)?;
        if let Some((shared, position)) = &shared {
            shared.keep_acts(*position, which, key, &got);
        }
        Ok(got)
    }

    pub(crate) fn on_turn(&mut self, turn: &str) -> R<Vec<Act>> {
        self.acts_shared(1, ACTS_ON_TURN, turn)
    }

    pub(crate) fn of_execution(&mut self, execution: &str) -> R<Vec<Act>> {
        self.acts_by(ACTS_OF_EXECUTION, execution)
    }

    /// Every act of one actor, in record order (`idx_operational_actor`): `operational(actor=)`.
    pub(crate) fn of_actor(&mut self, actor: &str) -> R<Vec<Act>> {
        self.acts_by(ACTS_OF_ACTOR, actor)
    }

    /// Every act of one kind, in record order (`idx_operational_act`).
    pub(crate) fn of_kind(&mut self, act: &str) -> R<Vec<Act>> {
        self.acts_shared(2, ACTS_OF_KIND, act)
    }

    /// `corpus.read([id])[0]`.
    pub(crate) fn entry(&mut self, id: &str) -> R<Option<Entry>> {
        if id.is_empty() {
            return Ok(None);
        }
        if let Some(got) = self.entries.get(id) {
            return Ok(got.clone());
        }
        let mut got = None;
        let mut odd = false;
        self.tx.query(ENTRY_BY_ID, &[Param::Text(id)], &mut |row| {
            let Some(body) = json_col(row, 3)? else {
                odd = true;
                return Ok(Flow::Stop);
            };
            let recorded_at = match row.value(6)? {
                Value::Real(x) => x,
                Value::Integer(n) => n as f64,
                _ => 0.0,
            };
            got = Some(Entry {
                family: text_col(row, 1)?,
                def_name: text_col(row, 2)?,
                body,
                attributed_to: text_col(row, 4)?,
                written_by: text_col(row, 5)?,
                recorded_at,
            });
            Ok(Flow::Stop)
        })?;
        if odd {
            return fwd("an entry body this can't read");
        }
        self.entries.insert(id.to_owned(), got.clone());
        Ok(got)
    }

    /// A plain ladder basis as `held` plus `inert_refusal` admits it. Anchors retain Python's
    /// source-deletion check; Admissions use the artifact's held state, and ordinary nodes use
    /// the shared presented-version read so no version of a deleted line becomes new support.
    pub(crate) fn usable_basis(&mut self, id: &str) -> R<bool> {
        let Some(entry) = self.entry(id)? else {
            return Ok(false);
        };
        if entry.family.as_deref() == Some("admission") {
            return Ok(self.held(id)?.is_held());
        }
        if entry.def_name.as_deref() == Some("anchor") {
            return fwd("an anchor basis whose source Python checks");
        }
        Ok(self.presented(id)?.is_some_and(|now| !now.deleted))
    }

    /// `corpus.links(relation=relation, to=to)`: (link id, from), in append order.
    pub(crate) fn links_to(
        &mut self,
        to: &str,
        relation: &str,
    ) -> R<Vec<(String, Option<String>)>> {
        let mut out = Vec::new();
        self.tx.query(
            LINKS_TO,
            &[Param::Text(to), Param::Text(relation)],
            &mut |row| {
                out.push((text_col(row, 0)?.unwrap_or_default(), text_col(row, 1)?));
                Ok(Flow::Continue)
            },
        )?;
        Ok(out)
    }

    /// An entry's write position, `None` when the record holds no such entry.
    pub(crate) fn entry_seq(&mut self, id: &str) -> R<Option<i64>> {
        let mut got = None;
        self.tx.query(ENTRY_SEQ, &[Param::Text(id)], &mut |row| {
            got = row.value(0)?.integer();
            Ok(Flow::Stop)
        })?;
        Ok(got)
    }

    /// `cv._linked(relation, frm=from)[0]`: where the first such link, in append order, goes.
    pub(crate) fn first_link_from(&mut self, from: &str, relation: &str) -> R<Option<String>> {
        let mut got = None;
        self.tx.query(
            LINKS_FROM,
            &[Param::Text(from), Param::Text(relation)],
            &mut |row| {
                got = text_col(row, 1)?;
                Ok(Flow::Stop)
            },
        )?;
        Ok(got)
    }

    fn exists(&mut self, sql: &'static str, params: &[Param<'_>]) -> R<bool> {
        let mut any = false;
        self.tx.query(sql, params, &mut |_| {
            any = true;
            Ok(Flow::Stop)
        })?;
        Ok(any)
    }

    pub(crate) fn relation_version(&mut self, name: &str) -> R<Option<i64>> {
        let mut got = None;
        self.tx
            .query(RELATION_VERSION, &[Param::Text(name)], &mut |row| {
                got = row.value(0)?.integer();
                Ok(Flow::Stop)
            })?;
        Ok(got)
    }

    /// `versions.presented(corpus, read([id])[0])`, as far as reach reads it.
    pub(crate) fn presented(&mut self, id: &str) -> R<Option<Now>> {
        if let Some(got) = self.now.get(id) {
            return Ok(got.clone());
        }
        // found by another item at this position: held, and counted read by this one all the same
        let shared = match (&self.shared_places, &self.tx) {
            (Some(shared), Source::Read(scope)) => Some((shared.clone(), scope.position())),
            _ => None,
        };
        if let Some((shared, position)) = &shared
            && let Some(held) = shared.now_at(*position, id)
        {
            self.now.insert(id.to_owned(), held.clone());
            return Ok(held);
        }
        let ids = [Id(id.to_owned())];
        let read = match &mut self.tx {
            Source::Write(tx) => {
                let mut scope = InTxn { tx, n: 0 };
                rules::now_reads(&mut scope, &ids)
            }
            Source::Read(scope) => rules::now_reads(&mut **scope, &ids),
        }
        .map_err(|e| {
            Stop::Write(WriteError::Refused {
                detail: e.to_string(),
            })
        })?;
        let got = match read.get(&ids[0]) {
            None => None,
            Some(r) if r.python_says => return fwd("an entry `presented` reads its own way"),
            Some(r) => {
                let Some(body) = pyjson::loads(&r.body_json) else {
                    return fwd("a presented body this can't read");
                };
                Some(Now {
                    body,
                    deleted: r.deleted.is_some(),
                    edited_by: r
                        .revision
                        .as_ref()
                        .map(|v| v.edited_by.as_ref().map(|i| i.0.clone())),
                    current: r
                        .revision
                        .as_ref()
                        .map_or_else(|| id.to_owned(), |v| v.current.0.clone()),
                })
            }
        };
        if let Some((shared, position)) = &shared {
            shared.keep_now(*position, id, &got);
        }
        self.now.insert(id.to_owned(), got.clone());
        Ok(got)
    }

    /// `_parts_of(corpus, turn)`: the Turn's parts as it now reads.
    pub(crate) fn parts_of(&mut self, turn: &str) -> R<Vec<Py>> {
        let Some(now) = self.presented(turn)? else {
            return Ok(Vec::new());
        };
        match &now.body {
            Py::Dict(_) => match now.body.get("parts") {
                None => Ok(Vec::new()),
                Some(p) if !p.truthy() => Ok(Vec::new()),
                Some(Py::List(items)) => Ok(items.clone()),
                Some(_) => fwd("parts that aren't a list"),
            },
            _ => fwd("a Turn body that isn't an object"),
        }
    }

    /// `describe(corpus, ref, verify=False)`, short of the file.
    fn held(&mut self, r: &str) -> R<Possession> {
        if let Some(h) = self.held.get(r) {
            return Ok(h.clone());
        }
        let got = match self.entry(r)? {
            None => Possession::Unknown,
            Some(e) if e.family.as_deref() != Some("admission") => Possession::NotAnArtifact,
            Some(e) => {
                let Py::Dict(_) = &e.body else {
                    return fwd("an admission body that isn't an object");
                };
                if e.body.get("content").and_then(Py::as_str) != Some("held") {
                    self.held.insert(r.to_owned(), Possession::NotHeld);
                    return Ok(Possession::NotHeld);
                }
                let env = match e.body.get("envelope") {
                    None => Py::Dict(Vec::new()),
                    Some(v) if !v.truthy() => Py::Dict(Vec::new()),
                    Some(v @ Py::Dict(_)) => v.clone(),
                    Some(_) => return fwd("an envelope that isn't an object"),
                };
                if !self.links_to(r, PURGED)?.is_empty() {
                    Possession::Purged
                } else {
                    let digest = match e.body.get("locator").and_then(Py::as_str) {
                        Some(l) => l.strip_prefix(LOCATOR).filter(|d| is_digest(d)),
                        None => None,
                    };
                    let Some(digest) = digest else {
                        return fwd("a held admission naming no digest");
                    };
                    let get = |k: &str| env.get(k).cloned().unwrap_or(Py::None);
                    Possession::Held(Box::new(HeldBody {
                        digest: digest.to_owned(),
                        size: get("size"),
                        payload_type: e.body.get("payload_type").cloned().unwrap_or(Py::None),
                        source: e.body.get("source").cloned().unwrap_or(Py::None),
                        name: get("claimed_name"),
                        door: get("door"),
                    }))
                }
            }
        };
        self.held.insert(r.to_owned(), got.clone());
        Ok(got)
    }

    /// The managed-send boundary's exact attachment/reference check. Merely naming a held
    /// admission is insufficient: the bytes must still exist and hash to the frozen digest.
    pub(crate) fn held_exact(&mut self, r: &str, expected: Option<&str>) -> R<bool> {
        let Possession::Held(body) = self.held(r)? else {
            return Ok(false);
        };
        if expected.is_some_and(|digest| digest != body.digest) {
            return Ok(false);
        }
        Ok(std::fs::read(self.blob_path(&body.digest))
            .is_ok_and(|bytes| sha256_hex(&bytes) == body.digest))
    }

    /// A managed collection's immutable retained bytes and the admission metadata Python's
    /// `collection._retained` verifies before it interprets the extraction envelope.
    pub(crate) fn managed_held(&mut self, r: &str) -> R<Option<ManagedHeld>> {
        let Possession::Held(body) = self.held(r)? else {
            return Ok(None);
        };
        let Ok(bytes) = std::fs::read(self.blob_path(&body.digest)) else {
            return Ok(None);
        };
        if sha256_hex(&bytes) != body.digest {
            return Ok(None);
        }
        Ok(Some(ManagedHeld {
            digest: body.digest,
            size: body.size,
            media_type: body.payload_type,
            source: body.source,
            door: body.door,
            bytes,
        }))
    }

    /// `artifacts.describe(corpus, r, verify=False)`'s `door` and `source` for a held artifact, and
    /// `None` for one `describe` says neither of (unknown, not an artifact, not held).
    pub(crate) fn held_origin(&mut self, r: &str) -> R<Option<(Py, Py)>> {
        match self.held(r)? {
            Possession::Held(body) => Ok(Some((body.door.clone(), body.source.clone()))),
            // `describe` says a purged artifact's door and source all the same.
            Possession::Purged => {
                let Some(e) = self.entry(r)? else {
                    return Ok(None);
                };
                let said = |value: Option<&Py>| value.cloned().unwrap_or(Py::None);
                let door = said(e.body.get("envelope").and_then(|env| env.get("door")));
                Ok(Some((door, said(e.body.get("source")))))
            }
            Possession::Unknown | Possession::NotAnArtifact | Possession::NotHeld => Ok(None),
        }
    }

    /// `sources.reading._bulk_admission` and `observation(e)`: the Admission's body and the
    /// observation it carries, where `r` is a Bulk Source acquisition (its source is the
    /// observation's `<connector>:<collection>`), else `None`.
    pub(crate) fn bulk_observation(&mut self, r: &str) -> R<Option<(Py, Py)>> {
        let Some(e) = self.entry(r)? else {
            return Ok(None);
        };
        if e.family.as_deref() != Some("admission") {
            return Ok(None);
        }
        let Py::Dict(_) = &e.body else {
            return fwd("an admission body that isn't an object");
        };
        let envelope = match e.body.get("envelope") {
            Some(v @ Py::Dict(_)) => v,
            Some(v) if v.truthy() => return fwd("an envelope that isn't an object"),
            _ => return Ok(None),
        };
        let observed = match envelope.get(BULK_ENVELOPE) {
            Some(v @ Py::Dict(_)) if v.truthy() => v.clone(),
            Some(v) if v.truthy() => return fwd("an observation that isn't an object"),
            _ => return Ok(None),
        };
        let part = |key: &str| observed.get(key).filter(|v| v.truthy());
        let (Some(connector), Some(collection)) = (part("connector"), part("collection")) else {
            return Ok(None);
        };
        let source = match e.body.get("source") {
            Some(v) if v.truthy() => py_str(v)?,
            _ => String::new(),
        };
        if source != format!("{}:{}", py_str(connector)?, py_str(collection)?) {
            return Ok(None);
        }
        Ok(Some((e.body.clone(), observed)))
    }

    /// The name of a collection's first declaration (`declarations`, in append order).
    fn collection_name(&mut self, collection: &str) -> R<Py> {
        let mut scope = SourceScope {
            source: &mut self.tx,
            n: 0,
        };
        let detail = crate::source_records::first_declaration_detail(&mut scope, collection)
            .map_err(|e| {
                Stop::Write(WriteError::Refused {
                    detail: e.to_string(),
                })
            })?;
        let Some(detail) = detail else {
            return Ok(Py::None);
        };
        let Some(detail @ Py::Dict(_)) = detail.as_deref().and_then(pyjson::loads) else {
            return fwd("a collection declaration this can't read");
        };
        // `declarations` skips one naming no connector, and takes the next.
        if !detail.get("connector").is_some_and(Py::truthy) {
            return fwd("a collection declaration naming no connector");
        }
        match detail.get("name") {
            Some(name) => Ok(name.clone()),
            None => fwd("a collection declaration with no name"),
        }
    }

    /// `held_refs(corpus, parts)`.
    pub(crate) fn held_refs(&mut self, parts: &[Py]) -> R<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        for p in parts {
            let Py::Dict(_) = p else { continue };
            let r = match p.get("ref") {
                Some(Py::Str(s)) if !s.is_empty() => s.clone(),
                _ => continue,
            };
            if self.held(&r)?.is_held() && !out.contains(&r) {
                out.push(r);
            }
        }
        Ok(out)
    }

    pub(crate) fn blob_path(&self, digest: &str) -> PathBuf {
        self.root
            .join("artifacts")
            .join("sha256")
            .join(&digest[..2])
            .join(digest)
    }
}

/// A lowercase SHA-256 hex digest: the only name a held file's path is joined from.
pub(crate) fn is_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_hex(data: &[u8]) -> String {
    hex(Sha256::digest(data).as_slice())
}

fn opt(v: &Option<String>) -> Py {
    v.clone().map_or(Py::None, Py::str)
}

pub(crate) fn repr(text: &str) -> R<String> {
    match pyjson::repr(text) {
        Some(r) => Ok(r),
        None => fwd("a repr this can't spell"),
    }
}

// -- the reach rules ------------------------------------------------------------------------------

/// `_asking_turns(cv, expectation)`.
pub(crate) fn asking_turns(rec: &mut Rec<'_, '_>, exp: &str) -> R<Vec<String>> {
    let Some(e) = rec.expectation(Some(exp))? else {
        return Ok(Vec::new());
    };
    if !matches!(e.detail, Py::Dict(_)) {
        return fwd("an expectation whose detail isn't an object");
    }
    if e.detail_get("form")?.is_some_and(Py::truthy) {
        return fwd("a question of a decision form");
    }
    let mut turns: Vec<Option<String>> = vec![e.turn.clone()];
    for asg in rec.children(exp)? {
        if !asg.is("expectation-assigned") {
            continue;
        }
        let Some(under) = asg.detail_text("picked_up_under")? else {
            continue;
        };
        for a in rec.children(&under)? {
            if a.is("work-delegated") && a.about_has(exp)? {
                turns.push(a.turn.clone());
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    for t in turns.into_iter().flatten() {
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    Ok(out)
}

fn asked_with(rec: &mut Rec<'_, '_>, exp: &str) -> R<Vec<Py>> {
    let mut refs: Vec<String> = Vec::new();
    for t in asking_turns(rec, exp)? {
        let parts = rec.parts_of(&t)?;
        for r in rec.held_refs(&parts)? {
            if !refs.contains(&r) {
                refs.push(r);
            }
        }
    }
    Ok(refs
        .into_iter()
        .map(|r| pyjson::dict([("ref", Py::str(r)), ("because", Py::str("asked-with"))]))
        .collect())
}

pub(crate) fn delegated_on_its_turn(rec: &mut Rec<'_, '_>, exp: &Act) -> R<bool> {
    let Some(turn) = exp.turn.clone().filter(|t| !t.is_empty()) else {
        return Ok(false);
    };
    for a in rec.on_turn(&turn)? {
        if a.is("work-delegated") && a.about_has(&exp.id)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn pick_ups(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Vec<Act>> {
    let mut out = Vec::new();
    for a in rec.children(&exp.id)? {
        if a.is("expectation-assigned") && a.detail_get("picked_up_under")?.is_some_and(Py::truthy)
        {
            out.push(a);
        }
    }
    Ok(out)
}

/// `_delegation`: `Some(reach)` when another execution handed this work out.
pub(crate) fn delegation(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Option<Option<Py>>> {
    if delegated_on_its_turn(rec, exp)? {
        return Ok(Some(exp.detail_get("reach")?.cloned()));
    }
    let picked = pick_ups(rec, exp)?;
    if let Some(last) = picked.last() {
        return Ok(Some(last.detail_get("reach")?.cloned()));
    }
    Ok(None)
}

fn raised_by_execution(rec: &mut Rec<'_, '_>, exp: &Act) -> R<bool> {
    if delegation(rec, exp)?.is_some() {
        return Ok(true);
    }
    let acts = if let Some(turn) = exp.turn.clone().filter(|t| !t.is_empty()) {
        rec.on_turn(&turn)?
    } else if let Some(c) = exp.caused_by.clone().filter(|c| !c.is_empty()) {
        rec.children(&c)?
    } else {
        Vec::new()
    };
    for a in &acts {
        if EXECUTION_REQUEST_ACTS.contains(&a.act.as_str()) && a.about_has(&exp.id)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `ADMISSION_TOKEN.findall(text)`: `adm-` and 12 lowercase hex, standing alone.
fn admission_tokens(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let before_ok = |c: u8| !(c.is_ascii_alphanumeric() || c == b'_' || c == b'-');
    let after_ok = |c: u8| !(c.is_ascii_alphanumeric() || c == b'_');
    let mut out = Vec::new();
    let mut i = 0;
    while i + 16 <= b.len() {
        if &b[i..i + 4] == b"adm-"
            && (i == 0 || before_ok(b[i - 1]))
            && b[i + 4..i + 16]
                .iter()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
            && (i + 16 == b.len() || after_ok(b[i + 16]))
        {
            out.push(text[i..i + 16].to_owned());
            i += 16;
        } else {
            i += 1;
        }
    }
    out
}

fn named_by_owner(rec: &mut Rec<'_, '_>, exp_id: &str) -> R<Vec<Py>> {
    let Some(exp) = rec.expectation(Some(exp_id))? else {
        return Ok(Vec::new());
    };
    let Some(turn) = exp.turn.clone().filter(|t| !t.is_empty()) else {
        return Ok(Vec::new());
    };
    if raised_by_execution(rec, &exp)? {
        return Ok(Vec::new());
    }
    let Some(entry) = rec.entry(&turn)? else {
        return Ok(Vec::new());
    };
    if entry.attributed_to != exp.actor
        || entry
            .written_by
            .as_deref()
            .is_some_and(|w| !w.is_empty() && w != "unattributed-local-request")
    {
        return Ok(Vec::new());
    }
    let Some(now) = rec.presented(&turn)? else {
        return Ok(Vec::new());
    };
    if now.deleted {
        return Ok(Vec::new());
    }
    if let Some(by) = &now.edited_by
        && *by != exp.actor
    {
        return Ok(Vec::new());
    }
    let parts = rec.parts_of(&turn)?;
    let mut named: Vec<String> = Vec::new();
    for p in &parts {
        if p.get("type").and_then(Py::as_str) == Some("text")
            && let Some(Py::Str(t)) = p.get("text")
        {
            for tok in admission_tokens(t) {
                if !named.contains(&tok) {
                    named.push(tok);
                }
            }
        }
    }
    let as_parts: Vec<Py> = named
        .into_iter()
        .map(|r| pyjson::dict([("ref", Py::str(r))]))
        .collect();
    Ok(rec
        .held_refs(&as_parts)?
        .into_iter()
        .map(|r| {
            pyjson::dict([
                ("ref", Py::str(r)),
                ("because", Py::str("named-by-owner")),
                ("turn", Py::str(&turn)),
            ])
        })
        .collect())
}

fn referenced_by_request(rec: &mut Rec<'_, '_>, exp: &str) -> R<Vec<Py>> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for t in asking_turns(rec, exp)? {
        for p in rec.parts_of(&t)? {
            if p.get("type").and_then(Py::as_str) != Some("turn") {
                continue;
            }
            let target = match p.get("ref") {
                None | Some(Py::None) => continue,
                Some(Py::Str(s)) if s.is_empty() => continue,
                Some(Py::Str(s)) => s.clone(),
                Some(_) => return fwd("a Turn reference that isn't text"),
            };
            let Some(e) = rec.entry(&target)? else {
                continue;
            };
            if e.def_name.as_deref() != Some("contribution") {
                continue;
            }
            let parts = rec.parts_of(&target)?;
            for r in rec.held_refs(&parts)? {
                if seen.insert(r.clone()) {
                    out.push(pyjson::dict([
                        ("ref", Py::str(r)),
                        ("because", Py::str("referenced")),
                        ("referenced_turn", Py::str(&target)),
                        ("referenced_by", Py::str(&t)),
                    ]));
                }
            }
        }
    }
    Ok(out)
}

/// `object_referenced_by_request`: the held artifact each asking Turn's object reference names,
/// read at the version the author selected (`objectref.for_request(content=False)`), over what the
/// engine said of it before the job ([`Rec::objects`]). One that was not read ahead forwards.
fn object_referenced_by_request(rec: &mut Rec<'_, '_>, exp: &str) -> R<Vec<Py>> {
    let mut out = Vec::new();
    for t in asking_turns(rec, exp)? {
        for p in rec.parts_of(&t)? {
            if p.get("type").and_then(Py::as_str) != Some(OBJECT_PART) || !p.is_dict() {
                continue;
            }
            let Some(r) = crate::objectref::held_artifact(rec.objects.as_ref(), &p)? else {
                continue;
            };
            if rec.held_refs(&[pyjson::dict([("ref", Py::str(&r))])])?.is_empty() {
                continue;
            }
            out.push(pyjson::dict([
                ("ref", Py::str(&r)),
                ("because", Py::str("referenced-object")),
                ("object", p.get("exact").cloned().unwrap_or(Py::None)),
                ("referenced_turn", p.get("ref").cloned().unwrap_or(Py::None)),
                ("referenced_by", Py::str(&t)),
            ]));
        }
    }
    Ok(out)
}

/// The exact addresses of the object references on the asking Turns of this work and of every
/// request it was handed down from (`inherited_from_lineage`'s line): what `available` may ask the
/// engine about, read ahead of the job that asks it.
pub(crate) fn object_addresses(rec: &mut Rec<'_, '_>, exp_id: &str) -> R<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let add = |rec: &mut Rec<'_, '_>, exp: &str, out: &mut Vec<String>| -> R<()> {
        for t in asking_turns(rec, exp)? {
            for p in rec.parts_of(&t)? {
                if let Some(exact) = crate::objectref::readable(&p)?
                    && !out.contains(&exact)
                {
                    out.push(exact);
                }
            }
        }
        Ok(())
    };
    add(rec, exp_id, &mut out)?;
    let Some(exp) = rec.expectation(Some(exp_id))? else {
        return Ok(out);
    };
    let mut seen: HashSet<String> = HashSet::from([exp_id.to_owned()]);
    let mut cur = handed_down_from(rec, &exp)?;
    while let Some(c) = cur {
        if !seen.insert(c.id.clone()) {
            break;
        }
        add(rec, &c.id, &mut out)?;
        cur = handed_down_from(rec, &c)?;
    }
    Ok(out)
}

pub(crate) fn is_finding(rec: &mut Rec<'_, '_>, exp: &Act) -> R<bool> {
    let Some(turn) = exp.turn.clone().filter(|t| !t.is_empty()) else {
        return Ok(false);
    };
    for a in rec.on_turn(&turn)? {
        if a.is("work-discovered") && a.about_has(&exp.id)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `handed_out_under`: the request whose execution handed this work out, by the acts
/// [`delegation`] reads, or `None` if it was not handed out. A child's is its `caused_by`;
/// picked-up work's is what its latest pick-up was under.
pub(crate) fn handed_out_under(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Option<Act>> {
    if delegated_on_its_turn(rec, exp)? {
        return rec.expectation(exp.caused_by.as_deref());
    }
    let picked = pick_ups(rec, exp)?;
    let Some(last) = picked.last() else {
        return Ok(None);
    };
    let under = last.detail_text("picked_up_under")?;
    rec.expectation(under.as_deref())
}

/// `_handed_down_from`.
fn handed_down_from(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Option<Act>> {
    let picked = pick_ups(rec, exp)?;
    if let Some(last) = picked.last() {
        let under = last.detail_text("picked_up_under")?;
        return rec.expectation(under.as_deref());
    }
    if is_finding(rec, exp)? {
        return Ok(None);
    }
    rec.expectation(exp.caused_by.as_deref())
}

/// What `available` gathers, in order, stopping once `target` is among it.
struct Gather {
    why: Vec<Py>,
    target: Option<String>,
}

impl Gather {
    fn add(&mut self, w: Vec<Py>) -> bool {
        self.why.extend(w);
        self.found()
    }

    fn found(&self) -> bool {
        self.target.as_deref().is_some_and(|t| {
            self.why
                .iter()
                .any(|w| w.get("ref").and_then(Py::as_str) == Some(t))
        })
    }
}

fn inherited_from_lineage(rec: &mut Rec<'_, '_>, exp_id: &str, g: &mut Gather) -> R<bool> {
    let Some(exp) = rec.expectation(Some(exp_id))? else {
        return Ok(false);
    };
    let mut seen: HashSet<String> = HashSet::from([exp_id.to_owned()]);
    let mut cur = handed_down_from(rec, &exp)?;
    while let Some(c) = cur {
        if !seen.insert(c.id.clone()) {
            break;
        }
        let up = c.id.clone();
        let wrap = |w: Py| {
            let mut out = pyjson::dict([
                ("ref", w.get("ref").cloned().unwrap_or(Py::None)),
                ("because", Py::str("inherited-from-request")),
                ("request", Py::str(&up)),
                ("source", w.get("because").cloned().unwrap_or(Py::None)),
            ]);
            if let Some(t) = w.get("turn").filter(|t| t.truthy()) {
                out.set("turn", t.clone());
            }
            if let Some(t) = w.get("referenced_turn").filter(|t| t.truthy()) {
                out.set("referenced_turn", t.clone());
            }
            out
        };
        let a = asked_with(rec, &up)?;
        if g.add(a.into_iter().map(wrap).collect()) {
            return Ok(true);
        }
        let n = named_by_owner(rec, &up)?;
        if g.add(n.into_iter().map(wrap).collect()) {
            return Ok(true);
        }
        let r = referenced_by_request(rec, &up)?;
        if g.add(r.into_iter().map(wrap).collect()) {
            return Ok(true);
        }
        let o = object_referenced_by_request(rec, &up)?;
        if g.add(o.into_iter().map(wrap).collect()) {
            return Ok(true);
        }
        cur = handed_down_from(rec, &c)?;
    }
    Ok(false)
}

/// `available(corpus, cv, grant)`, in its order, as far as `target` (all of it with none). The
/// steps this can't take forward.
pub(crate) fn available(rec: &mut Rec<'_, '_>, grant: &Grant, target: Option<&str>) -> R<Vec<Py>> {
    let mut g = Gather {
        why: Vec::new(),
        target: target.map(str::to_owned),
    };
    let Some(exp) = grant.expectation.clone().filter(|e| !e.is_empty()) else {
        return Ok(Vec::new());
    };
    'gather: {
        let a = asked_with(rec, &exp)?;
        if g.add(a) {
            break 'gather;
        }
        let n = named_by_owner(rec, &exp)?;
        if g.add(n) {
            break 'gather;
        }
        let r = referenced_by_request(rec, &exp)?;
        if g.add(r) {
            break 'gather;
        }
        let o = object_referenced_by_request(rec, &exp)?;
        if g.add(o) {
            break 'gather;
        }
        if inherited_from_lineage(rec, &exp, &mut g)? {
            break 'gather;
        }
        let mut returned = Vec::new();
        for a in rec.children(&exp)? {
            if a.is(RETURNED)
                && let Some(r) = a.about_first()?
            {
                returned.push(pyjson::dict([
                    ("ref", r.clone()),
                    ("because", Py::str("returned-under")),
                ]));
            }
        }
        if g.add(returned) {
            break 'gather;
        }
        // `waiting_on(exp)["required"]`: the children delegated with `returns_to`.
        let mut by_child = Vec::new();
        for a in rec.children(&exp)? {
            if !a.is(EXPECTATION) {
                continue;
            }
            if !matches!(a.detail, Py::Dict(_)) {
                return fwd("an expectation whose detail isn't an object");
            }
            let expects = a.detail.get("expects").and_then(Py::as_str);
            if expects == Some("input") || expects == Some("decision") {
                continue;
            }
            if !a.detail.get("returns_to").is_some_and(Py::truthy) {
                continue;
            }
            for c in rec.children(&a.id)? {
                if c.is(RETURNED)
                    && let Some(r) = c.about_first()?
                {
                    by_child.push(pyjson::dict([
                        ("ref", r.clone()),
                        ("because", Py::str("returned-by-child")),
                        ("child", Py::str(&a.id)),
                    ]));
                }
            }
        }
        if g.add(by_child) {
            break 'gather;
        }
        // `awaited_returns(corpus, cv, exp)`: artifacts returned by each awaited work and its
        // continuation line that are reachable in this Conversation (`artifacts.py:835-843`).
        if let Some(e) = rec.expectation(Some(&exp))?
            && let Some(conv) = e.conversation.clone().filter(|c| !c.is_empty())
        {
            let mut awaited: Vec<String> = Vec::new();
            for a in rec.children(&exp)? {
                if !a.is("work-awaited") {
                    continue;
                }
                match a.about_first()? {
                    Some(Py::Str(id)) => {
                        if !awaited.contains(id) {
                            awaited.push(id.clone());
                        }
                    }
                    Some(_) => return fwd("a wait on something that isn't an id"),
                    None => {}
                }
            }
            let mut by_awaited = Vec::new();
            for w in &awaited {
                for r in crate::resumption::awaited_line_returns(rec, w)? {
                    let Py::Str(ref_str) = r else {
                        return fwd("a returned artifact ref that isn't text");
                    };
                    if in_conversation(rec, Some(&conv), &ref_str, Some(&exp))?.is_ok() {
                        by_awaited.push(pyjson::dict([
                            ("ref", Py::Str(ref_str)),
                            ("because", Py::str("returned-by-awaited")),
                            ("awaited", Py::str(w)),
                        ]));
                    }
                }
            }
            if g.add(by_awaited) {
                break 'gather;
            }
        }
        // `drawn_on_by_governed`, from the grant's `delivered`. A mirror that doesn't carry it
        // (an older Python's push) can't say, and forwards wherever a `draws-on` link could.
        if let Some(delivered) = &grant.delivered {
            let w = drawn_on_by_governed(rec, delivered)?;
            g.add(w);
            break 'gather;
        }
        let drawn = match &g.target {
            Some(t) => {
                let t = t.clone();
                rec.exists(LINKS_TO, &[Param::Text(&t), Param::Text("draws-on")])?
            }
            None => rec.exists(ANY_DRAWS_ON, &[])?,
        };
        if drawn {
            return fwd("governing material that draws on held artifacts");
        }
    }
    let mut out: Vec<Py> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for w in g.why {
        let Some(r) = w.get("ref").and_then(Py::as_str).map(str::to_owned) else {
            return fwd("an offered ref that isn't text");
        };
        if seen.insert(r.clone()) {
            // NOT OFFERED WHAT THE DOOR WOULD REFUSE: an acquired file that is no image is
            // read with `read_source`, never `read_artifact`.
            if matches!(acquired_reach(rec, &r)?, Some(Err(_))) {
                continue;
            }
            out.push(w);
        }
    }
    Ok(out)
}

/// `dispatch._offer` of what the door admits this request to read, given what it is told
/// (`delivered`): the lines the run is shown, as a note of its prompt, or "".
pub(crate) fn offer_note(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    delivered: Vec<String>,
) -> R<String> {
    Ok(offered(rec, expectation, delivered)?.0)
}

/// [`offer_note`], and the refs it offers (`offered`, which `objectref.context_lines` is told).
pub(crate) fn offered(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    delivered: Vec<String>,
) -> R<(String, Vec<String>)> {
    let grant = Grant {
        expectation: Some(expectation.to_owned()),
        delivered: Some(delivered),
        ..Grant::default()
    };
    let mut lines = Vec::new();
    let mut refs = Vec::new();
    for why in available(rec, &grant, None)? {
        let Some(r) = why.get("ref").and_then(Py::as_str).map(str::to_owned) else {
            return fwd("an offered ref that isn't text");
        };
        refs.push(r.clone());
        // `describe(corpus, ref, verify=False)`, as far as the line says.
        let possession = rec.held(&r)?;
        let admission = rec
            .entry(&r)?
            .filter(|e| e.family.as_deref() == Some("admission"));
        let said = |value: Option<&Py>| -> R<String> {
            Ok(match value {
                None | Some(Py::None) => "None".into(),
                Some(Py::Str(text)) => text.clone(),
                Some(Py::Int(digits)) => digits.clone(),
                Some(_) => return fwd("an artifact fact an f-string would spell"),
            })
        };
        let state = match &possession {
            Possession::Held(body) if !rec.blob_path(&body.digest).is_file() => "held-but-missing",
            other => other.state(),
        };
        // Only held content has a name, a type and a size to say.
        let described = admission.filter(|_| {
            matches!(possession, Possession::Held(_) | Possession::Purged)
        });
        let envelope = described.as_ref().and_then(|e| e.body.get("envelope"));
        let name = envelope.and_then(|env| env.get("claimed_name"));
        let name = match name {
            Some(name) if name.truthy() => said(Some(name))?,
            _ => "(no name given)".into(),
        };
        lines.push(format!(
            "- {r}: {name} (claimed {}, {} bytes, {state})",
            said(described.as_ref().and_then(|e| e.body.get("payload_type")))?,
            said(envelope.and_then(|env| env.get("size")))?,
        ));
    }
    if lines.is_empty() {
        return Ok((String::new(), refs));
    }
    Ok((
        format!(
            "\n\n---\nARTIFACTS YOU MAY READ. Mentis holds their bytes; read one with your \
             `read_artifact` tool and its reference, and return a file you make with \
             `return_artifact`. Names are metadata.\n{}",
            lines.join("\n")
        ),
        refs,
    ))
}

/// `available(corpus, cv, {"expectation": exp, "delivered": []})`, each reason as Python gives it.
pub(crate) fn available_why(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<Py>> {
    let grant = Grant {
        expectation: Some(expectation.to_owned()),
        delivered: Some(Vec::new()),
        ..Grant::default()
    };
    available(rec, &grant, None)
}

/// The artifact door's exact current available-reach calculation, for a product transaction that
/// must report the same facts without supplying bytes.  No policy is copied into the caller.
pub(crate) fn available_json(
    tx: &mut Txn<'_>,
    root: &Path,
    grant: &Grant,
    objects: Option<&crate::objectref::Readings>,
) -> Result<Vec<serde_json::Value>, Stop> {
    let mut rec = Rec::new(tx, root);
    rec.objects = objects.cloned();
    available(&mut rec, grant, None)?
        .into_iter()
        .map(|value| {
            serde_json::from_str(&value.dumps())
                .map_err(|_| Stop::Forward("an offered artifact reason this can't spell as JSON"))
        })
        .collect()
}

/// `Corpus.stands(id)["stands"]` and `["superseded_by"]`, for these ids, read in the job.
pub(crate) fn standings(rec: &mut Rec<'_, '_>, ids: &[String]) -> R<HashMap<String, (bool, bool)>> {
    let ids: Vec<Id> = ids.iter().map(|i| Id(i.clone())).collect();
    let mut scope = rec.scope();
    let got = rules::standing_many(&mut scope, &ids, None).map_err(|e| {
        Stop::Write(WriteError::Refused {
            detail: e.to_string(),
        })
    })?;
    Ok(got
        .into_iter()
        .map(|(id, s)| (id.0, (s.stands, !s.superseded_by.is_empty())))
        .collect())
}

/// `drawn_on_by_governed(corpus, cv, delivered)`: what standing governing material this run was
/// told draws on (`Conversations.drawn_on`), where that is a held artifact.
fn drawn_on_by_governed(rec: &mut Rec<'_, '_>, delivered: &[String]) -> R<Vec<Py>> {
    let mut eids: Vec<String> = Vec::new();
    for d in delivered {
        if d.starts_with("ent-") && !eids.contains(d) {
            eids.push(d.clone());
        }
    }
    let mut out = Vec::new();
    if eids.is_empty() {
        return Ok(out);
    }
    let standing = standings(rec, &eids)?;
    for eid in &eids {
        if !standing.get(eid).is_some_and(|s| s.0) {
            continue;
        }
        let Some(kind) = rec.entry(eid)?.and_then(|e| e.def_name) else {
            continue;
        };
        let mut knowing = None;
        let mut odd = false;
        rec.tx.query(KNOWING, &[Param::Text(&kind)], &mut |row| {
            match json_col(row, 0)? {
                Some(body @ Py::Dict(_)) => knowing = body.get("knowing").cloned(),
                Some(b) if !b.truthy() => {}
                _ => odd = true,
            }
            Ok(Flow::Stop)
        })?;
        if odd {
            return fwd("a Kind definition this can't read");
        }
        if knowing.as_ref().and_then(Py::as_str) != Some("how") {
            continue;
        }
        let mut links: Vec<(String, Option<String>, Py)> = Vec::new();
        let mut bad = false;
        rec.tx.query(
            LINKS_FROM,
            &[Param::Text(eid), Param::Text("draws-on")],
            &mut |row| {
                let Some(body) = json_col(row, 2)? else {
                    bad = true;
                    return Ok(Flow::Stop);
                };
                links.push((
                    text_col(row, 0)?.unwrap_or_default(),
                    text_col(row, 1)?,
                    body,
                ));
                Ok(Flow::Continue)
            },
        )?;
        if bad {
            return fwd("a link body this can't read");
        }
        let ids: Vec<String> = links.iter().map(|l| l.0.clone()).collect();
        let ended = standings(rec, &ids)?;
        for (id, to, body) in links {
            if ended.get(&id).is_some_and(|s| s.1) {
                continue;
            }
            let Some(to) = to.filter(|t| !t.is_empty()) else {
                continue;
            };
            // Only an Admission is a held artifact, and `inert_refusal` refuses none: it is no
            // node, no deletion and no link. Any other target lists nothing here.
            let Some(e) = rec.entry(&to)? else { continue };
            if e.family.as_deref() != Some("admission") {
                continue;
            }
            if !rec.held(&to)?.is_held() {
                continue;
            }
            let body = match body {
                b @ Py::Dict(_) => b,
                b if !b.truthy() => Py::Dict(Vec::new()),
                _ => return fwd("a draws-on body that isn't an object"),
            };
            let label = match body.get("label") {
                Some(l) if l.truthy() => l.clone(),
                _ => Py::str(""),
            };
            out.push(pyjson::dict([
                ("ref", Py::str(&to)),
                ("because", Py::str("drawn-on-by-governed")),
                ("governing", Py::str(eid)),
                ("role", body.get("role").cloned().unwrap_or(Py::None)),
                ("label", label),
            ]));
        }
    }
    Ok(out)
}

pub(crate) fn restriction_of(rec: &mut Rec<'_, '_>, exp: Option<&str>) -> R<Option<String>> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut cur = rec.expectation(exp)?;
    while let Some(c) = cur {
        if !seen.insert(c.id.clone()) {
            break;
        }
        if rec.children(&c.id)?.iter().any(|a| a.is(RESTRICTED)) {
            return Ok(Some(c.id));
        }
        cur = rec.expectation(c.caused_by.as_deref())?;
    }
    Ok(None)
}

pub(crate) fn lineage(rec: &mut Rec<'_, '_>, exp: Option<&str>) -> R<HashSet<String>> {
    let mut out = HashSet::new();
    let mut cur = rec.expectation(exp)?;
    while let Some(c) = cur {
        if !out.insert(c.id.clone()) {
            break;
        }
        cur = rec.expectation(c.caused_by.as_deref())?;
    }
    Ok(out)
}

pub(crate) fn producing_act(rec: &mut Rec<'_, '_>, r: &str) -> R<Option<Act>> {
    for (_, from) in rec.links_to(r, PRODUCED)? {
        if let Some(a) = rec.act(from.as_deref())? {
            return Ok(Some(a));
        }
    }
    Ok(None)
}

pub(crate) fn live(rec: &mut Rec<'_, '_>, turn: &str) -> R<bool> {
    Ok(rec.presented(turn)?.is_some_and(|n| !n.deleted))
}

fn result_turns(rec: &mut Rec<'_, '_>, made: &Act) -> R<Vec<String>> {
    let Some(execution) = made.execution.clone().filter(|e| !e.is_empty()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for a in rec.of_execution(&execution)? {
        let Some(turn) = a.turn.clone().filter(|t| !t.is_empty()) else {
            continue;
        };
        if !a.is("result-returned") {
            continue;
        }
        if let Some(start) = rec.act(a.caused_by.as_deref())?
            && start.caused_by == made.caused_by
        {
            out.push(turn);
        }
    }
    Ok(out)
}

fn producer(made: &Act, full: bool) -> Py {
    if full {
        pyjson::dict([
            ("act", Py::str(&made.id)),
            ("kind", Py::str(&made.act)),
            ("actor", opt(&made.actor)),
            ("execution", opt(&made.execution)),
            ("expectation", opt(&made.caused_by)),
        ])
    } else {
        pyjson::dict([("act", Py::str(&made.id)), ("kind", Py::str(&made.act))])
    }
}

/// `in_conversation(corpus, cv, conversation, ref, reader=reader)`.
pub(crate) fn in_conversation(
    rec: &mut Rec<'_, '_>,
    conversation: Option<&str>,
    r: &str,
    reader: Option<&str>,
) -> R<Result<Py, String>> {
    let st = rec.held(r)?;
    if !st.is_held() {
        return Ok(Err(format!("it is {}", st.state())));
    }
    let made = producing_act(rec, r)?;
    if let Some(made) = made.as_ref().filter(|m| held_by_its_returner(m))
        && let Some(here) = conversation
    {
        return posted_by_returner(rec, here, r, made);
    }
    let Some(made) = made.filter(|m| m.conversation.as_deref() == conversation) else {
        return Ok(Err("it is not held in this Conversation".into()));
    };
    let conv = conversation.map_or(Py::None, Py::str);
    if made.is(RETURNED) {
        let barred = match made.caused_by.as_deref().filter(|c| !c.is_empty()) {
            Some(c) => restriction_of(rec, Some(c))?,
            None => None,
        };
        if let Some(barred) = barred {
            let ok = lineage(rec, reader)?.contains(&barred)
                || match reader.filter(|r| !r.is_empty()) {
                    Some(rd) => lineage(rec, made.caused_by.as_deref())?.contains(rd),
                    None => false,
                };
            if !ok {
                return Ok(Err(format!(
                    "it was returned under restricted work ({barred})"
                )));
            }
        }
        let mut carriers: Vec<String> = Vec::new();
        for t in made
            .turn
            .clone()
            .into_iter()
            .chain(result_turns(rec, &made)?)
        {
            if !t.is_empty() && !carriers.contains(&t) {
                carriers.push(t);
            }
        }
        if !carriers.is_empty() {
            let mut any = false;
            for t in &carriers {
                if live(rec, t)? {
                    any = true;
                    break;
                }
            }
            if !any {
                return Ok(Err(
                    "every Turn that carried the work that returned it has been deleted".into(),
                ));
            }
        }
        return Ok(Ok(pyjson::dict([
            ("ref", Py::str(r)),
            ("because", Py::str("returned-in-conversation")),
            ("conversation", conv),
            ("producer", producer(&made, true)),
        ])));
    }
    if let Some(first) = made.turn.clone().filter(|t| !t.is_empty()) {
        let parts = rec.parts_of(&first)?;
        if rec.held_refs(&parts)?.iter().any(|x| x == r) {
            return Ok(Ok(pyjson::dict([
                ("ref", Py::str(r)),
                ("because", Py::str("posted-in-conversation")),
                ("conversation", conv),
                ("turn", Py::str(first)),
                ("producer", producer(&made, true)),
            ])));
        }
    }
    fwd("an attachment no longer on the Turn it came in on")
}

/// `_held_by_its_returner(made)`: a file a hand-started session held WITHOUT a request -- returned,
/// in no Conversation, under no work.
fn held_by_its_returner(made: &Act) -> bool {
    made.is(RETURNED)
        && made.conversation.as_deref().is_none_or(str::is_empty)
        && made.caused_by.as_deref().is_none_or(str::is_empty)
}

/// `_returner_posts(corpus, cv, ref, made, conversation)`: the live Turns whoever returned `r`
/// wrote that carry it, as (Conversation, Turn) in record order, read off that Participant's own
/// acts -- in `conversation` only, when one is named.
fn returner_posts(
    rec: &mut Rec<'_, '_>,
    r: &str,
    made: &Act,
    conversation: Option<&str>,
) -> R<Vec<(String, String)>> {
    let mut out = Vec::new();
    let Some(actor) = made.actor.clone().filter(|a| !a.is_empty()) else {
        return Ok(out);
    };
    let mut seen: HashSet<String> = HashSet::new();
    for a in rec.of_actor(&actor)? {
        let (Some(here), Some(turn)) = (
            a.conversation.clone().filter(|c| !c.is_empty()),
            a.turn.clone().filter(|t| !t.is_empty()),
        ) else {
            continue;
        };
        if seen.contains(&turn) || conversation.is_some_and(|c| c != here) {
            continue;
        }
        seen.insert(turn.clone());
        let by = rec.entry(&turn)?.and_then(|e| e.attributed_to);
        if by.as_deref() != Some(actor.as_str()) || !live(rec, &turn)? {
            continue;
        }
        let parts = rec.parts_of(&turn)?;
        if rec.held_refs(&parts)?.iter().any(|x| x == r) {
            out.push((here, turn));
        }
    }
    Ok(out)
}

/// `_posted_by_returner`: a file held by its returner and no work is held in `conversation` while
/// a live Turn there BY WHOEVER RETURNED IT carries it; somebody else quoting it does not place it.
fn posted_by_returner(
    rec: &mut Rec<'_, '_>,
    conversation: &str,
    r: &str,
    made: &Act,
) -> R<Result<Py, String>> {
    if let Some((_, turn)) = returner_posts(rec, r, made, Some(conversation))?.into_iter().next() {
        return Ok(Ok(pyjson::dict([
            ("ref", Py::str(r)),
            ("because", Py::str("posted-in-conversation")),
            ("conversation", Py::str(conversation)),
            ("turn", Py::str(turn)),
            (
                "producer",
                pyjson::dict([
                    ("act", Py::str(&made.id)),
                    ("kind", Py::str(&made.act)),
                    ("actor", opt(&made.actor)),
                    ("execution", opt(&made.execution)),
                    ("expectation", Py::None),
                ]),
            ),
        ])));
    }
    Ok(Err(
        "no live Turn in this Conversation by whoever returned it carries it".into(),
    ))
}

/// `artifacts.SESSION_RETURNED`, `artifacts.SESSION_PARTICIPATES`.
const SESSION_RETURNED: &str = "returned-by-this-participant";
const SESSION_PARTICIPATES: &str = "in-a-conversation-it-takes-part-in";

/// `participation(cv, participant, conversation)`: how a Participant takes part in a Conversation
/// -- `joined` (a `participates-in` link: it opened it, was summoned into it or added), `posted`
/// (the author of a live Turn there) or `addressed` (named in a live Turn's `addressed_to`) -- or
/// `None`.
pub(crate) fn participation(
    rec: &mut Rec<'_, '_>,
    participant: &str,
    conversation: &str,
) -> R<Option<&'static str>> {
    if participant.is_empty() || conversation.is_empty() {
        return Ok(None);
    }
    if rec
        .links_to(conversation, PARTICIPATES_IN)?
        .iter()
        .any(|(_, from)| from.as_deref() == Some(participant))
    {
        return Ok(Some("joined"));
    }
    for (_, turn) in rec.links_to(conversation, IN_CONVERSATION)? {
        let Some(turn) = turn.filter(|t| !t.is_empty()) else {
            continue;
        };
        let Some(entry) = rec.entry(&turn)? else {
            continue;
        };
        if entry.def_name.as_deref() != Some("contribution") {
            continue;
        }
        let Some(now) = rec.presented(&turn)? else {
            continue;
        };
        if now.deleted {
            continue;
        }
        if entry.attributed_to.as_deref() == Some(participant) {
            return Ok(Some("posted"));
        }
        let addressed = match now.body.get("addressed_to") {
            Some(Py::List(to)) => to.iter().any(|p| p.as_str() == Some(participant)),
            _ => false,
        };
        if addressed {
            return Ok(Some("addressed"));
        }
    }
    Ok(None)
}

/// `session_reach(corpus, cv, grant, ref)`: what a hand-started session reaches -- NOT BRAIN-WIDE.
/// With a request it carries named in `under` (on the grant by `session_work::carried_grant`), what
/// a run carrying it reaches; an acquired file as anybody's read; a file its own Participant
/// returned; a file held in a Conversation its Participant takes part in, by `in_conversation`'s
/// rule. Nothing else.
fn session_reach(rec: &mut Rec<'_, '_>, grant: &Grant, r: &str) -> R<Result<Py, String>> {
    let mut why_not = "this session names no request in `under`".to_owned();
    if grant.expectation.as_deref().is_some_and(|e| !e.is_empty()) {
        match run_reachable(rec, grant, r)? {
            Ok(got) => return Ok(Ok(got)),
            Err(not) => why_not = not,
        }
    }
    if let Some(acquired) = acquired_reach(rec, r)? {
        return Ok(acquired);
    }
    let st = rec.held(r)?;
    if !st.is_held() {
        return Ok(Err(format!("it is {}", st.state())));
    }
    let Some(made) = producing_act(rec, r)? else {
        return Ok(Err("nothing in the record brought it in".into()));
    };
    let me = grant.participant.clone().unwrap_or_default();
    if made.is(RETURNED) && !me.is_empty() && made.actor.as_deref() == Some(me.as_str()) {
        return Ok(Ok(pyjson::dict([
            ("ref", Py::str(r)),
            ("because", Py::str(SESSION_RETURNED)),
            ("producer", producer(&made, true)),
        ])));
    }
    let conversation = made.conversation.clone().filter(|c| !c.is_empty());
    if conversation.is_none() && !held_by_its_returner(&made) {
        return Ok(Err(format!(
            "{why_not}; it is held in no Conversation, and this session's Participant did not \
             return it"
        )));
    }
    let places = match &conversation {
        Some(c) => vec![c.clone()],
        None => {
            let mut places: Vec<String> = Vec::new();
            for (here, _) in returner_posts(rec, r, &made, None)? {
                if !places.contains(&here) {
                    places.push(here);
                }
            }
            places
        }
    };
    for here in places {
        let Some(how) = participation(rec, &me, &here)? else {
            continue;
        };
        return Ok(match in_conversation(rec, Some(&here), r, None)? {
            Err(not_here) => Err(format!("{why_not}; {not_here}")),
            Ok(mut got) => {
                let held_as = got.get("because").cloned().unwrap_or(Py::None);
                got.set("because", Py::str(SESSION_PARTICIPATES));
                got.set("held_as", held_as);
                got.set("participation", Py::str(how));
                Ok(got)
            }
        });
    }
    Ok(Err(match &conversation {
        Some(c) => format!(
            "{why_not}; it is held in {}, which this session's Participant does not take part in \
             (has not posted in, opened, been addressed or summoned in)",
            repr(c)?
        ),
        None => format!(
            "{why_not}; it is held in no Conversation this session's Participant takes part in \
             (has posted in, opened, been addressed or summoned in)"
        ),
    }))
}

/// `reach_of(cv, expectation)`: (reach, Conversation, because).
pub(crate) fn reach_of(
    rec: &mut Rec<'_, '_>,
    exp: Option<&str>,
) -> R<(Option<&'static str>, Option<String>, String)> {
    let Some(e) = rec.expectation(exp)? else {
        return Ok((None, None, "this execution carries no request".into()));
    };
    if let Some(reach) = delegation(rec, &e)? {
        if reach.as_ref().and_then(Py::as_str) == Some(REACH_CONVERSATION) {
            return Ok((
                Some(REACH_CONVERSATION),
                e.conversation.clone(),
                "delegated work whose delegation widened it to the Conversation".into(),
            ));
        }
        return Ok((
            Some(REACH_WORK),
            e.conversation.clone(),
            "delegated work is bounded to what its delegation handed it and its own lineage".into(),
        ));
    }
    if e.detail_get("reach")?.and_then(Py::as_str) == Some(REACH_WORK) {
        return Ok((
            Some(REACH_WORK),
            e.conversation.clone(),
            "the request was bounded to what it was made with".into(),
        ));
    }
    Ok((
        Some(REACH_CONVERSATION),
        e.conversation.clone(),
        "work asked for directly in this Conversation, not delegated by another execution".into(),
    ))
}

#[derive(Clone, Debug)]
pub(crate) struct PerspectiveRun {
    pub(crate) request: String,
    pub(crate) id: String,
    pub(crate) execution: String,
    pub(crate) actor: String,
    pub(crate) seq: i64,
}

/// Python Perspective `_run_for`, composed from the artifact door's own lineage and reach rules.
/// The inner refusal names the product distinction; an outer stop means Rust cannot prove parity.
pub(crate) fn perspective_run(
    tx: &mut Txn<'_>,
    root: &Path,
    bound: &str,
    execution: Option<&str>,
) -> R<Result<Option<PerspectiveRun>, &'static str>> {
    let mut rec = Rec::new(tx, root);
    let start = if let Some(execution) = execution.filter(|value| !value.is_empty()) {
        let start = rec.of_execution(execution)?
            .into_iter()
            .rev()
            .find(|act| act.is("execution-started"));
        let Some(start) = start else { return Ok(Err("no-start")); };
        Some(start)
    } else {
        rec.children(bound)?
            .into_iter()
            .rev()
            .find(|act| act.is("execution-started"))
    };
    let Some(start) = start else { return Ok(Ok(None)); };
    let Some(actual) = start.caused_by.clone().filter(|value| !value.is_empty()) else {
        return Ok(Err("not-lineage"));
    };
    if execution.is_some() {
        let mut current = rec.expectation(Some(&actual))?;
        let mut seen = HashSet::new();
        while let Some(row) = current.clone() {
            if row.id == bound { break; }
            if !seen.insert(row.id.clone()) { return Ok(Err("not-lineage")); }
            current = handed_down_from(&mut rec, &row)?;
        }
        if current.as_ref().map(|row| row.id.as_str()) != Some(bound) {
            return Ok(Err("not-lineage"));
        }
    }
    let latest = rec.children(&actual)?.into_iter().rev()
        .find(|act| act.is("execution-started"));
    if latest.as_ref().map(|act| act.id.as_str()) != Some(start.id.as_str()) {
        return Ok(Err("not-latest"));
    }
    if reach_of(&mut rec, Some(&actual))?.0 != Some(REACH_WORK) {
        return Ok(Err("not-work"));
    }
    let Some(execution) = start.execution.clone().filter(|value| !value.is_empty()) else {
        return Ok(Err("no-start"));
    };
    let Some(actor) = start.actor.clone().filter(|value| !value.is_empty()) else {
        return Ok(Err("no-start"));
    };
    Ok(Ok(Some(PerspectiveRun {
        request: actual, id: start.id, execution, actor, seq: start.seq,
    })))
}

pub(crate) fn asked_with_refs(
    tx: &mut Txn<'_>, root: &Path, request: &str,
) -> R<Vec<String>> {
    let mut rec = Rec::new(tx, root);
    asked_with(&mut rec, request)?.into_iter().map(|why| {
        why.get("ref").and_then(Py::as_str).map(str::to_owned)
            .ok_or(Stop::Forward("an asked-with ref that isn't text"))
    }).collect()
}

/// `artifacts.MAGNET_OWN`.
const MAGNET_OWN: &str = "magnet-own-material";

/// `artifacts.deleted_from(corpus, cv, ref)`, as far as whether it names a deletion.
pub(crate) fn deleted_from(rec: &mut Rec<'_, '_>, r: &str) -> R<bool> {
    match producing_act(rec, r)? {
        Some(made) => came_in_deleted(rec, &made),
        None => Ok(false),
    }
}

/// Whether the Turn or Conversation the bytes came in on, for a return or an attachment, now
/// reads as deleted.
fn came_in_deleted(rec: &mut Rec<'_, '_>, made: &Act) -> R<bool> {
    if !(made.is(RETURNED) || made.is(SUBMITTED)) {
        return Ok(false);
    }
    if let Some(c) = made.conversation.clone().filter(|c| !c.is_empty())
        && rec.presented(&c)?.is_some_and(|n| n.deleted)
    {
        return Ok(true);
    }
    let mut carriers: Vec<String> = made.turn.clone().into_iter().collect();
    if made.is(RETURNED) {
        carriers.extend(result_turns(rec, made)?);
    }
    let mut seen: HashSet<String> = HashSet::new();
    carriers.retain(|t| !t.is_empty() && seen.insert(t.clone()));
    if carriers.is_empty() {
        return Ok(false);
    }
    for t in &carriers {
        if live(rec, t)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `worker._deleted_marking(surface, ref)`: the `deleted` facts and the `note` an answer showing
/// these bytes' name and size carries, when what they came in on has been deleted.
pub(crate) fn deleted_marking(rec: &mut Rec<'_, '_>, r: &str) -> R<Option<(Py, String)>> {
    let Some(made) = producing_act(rec, r)? else {
        return Ok(None);
    };
    if !(made.is(RETURNED) || made.is(SUBMITTED)) {
        return Ok(None);
    }
    if let Some(conversation) = made.conversation.clone().filter(|c| !c.is_empty())
        && let Some(gone) = marking_of(rec, &conversation)?
    {
        return Ok(Some(gone));
    }
    let mut carriers: Vec<String> = made.turn.clone().into_iter().collect();
    if made.is(RETURNED) {
        carriers.extend(result_turns(rec, &made)?);
    }
    let mut seen: HashSet<String> = HashSet::new();
    carriers.retain(|t| !t.is_empty() && seen.insert(t.clone()));
    for t in &carriers {
        if live(rec, t)? {
            return Ok(None);
        }
    }
    match carriers.first() {
        Some(first) => marking_of(rec, first),
        None => Ok(None),
    }
}

/// `artifacts._deletion(corpus, ref)` as `_deleted_marking` says it.
fn marking_of(rec: &mut Rec<'_, '_>, r: &str) -> R<Option<(Py, String)>> {
    if !rec.presented(r)?.is_some_and(|now| now.deleted) {
        return Ok(None);
    }
    let Some(deletion) = crate::versions::deletion_of(rec, r)? else {
        return fwd("an entry deleted by a record this can't read");
    };
    let kind = rec.entry(r)?.and_then(|entry| entry.def_name.clone());
    let what = match kind.as_deref() {
        Some("contribution") => "turn",
        Some(kind) if !kind.is_empty() => kind,
        _ => "entry",
    };
    let facts = pyjson::dict([
        ("what", Py::str(what)),
        ("ref", Py::str(r)),
        ("when", deletion.at.map_or(Py::None, Py::Float)),
        ("by", Py::opt_str(deletion.by.as_deref())),
    ]);
    let note = format!(
        "DELETED MATERIAL: this came in on a {what} that has been deleted ({r}). Mark any \
         passage that uses it as deleted material."
    );
    Ok(Some((facts, note)))
}

/// `artifacts.sniffed(corpus, digest)`: what held bytes are by their own signature, without
/// reading them whole, as `(content_type, view)`; `None` when no file is there.
pub(crate) fn sniffed(rec: &Rec<'_, '_>, digest: &str) -> Option<(Py, &'static str)> {
    if !is_digest(digest) {
        return None;
    }
    let head = head_of(&rec.blob_path(digest))?;
    Some(match signature(&head) {
        None => (Py::None, "other"),
        Some(kind) if kind == "application/pdf" => (Py::str(kind), "pdf"),
        Some(kind) => (Py::str(kind), "image"),
    })
}

/// `artifacts.magnet_own_reach`: `Some` when a Magnet-confined grant reaches this Magnet's own held
/// material (or is refused it for being gone, deleted or restricted), `None` when this is not that
/// case and the ordinary rules decide.
fn magnet_own_reach(rec: &mut Rec<'_, '_>, grant: &Grant, r: &str) -> R<Option<Result<Py, String>>> {
    let Some((_, Some(mid))) = crate::magnet_scope::parsed(&grant.scope) else {
        return Ok(None);
    };
    if r.is_empty() || !crate::magnet_scope::own_material(rec, mid, r)? {
        return Ok(None);
    }
    // `describe(verify=False)["state"]`: own material is held (`own_material` read it so), and a
    // held blob missing or corrupt is in the held family too; `artifact_bytes` refuses those after.
    let st = rec.held(r)?;
    if !st.is_held() {
        return Ok(Some(Err(format!("it is {}", st.state()))));
    }
    let made = producing_act(rec, r)?;
    if let Some(made) = made.as_ref()
        && came_in_deleted(rec, made)?
    {
        return Ok(Some(Err(
            "the Magnet material it belongs to has been deleted".into(),
        )));
    }
    if let Some(c) = made.as_ref().and_then(|m| m.caused_by.clone()).filter(|c| !c.is_empty())
        && let Some(barred) = restriction_of(rec, Some(&c))?
        && !lineage(rec, grant.expectation.as_deref())?.contains(&barred)
    {
        return Ok(Some(Err(format!(
            "it was produced under restricted work ({barred})"
        ))));
    }
    Ok(Some(Ok(pyjson::dict([
        ("ref", Py::str(r)),
        ("because", Py::str(MAGNET_OWN)),
        ("magnet", Py::str(mid)),
        ("scope", Py::str(&grant.scope)),
        (
            "reach",
            Py::str(format!(
                "this execution is confined to Magnet {mid}'s collection scope, and this is that Magnet's own held material"
            )),
        ),
    ]))))
}

/// `artifacts.reachable` for a worker, organising or Magnet-scoped grant: `Ok(why)` or
/// `Err(why_not)`.
pub(crate) fn reachable(rec: &mut Rec<'_, '_>, grant: &Grant, r: &str) -> R<Result<Py, String>> {
    // A hand-started session's reach is its own (`session_reach`), the ordinary rule for the
    // request it names in `under`.
    if grant.scope == "manual-session" {
        return session_reach(rec, grant, r);
    }
    run_reachable(rec, grant, r)
}

/// `reachable(..., as_run=True)`: what a run carrying the grant's request reaches.
fn run_reachable(rec: &mut Rec<'_, '_>, grant: &Grant, r: &str) -> R<Result<Py, String>> {
    let access = crate::read_access::caretaker(rec, grant)?;
    if !access.is_caretaker()
        && let Some(own) = magnet_own_reach(rec, grant, r)?
    {
        return Ok(own);
    }
    // Source acquisitions retain their own image/read_source contract. Awareness never
    // traverses an external connector or turns an acquired document into an artifact.
    if let Some(acquired) = acquired_reach(rec, r)? {
        return Ok(acquired);
    }
    // THE CARETAKER'S HELD EVIDENCE (`read_access`'s module comment is the rule). What it does not
    // admit falls through to the ordinary rules below, so awareness never loses reach an ordinary
    // run in the same position has (review N3).
    let mut caretaker_refused: Option<String> = None;
    if let crate::read_access::ReadAccess::Caretaker {
        owner,
        designation,
        participant,
        origin,
    } = access
    {
        match caretaker_evidence(rec, r, &owner)? {
            Ok(made) => {
                let restriction = restriction_of(rec, made.caused_by.as_deref())?;
                return Ok(Ok(pyjson::dict([
                    ("ref", Py::str(r)),
                    ("because", Py::str("caretaker-held-evidence")),
                    ("owner", Py::str(owner)),
                    ("designation", Py::str(designation)),
                    ("participant", Py::str(participant)),
                    ("stewardship", Py::str(origin)),
                    ("conversation", opt(&made.conversation)),
                    ("turn", opt(&made.turn)),
                    ("producer", producer(&made, true)),
                    ("restriction", Py::opt_str(restriction.as_deref())),
                ])));
            }
            Err(why_not) => caretaker_refused = Some(why_not),
        }
    }
    let refused = |why_not: String| match &caretaker_refused {
        // A protection that held against the Caretaker is the one said: the ordinary reason
        // ("not offered") would hide why its awareness did not reach it.
        Some(held) => format!("{held}; and {why_not}"),
        None => why_not,
    };
    for w in available(rec, grant, Some(r))? {
        if w.get("ref").and_then(Py::as_str) == Some(r) {
            return Ok(Ok(w));
        }
    }
    let exp = grant.expectation.clone().filter(|e| !e.is_empty());
    let (reach, here, because) = reach_of(rec, exp.as_deref())?;
    if reach != Some(REACH_CONVERSATION) {
        return Ok(Err(refused(format!(
            "it was not offered to this execution, and {because}"
        ))));
    }
    if let Some(c) = grant.conversation.as_deref().filter(|c| !c.is_empty())
        && Some(c) != here.as_deref()
    {
        return Ok(Err(refused(
            "the grant and its request name different Conversations".into(),
        )));
    }
    match in_conversation(rec, here.as_deref(), r, exp.as_deref())? {
        Ok(mut got) => {
            got.set("reach", Py::str(because));
            Ok(Ok(got))
        }
        Err(why_not) => Ok(Err(refused(format!(
            "it was not offered to this execution, and {why_not}"
        )))),
    }
}

/// What the Caretaker's awareness reaches of held evidence: the producing act of a held artifact a
/// run returned or a person attached, in any Conversation, or why not. THE PROTECTIONS THAT STILL
/// HOLD (owner direction 2026-12-07, N2) -- ordinary Conversation boundaries, offering, and a
/// restriction an AGENT chose for work it delegated do not:
///
/// - erasure and purge: only held material (held, or held with its bytes missing or corrupt,
///   which `artifact_bytes` then refuses) is reached; purged, never-held and unknown are not;
/// - owner-marked confidentiality: a return made under work THE OWNER restricted (a
///   `work-restricted` act the owner recorded on any request of its lineage) is refused; only
///   that line's own lineage reaches it, by the ordinary rule;
/// - credentials and connectors: nothing here reads a connector, a credential store or an
///   acquired observation (`acquired_reach` answers those first, by `read_source`'s contract),
///   and no credential material is record evidence;
/// - deleted material is reached, MARKED (`deleted_marking`), and never handed on
///   (`deleted_handoff`).
pub(crate) fn caretaker_evidence(
    rec: &mut Rec<'_, '_>,
    r: &str,
    owner: &str,
) -> R<Result<Act, String>> {
    let state = rec.held(r)?;
    if !state.is_held() {
        return Ok(Err(format!("it is {}", state.state())));
    }
    let Some(made) =
        producing_act(rec, r)?.filter(|made| made.is(RETURNED) || made.is(SUBMITTED))
    else {
        return Ok(Err(
            "it is not an artifact returned by a run or attached by a person".into(),
        ));
    };
    if let Some(barred) = owner_restricted(rec, made.caused_by.as_deref(), owner)? {
        return Ok(Err(format!(
            "it was returned under work the owner restricted ({barred}): the owner's restriction \
             is confidentiality, which holds against the Caretaker too"
        )));
    }
    Ok(Ok(made))
}

/// The request of `exp`'s lineage the OWNER restricted (a `work-restricted` act whose actor is the
/// owner), or `None`. A restriction an agent recorded for work it delegated is reach discipline,
/// not the owner's confidentiality, and is not this.
pub(crate) fn owner_restricted(
    rec: &mut Rec<'_, '_>,
    exp: Option<&str>,
    owner: &str,
) -> R<Option<String>> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut cur = rec.expectation(exp)?;
    while let Some(c) = cur {
        if !seen.insert(c.id.clone()) {
            break;
        }
        if rec
            .children(&c.id)?
            .iter()
            .any(|a| a.is(RESTRICTED) && a.actor.as_deref() == Some(owner))
        {
            return Ok(Some(c.id));
        }
        cur = rec.expectation(c.caused_by.as_deref())?;
    }
    Ok(None)
}

/// `artifacts.reach_of(cv, expectation)["reach"] == "conversation"`: whether this work reaches its
/// Conversation itself, which is the only work that can pass that reach on.
pub(crate) fn reaches_conversation(rec: &mut Rec<'_, '_>, expectation: &str) -> R<bool> {
    Ok(reach_of(rec, Some(expectation))?.0 == Some(REACH_CONVERSATION))
}

/// `artifacts.restrict(cv, expectation, by=by, because=because)`: record that this work's returns
/// are its own. The caller has checked that `because` says why.
pub(crate) fn restrict(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    by: &str,
    because: &str,
    at: f64,
    id: String,
) -> R<String> {
    let Some(exp) = rec.expectation(Some(expectation))? else {
        return fwd("a restriction of something that is not a request");
    };
    rec.tx.append_act(&mentis_record::write::ActRecord {
        id: id.clone(),
        at,
        actor: by.to_owned(),
        act: RESTRICTED.into(),
        conversation: exp.conversation.clone(),
        turn: exp.turn.clone(),
        execution: None,
        runtime: None,
        because: Some(because.to_owned()),
        caused_by: Some(expectation.to_owned()),
        about: Some(Py::List(vec![Py::str(expectation)])),
        detail: None,
    })?;
    rec.forget();
    Ok(id)
}

/// `artifacts.deleted_handoff(corpus, cv, why, ref)`: why material read only as the Caretaker's
/// held evidence may not be passed on, or `None`. The Caretaker reads deleted material, marked;
/// a delegation or a reply would hand it to a reader that sees it as ordinary offered material,
/// unmarked. Nothing new is built on deleted material (as `delegate::usable` refuses a deleted
/// Turn reference), so the handoff is refused.
pub(crate) fn deleted_handoff(rec: &mut Rec<'_, '_>, why: &Py, r: &str) -> R<Option<String>> {
    if why.get("because").and_then(Py::as_str) != Some("caretaker-held-evidence") {
        return Ok(None);
    }
    let Some((facts, _)) = deleted_marking(rec, r)? else {
        return Ok(None);
    };
    let what = facts.get("what").and_then(Py::as_str).unwrap_or("entry").to_owned();
    let gone = facts.get("ref").and_then(Py::as_str).unwrap_or("").to_owned();
    Ok(Some(format!(
        "it came in on a {what} that has been deleted ({gone}), and nothing new is built on \
         deleted material"
    )))
}

/// What `delegate` asks of an artifact it hands on (`artifacts.reachable`, then
/// `describe(verify=False)["state"]`, then `artifacts.part(ref, corpus=corpus)`): the Turn part
/// naming it, or why it is not this execution's to hand on, in Python's words. Only artifacts
/// this execution may read itself: handing on is not a way to reach bytes one was not given.
pub(crate) fn handed_part(rec: &mut Rec<'_, '_>, grant: &Grant, r: &str) -> R<Result<Py, String>> {
    let why = match reachable(rec, grant, r)? {
        Ok(why) => why,
        Err(why_not) => {
            return Ok(Err(format!(
                "{} is not reachable by this execution ({why_not}), so it cannot hand it on",
                repr(r)?
            )));
        }
    };
    if let Some(gone) = deleted_handoff(rec, &why, r)? {
        return Ok(Err(format!("{} cannot be handed on: {gone}", repr(r)?)));
    }
    let body = match rec.held(r)? {
        Possession::Held(body) => body,
        other => {
            return Ok(Err(format!(
                "{} is {}; there are no bytes to hand on",
                repr(r)?,
                other.state()
            )));
        }
    };
    // Whether the file is there, never hashed; then the part's kind from the bytes themselves,
    // so a claim cannot make a part an image.
    let path = rec.blob_path(&body.digest);
    match std::fs::metadata(&path) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return fwd("a held blob that isn't a file"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Err(format!(
                "{} is held-but-missing; there are no bytes to hand on",
                repr(r)?
            )));
        }
        Err(_) => return fwd("a held blob this can't stat"),
    }
    let kind = match held_bytes(&path) {
        Ok(data) if sha256_hex(&data) == body.digest => {
            if treatment(&data, &body.payload_type)?.1 == "image" {
                "image"
            } else {
                "file"
            }
        }
        Ok(_) => "file",
        Err(_) => return fwd("a held blob this can't read"),
    };
    Ok(Ok(pyjson::dict([
        ("type", Py::str(kind)),
        ("ref", Py::str(r)),
        ("media_type", body.payload_type.clone()),
        ("alt", body.name.clone()),
    ])))
}

/// `quick_ask_reach`, and whether `deleted_from` would mark it (which the banner's in-memory note
/// needs, so a marked one forwards).
fn quick_reach(rec: &mut Rec<'_, '_>, r: &str) -> R<Result<Py, String>> {
    if let Some(acquired) = acquired_reach(rec, r)? {
        // `deleted_from` marks only what a producing act carried, which no sweep records.
        if producing_act(rec, r)?.is_some_and(|m| m.is(RETURNED) || m.is(SUBMITTED)) {
            return fwd("an acquired admission a run returned or a person attached");
        }
        return Ok(acquired);
    }
    let st = rec.held(r)?;
    if !st.is_held() {
        return Ok(Err(format!("it is {}", st.state())));
    }
    let made = producing_act(rec, r)?;
    let Some(made) = made.filter(|m| m.is(RETURNED) || m.is(SUBMITTED)) else {
        return Ok(Err(
            "it is not an artifact returned by a run or attached by a person".into(),
        ));
    };
    if made.is(RETURNED)
        && let Some(c) = made.caused_by.clone().filter(|c| !c.is_empty())
        && let Some(barred) = restriction_of(rec, Some(&c))?
    {
        return Ok(Err(format!(
            "it was returned under restricted work ({barred})"
        )));
    }
    // `deleted_from`: a marked answer is noted for the banner, in Python's memory.
    if let Some(c) = made.conversation.clone().filter(|c| !c.is_empty())
        && rec.presented(&c)?.is_some_and(|n| n.deleted)
    {
        return fwd("deleted material, which a Quick Ask's banner notes");
    }
    let mut carriers: Vec<String> = made.turn.clone().into_iter().collect();
    if made.is(RETURNED) {
        carriers.extend(result_turns(rec, &made)?);
    }
    let mut seen: HashSet<String> = HashSet::new();
    carriers.retain(|t| !t.is_empty() && seen.insert(t.clone()));
    if !carriers.is_empty() {
        let mut any = false;
        for t in &carriers {
            if live(rec, t)? {
                any = true;
                break;
            }
        }
        if !any {
            return fwd("deleted material, which a Quick Ask's banner notes");
        }
    }
    Ok(Ok(pyjson::dict([
        ("ref", Py::str(r)),
        ("because", Py::str("held-unrestricted")),
        ("producer", producer(&made, false)),
    ])))
}

// -- acquired images: what `read_artifact` reaches of a collection ---------------------------------

/// `artifacts.ACQUIRED_SOURCE`.
const ACQUIRED_SOURCE: &str = "acquired-source";
const ACQUIRED_NOTE: &str = "an acquired observation, held exactly as swept; cite it by its ref, \
     which pins this observation. The digest is the identity";

/// `artifacts.acquired_reach`: `None` when `r` is not a Bulk Source acquisition, so the ordinary
/// rules decide; else why an acquired image is read (by any grant, `read_source`'s own reach), or
/// why it is not. Images only, judged by the held bytes' own signature.
pub(crate) fn acquired_reach(rec: &mut Rec<'_, '_>, r: &str) -> R<Option<Result<Py, String>>> {
    let Some((body, observed)) = rec.bulk_observation(r)? else {
        return Ok(None);
    };
    let said = |key: &str| observed.get(key).cloned().unwrap_or(Py::None);
    let (object, state) = (said("object"), said("state"));
    if state.as_str() != Some("present") || body.get("content").and_then(Py::as_str) != Some("held")
    {
        return Ok(Some(Err(format!(
            "it records {} as {}; there are no bytes for it",
            py_repr(&object)?,
            py_str(&state)?
        ))));
    }
    let digest = match rec.held(r)? {
        Possession::Held(held) => held.digest,
        Possession::Purged => return Ok(Some(Err("it is purged".into()))),
        _ => return fwd("an acquired admission neither held nor purged"),
    };
    // `_head`: no file to read is no signature to judge by (the read then says it is missing).
    if let Some(head) = head_of(&rec.blob_path(&digest))
        && matches!(signature(&head), None | Some("application/pdf"))
    {
        return Ok(Some(Err(format!(
            "it is acquired material that is not an image ({}); read_artifact serves acquired \
             images only. Read it with read_source, which pages its exact bytes and cites them",
            py_repr(&object)?
        ))));
    }
    let collection = said("collection");
    let Some(id) = collection.as_str() else {
        return fwd("a collection named by something other than text");
    };
    let name = rec.collection_name(id)?;
    Ok(Some(Ok(pyjson::dict([
        ("ref", Py::str(r)),
        ("because", Py::str(ACQUIRED_SOURCE)),
        ("collection", collection),
        ("collection_name", name),
        ("key", object),
        (
            "reach",
            Py::str(
                "an acquired image: read_artifact reaches it wherever read_source would serve it",
            ),
        ),
    ]))))
}

pub(crate) fn head_of(path: &Path) -> Option<Vec<u8>> {
    let mut head = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(16)
        .read_to_end(&mut head)
        .ok()?;
    Some(head)
}

// -- what is served ----------------------------------------------------------------------------------

/// `_signature(data)`: one copy, `mentis_ops::treatment`.
pub(crate) use mentis_ops::treatment::signature;

/// `treatment(data, claimed)`: (content type, view, ext), by `mentis_ops::treatment`. A claim
/// Python would decide differently forwards.
fn treatment(data: &[u8], claimed: &Py) -> R<(&'static str, &'static str, &'static str)> {
    match mentis_ops::treatment::treatment(data, claimed) {
        Ok((treated, _)) => Ok((treated.content_type, treated.view, treated.ext)),
        Err(undecided) => fwd(undecided.0),
    }
}

/// `_artifact_bytes(surface, ref, why)` for a ref found reachable: the answer, and the size the
/// supply act records (`d["size"]`), or the refusal.
/// The one read of a held file's bytes, by the path `Rec::blob_path` gives its digest.
fn held_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    std::fs::read(path)
}

/// The bytes `read_artifact` would supply for `r`, by the checks its read makes before anything is
/// supplied or recorded: held, its blob present and matching its digest, and an image no larger
/// than `READ_IMAGE_MAX` unless the reader may download large images. `Err` is the refusal's
/// words, exactly as the read says them.
pub(crate) struct Supplied {
    body: Box<HeldBody>,
    data: Vec<u8>,
    ctype: &'static str,
    view: &'static str,
    ext: &'static str,
    large_image: bool,
}

pub(crate) fn supplied(
    rec: &mut Rec<'_, '_>,
    r: &str,
    download_large_image: bool,
) -> R<Result<Supplied, String>> {
    let held = rec.held(r)?;
    let body = match held {
        Possession::Held(b) => b,
        other => {
            return Ok(Err(format!(
                "{} is {}; there are no bytes to supply",
                repr(r)?,
                other.state()
            )));
        }
    };
    let path = rec.blob_path(&body.digest);
    let state_data = match std::fs::metadata(&path) {
        Ok(m) if m.is_file() => match held_bytes(&path) {
            Ok(data) if sha256_hex(&data) == body.digest => Ok(data),
            Ok(_) => Err("held-but-corrupt"),
            Err(_) => return fwd("a held blob this can't read"),
        },
        Ok(_) => Err("held-but-missing"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err("held-but-missing"),
        Err(_) => return fwd("a held blob this can't stat"),
    };
    let data = match state_data {
        Ok(d) => d,
        Err(state) => {
            return Ok(Err(format!(
                "{} is {state}; there are no bytes to supply",
                repr(r)?
            )));
        }
    };
    let (ctype, view, ext) = treatment(&data, &body.payload_type)?;
    let large_image = view == "image" && data.len() > READ_IMAGE_MAX;
    if large_image && !download_large_image {
        return Ok(Err(format!(
            "{} is an image of {} bytes; read_artifact sends images of at most {READ_IMAGE_MAX} \
             bytes, and sends nothing rather than part of one",
            repr(r)?,
            data.len()
        )));
    }
    Ok(Ok(Supplied {
        body,
        data,
        ctype,
        view,
        ext,
        large_image,
    }))
}

fn artifact_bytes(
    rec: &mut Rec<'_, '_>,
    r: &str,
    why: &Py,
    download_large_image: bool,
) -> R<Result<(Py, String, Py), Answer>> {
    let Supplied {
        body,
        data,
        ctype,
        view,
        ext,
        large_image,
    } = match supplied(rec, r, download_large_image)? {
        Ok(got) => got,
        Err(refused) => return Ok(Err(plain_refusal(refused))),
    };
    let size = match &body.size {
        Py::None => Py::int(data.len()),
        s => s.clone(),
    };
    let mut answer = pyjson::dict([
        ("ref", Py::str(r)),
        ("digest", Py::str(&body.digest)),
        ("size", size),
        ("view", Py::str(if large_image { "file" } else { view })),
        ("served_as", Py::str(ctype)),
        ("ext", Py::str(ext)),
        ("door", body.door.clone()),
        ("name_metadata", body.name.clone()),
        ("note", Py::str(NAME_NOTE)),
        ("bytes_b64", Py::str(mentis_mcp::files::b64encode(&data))),
    ]);
    // WHAT TO CITE IT BY: an acquired observation is named by its collection and key.
    if why.get("because").and_then(Py::as_str) == Some(ACQUIRED_SOURCE) {
        for key in ["collection", "collection_name", "key"] {
            answer.set(key, why.get(key).cloned().unwrap_or(Py::None));
        }
        answer.set("name_metadata", why.get("key").cloned().unwrap_or(Py::None));
        answer.set("note", Py::str(ACQUIRED_NOTE));
    }
    if large_image {
        let note = answer.get("note").and_then(Py::as_str).unwrap_or(NAME_NOTE);
        answer.set("note", Py::str(format!("{note} This image exceeds the inline image limit; the complete original bytes are supplied as a file for local inspection.")));
    }
    Ok(Ok((answer, body.digest.clone(), body.size.clone())))
}

/// `str(args.get(name) or "").strip()`, for a text or nothing. Anything else forwards.
pub(crate) fn text_arg(args: &Py, name: &str) -> R<String> {
    match args.get(name) {
        None => Ok(String::new()),
        Some(v) if !v.truthy() => Ok(String::new()),
        Some(Py::Str(s)) => Ok(s.trim_matches(is_py_space).to_owned()),
        Some(_) => fwd("an argument `str()` would spell"),
    }
}

/// `repr(value)` of a value `json.loads` gives: `None`, `True`, digits, a float's repr, a quoted
/// string (`repr` of text it can spell, else a forward), a list's and a dict's items in order.
pub(crate) fn py_repr(v: &Py) -> R<String> {
    Ok(match v {
        Py::None => "None".to_owned(),
        Py::Bool(true) => "True".to_owned(),
        Py::Bool(false) => "False".to_owned(),
        Py::Int(digits) => digits.clone(),
        Py::Float(f) if f.is_nan() => "nan".to_owned(),
        Py::Float(f) if f.is_infinite() => if *f > 0.0 { "inf" } else { "-inf" }.to_owned(),
        Py::Float(f) => pyjson::float_repr(*f),
        Py::Str(s) => repr(s)?,
        Py::List(items) => {
            let said: Vec<String> = items.iter().map(py_repr).collect::<R<_>>()?;
            format!("[{}]", said.join(", "))
        }
        Py::Dict(items) => {
            let mut said = Vec::with_capacity(items.len());
            for (k, item) in items {
                said.push(format!("{}: {}", repr(k)?, py_repr(item)?));
            }
            format!("{{{}}}", said.join(", "))
        }
    })
}

/// `str(value)`.
pub(crate) fn py_str(v: &Py) -> R<String> {
    match v {
        Py::Str(s) => Ok(s.clone()),
        other => py_repr(other),
    }
}

/// `str(args.get(name) or "").strip()`, a value that isn't text spelled as Python spells it.
pub(crate) fn spelled_arg(args: &Py, name: &str) -> R<String> {
    match args.get(name) {
        None => Ok(String::new()),
        Some(v) if !v.truthy() => Ok(String::new()),
        Some(v) => Ok(py_str(v)?.trim_matches(is_py_space).to_owned()),
    }
}

/// `_operate`'s checks before any op branch, for a grant this answers: `under` is a session's only.
pub(crate) fn under_refused(args: &Py, op: &str) -> R<Option<Answer>> {
    if text_arg(args, "under")?.is_empty() {
        return Ok(None);
    }
    let _ = op;
    Ok(Some(structured(
        op,
        "lineage",
        "`under` names carried work only for a hand-started session".into(),
        vec![
            "call it without `under`: a dispatched run's carried work is the one it was \
             dispatched with"
                .into(),
        ],
        None,
    )))
}

/// The `read_artifact` branch, and Quick Ask's before it.
fn read_artifact(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if grant.scope == TRANSIENT_SCOPE {
        let r = text_arg(args, "ref")?;
        return match quick_reach(rec, &r)? {
            Err(why_not) => Ok(plain_refusal(format!(
                "{} is not reachable by this Quick Ask: {why_not}",
                repr(&r)?
            ))),
            Ok(why) => Ok(match artifact_bytes(rec, &r, &why, false)? {
                Ok((answer, _, _)) => Answer {
                    status: 200,
                    body: answer,
                },
                Err(refused) => refused,
            }),
        };
    }
    let Some(actor) = grant.participant.clone().filter(|p| !p.is_empty()) else {
        return fwd("a grant naming no participant");
    };
    if let Some(refused) = under_refused(args, "read_artifact")? {
        return Ok(refused);
    }
    let r = text_arg(args, "ref")?;
    let why = match reachable(rec, grant, &r)? {
        Ok(why) => why,
        Err(why_not) => {
            let offered = available(rec, grant, None)?;
            let mut names = Vec::new();
            for w in &offered {
                names.push(repr(w.get("ref").and_then(Py::as_str).unwrap_or(""))?);
            }
            let offered = if names.is_empty() {
                "none".to_owned()
            } else {
                format!("[{}]", names.join(", "))
            };
            return Ok(plain_refusal(format!(
                "{} is not reachable by this execution: {why_not}. Offered to it: {offered}",
                repr(&r)?
            )));
        }
    };
    let download_large_image = crate::read_access::caretaker(rec, grant)?.is_caretaker();
    let (mut answer, digest, size) = match artifact_bytes(rec, &r, &why, download_large_image)? {
        Ok(got) => got,
        Err(refused) => return Ok(refused),
    };
    // DELETED MATERIAL IS ALWAYS MARKED, however it was reached (owner ruling opr-b234b23b6ba5;
    // TEST 2026-12-07 found an ordinary agent reading a deleted Turn's file the owner named,
    // unmarked): the Caretaker's held evidence, material the owner named, material it was asked
    // with or handed, and material held in its Conversation alike.
    if let Some((deleted, note)) = deleted_marking(rec, &r)? {
        answer.set("deleted", deleted);
        let existing = answer.get("note").and_then(Py::as_str).unwrap_or(NAME_NOTE);
        answer.set("note", Py::str(format!("{existing} {note}")));
    }
    // A CARETAKER RETURN SAYS WHERE IT CAME FROM, to whoever reads it.
    if let Some((drawn, note)) = drawn_marking(rec, &r)? {
        answer.set("drawn_from", drawn);
        let existing = answer.get("note").and_then(Py::as_str).unwrap_or(NAME_NOTE);
        answer.set("note", Py::str(format!("{existing} {note}")));
    }
    let id = (world.new_id)("opr");
    let mut supplied = ActRecord {
        id,
        at: world.now,
        actor,
        act: SUPPLIED.into(),
        conversation: grant.conversation.clone(),
        execution: grant.execution.clone(),
        runtime: grant.runtime.clone(),
        because: Some(SUPPLY_BECAUSE.into()),
        caused_by: grant.expectation.clone(),
        about: Some(Py::List(vec![Py::str(&r)])),
        detail: Some(pyjson::dict([
            ("digest", Py::str(digest)),
            ("size", size),
            ("reachable", why),
        ])),
        ..ActRecord::default()
    };
    if let Some(an) = &rec.annotation {
        an.stamp(&mut supplied)?;
    }
    rec.tx.append_act(&supplied)?;
    Ok(Answer {
        status: 200,
        body: answer,
    })
}

/// `base64.b64decode(text, validate=True)`, where this is sure what Python reads.
fn b64_strict(text: &str) -> Option<Vec<u8>> {
    let b = text.as_bytes();
    if !b.len().is_multiple_of(4) {
        return None;
    }
    let body_len = b.iter().position(|c| *c == b'=').unwrap_or(b.len());
    let pads = b.len() - body_len;
    if pads > 2 || b[body_len..].iter().any(|c| *c != b'=') {
        return None;
    }
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(body_len * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in &b[..body_len] {
        let v = ALPHABET.iter().position(|a| a == c)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// A random suffix for a write in progress (`tempfile.mkstemp`'s role; the name never persists).
fn incoming_name() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut h = RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    format!(".incoming-{:016x}", h.finish())
}

// -- the human door: staged bytes, recorded when a Turn names them -------------------------------

/// `artifacts.stage`: the bytes held under their digest, and what they will be served as. No
/// record. `Err` carries why they could not be held.
pub(crate) fn stage(root: &Path, data: &[u8], claimed: Option<&str>) -> Result<Py, String> {
    let digest = sha256_hex(data);
    let target = root
        .join("artifacts")
        .join("sha256")
        .join(&digest[..2])
        .join(&digest);
    let why = |stop: Stop| match stop {
        Stop::Forward(why) => why.to_owned(),
        Stop::Write(error) => error.to_string(),
    };
    let claimed = Py::opt_str(claimed);
    let (treated, about) =
        mentis_ops::treatment::treatment(data, &claimed).map_err(|undecided| undecided.0.to_owned())?;
    let (served_as, view) = (treated.content_type, treated.view);
    let fresh = put(&target, data, &digest).map_err(why)?;
    let agrees = about.get("agrees") == Some(&Py::Bool(true));
    Ok(pyjson::dict([
        ("staged", Py::str(format!("{LOCATOR}{digest}"))),
        ("digest", Py::str(&digest)),
        ("size", Py::int(data.len())),
        ("new_blob", Py::Bool(fresh)),
        ("view", Py::str(view)),
        ("served_as", Py::str(served_as)),
        ("claim_agrees", Py::Bool(agrees)),
        ("recorded", Py::Bool(false)),
        (
            "note",
            Py::str(
                "held, not recorded: it becomes a submission only when a Turn that names it is \
                 posted",
            ),
        ),
    ]))
}

/// A Turn part's staged bytes, not yet submitted.
pub(crate) struct Staged {
    /// Which part names them.
    at: usize,
    digest: String,
}

/// One Admission written for a staged part, for the acts that follow its Turn.
pub(crate) struct Submission {
    admission: String,
    digest: String,
    size: usize,
    name: Py,
}

/// `staged_parts`: every part naming staged bytes, or the words refusing one whose bytes are not
/// here. Asked before anything is written.
pub(crate) fn staged_parts(rec: &mut Rec<'_, '_>, parts: &[Py]) -> R<Result<Vec<Staged>, String>> {
    let mut out = Vec::new();
    for (at, part) in parts.iter().enumerate() {
        let Some(r) = part.get("ref").and_then(Py::as_str) else {
            continue;
        };
        let Some(digest) = r.strip_prefix(LOCATOR) else {
            continue;
        };
        if !is_digest(digest) || !rec.blob_path(digest).is_file() {
            return Ok(Err(format!("{r} was never received here; attach it again")));
        }
        out.push(Staged {
            at,
            digest: digest.to_owned(),
        });
    }
    Ok(Ok(out))
}

/// `submit_staged`: an Admission for each staged part, before its Turn is written, and the part
/// rewritten to name it -- an image or a file as the bytes themselves say.
pub(crate) fn submit_staged(
    rec: &mut Rec<'_, '_>,
    parts: &mut [Py],
    staged: &[Staged],
    author: &str,
    written_by: Option<&str>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Vec<Submission>> {
    let mut pending = Vec::new();
    for one in staged {
        let Ok(data) = held_bytes(&rec.blob_path(&one.digest)) else {
            return fwd("a held blob this can't read");
        };
        if sha256_hex(&data) != one.digest {
            return fwd("a held blob that doesn't hash to its name");
        }
        let part = &mut parts[one.at];
        let field = |name: &str| part.get(name).cloned().unwrap_or(Py::None);
        let (media, name) = (field("media_type"), field("alt"));
        let view = treatment(&data, &media)?.1;
        let payload_type = if media.truthy() {
            media.clone()
        } else {
            Py::str("application/octet-stream")
        };
        let admission = new_id("adm");
        rec.tx.append_entry(&EntryRecord {
            id: admission.clone(),
            family: "admission".into(),
            def_name: Some("admission".into()),
            def_version: Some(1),
            body: pyjson::dict([
                ("source", Py::str(format!("submission:{author}"))),
                ("locator", Py::str(format!("{LOCATOR}{}", one.digest))),
                ("observed_at", Py::None),
                ("admitted_at", Py::Float(now)),
                ("payload", Py::None),
                ("payload_type", payload_type),
                (
                    "envelope",
                    pyjson::dict([
                        ("size", Py::int(data.len())),
                        ("door", Py::str("human-ingress")),
                        ("claimed_name", name.clone()),
                        ("claimed_media_type", media),
                    ]),
                ),
                ("content", Py::str("held")),
                ("batch", Py::None),
            ]),
            attributed_to: author.to_owned(),
            written_by: written_by.map(str::to_owned),
            recorded_at: now,
            origin: None,
            link_from: None,
            link_to: None,
            link_relation: None,
            link_relation_version: None,
        })?;
        part.set("ref", Py::str(&admission));
        part.set(
            "type",
            Py::str(if view == "image" { "image" } else { "file" }),
        );
        pending.push(Submission {
            admission,
            digest: one.digest.clone(),
            size: data.len(),
            name,
        });
    }
    Ok(pending)
}

/// `record_submissions`: the `artifact-submitted` act and `produced` for each, once the Turn
/// exists, in the same transaction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_submissions(
    rec: &mut Rec<'_, '_>,
    pending: &[Submission],
    author: &str,
    conversation: &str,
    turn: &str,
    written_by: Option<&str>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<()> {
    for one in pending {
        let Some(produced) = rec.relation_version(PRODUCED)? else {
            return fwd("no `produced` relation");
        };
        let act = new_id("opr");
        rec.tx.append_act(&ActRecord {
            id: act.clone(),
            at: now,
            actor: author.to_owned(),
            act: SUBMITTED.into(),
            conversation: Some(conversation.to_owned()),
            turn: Some(turn.to_owned()),
            because: Some("attached by its author to this Turn".into()),
            about: Some(Py::List(vec![Py::str(&one.admission)])),
            detail: Some(pyjson::dict([
                ("digest", Py::str(&one.digest)),
                ("size", Py::int(one.size)),
                ("claimed_name", one.name.clone()),
            ])),
            ..ActRecord::default()
        })?;
        rec.tx.append_entry(&EntryRecord {
            id: new_id("ent"),
            family: "entry".into(),
            def_name: Some(PRODUCED.into()),
            def_version: Some(produced),
            body: pyjson::dict([("reason", Py::str("bytes crossed into Mentis"))]),
            attributed_to: author.to_owned(),
            written_by: written_by.map(str::to_owned),
            recorded_at: now,
            origin: None,
            link_from: Some(act),
            link_to: Some(one.admission.clone()),
            link_relation: Some(PRODUCED.into()),
            link_relation_version: Some(produced),
        })?;
    }
    Ok(())
}

/// `held.put(root, data)`: the digest's blob, written once and never over one already there.
/// `Ok(newly_written)`.
pub(crate) fn put(target: &Path, data: &[u8], digest: &str) -> R<bool> {
    let same = |p: &Path| std::fs::read(p).is_ok_and(|got| sha256_hex(&got) == digest);
    if target.exists() {
        return if same(target) {
            Ok(false)
        } else {
            fwd("a held blob that doesn't hash to its name")
        };
    }
    let Some(dir) = target.parent() else {
        return fwd("a blob path with no folder");
    };
    if std::fs::create_dir_all(dir).is_err() {
        return fwd("a blob folder this can't make");
    }
    let tmp = dir.join(incoming_name());
    let wrote = (|| -> std::io::Result<()> {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp)?;
        f.write_all(data)?;
        f.flush()?;
        f.sync_all()
    })();
    if wrote.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return fwd("a blob this can't write");
    }
    let settled = std::fs::hard_link(&tmp, target);
    let _ = std::fs::remove_file(&tmp);
    match settled {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && same(target) => Ok(false),
        Err(_) => fwd("a blob this can't put in place"),
    }
}

/// The `return_artifact` branch, `artifacts.hold` under it.
fn return_artifact(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let Some(actor) = grant.participant.clone().filter(|p| !p.is_empty()) else {
        return fwd("a grant naming no participant");
    };
    if let Some(refused) = under_refused(args, "return_artifact")? {
        return Ok(refused);
    }
    let Some(sent) = args.get("bytes_b64") else {
        return Ok(plain_refusal(
            "return_artifact carries bytes read on the worker's side; a path alone is not a \
             return and is never followed here"
                .into(),
        ));
    };
    // A HAND-STARTED SESSION HOLDS A FILE WITHOUT A REQUEST (D3b): held as its own -- in no
    // Conversation, under no work -- for it to put in a post, a recorded request or an outcome;
    // held in a Conversation only by being posted there by whoever returned it (`in_conversation`).
    // A run still returns only into the request it carries.
    let parent = grant.expectation.clone().filter(|p| !p.is_empty());
    if parent.is_none() && grant.scope != "manual-session" {
        return Ok(structured(
            "return_artifact",
            "lineage",
            "this execution carries no request, so a returned file would belong to no work".into(),
            vec!["leave the file where it is and name its path in your answer".into()],
            None,
        ));
    }
    let Some(data) = sent.as_str().and_then(b64_strict) else {
        return fwd("base64 Python's decoder reads its own way");
    };
    if data.len() > MAX_BYTES {
        return Ok(plain_refusal(format!(
            "{} bytes; the cap is {MAX_BYTES}",
            data.len()
        )));
    }
    let claim = |name: &str| -> R<Py> {
        match args.get(name) {
            None | Some(Py::None) => Ok(Py::None),
            Some(v @ Py::Str(_)) => Ok(v.clone()),
            Some(_) => fwd("a claim that isn't text"),
        }
    };
    let (name, media, path, sha) = (
        claim("claimed_name")?,
        claim("media_type")?,
        claim("claimed_path")?,
        claim("sha256")?,
    );
    let because = match args.get("because") {
        Some(Py::Str(s)) if !s.is_empty() => s.clone(),
        Some(v) if v.truthy() => return fwd("a because that isn't text"),
        _ => "returned deliberately by the execution".to_owned(),
    };
    // `cv.expectation_state(parent)["turn"]`, which raises on anything but a request.
    let mut turn = None;
    if let Some(parent) = &parent {
        let Some(exp) = rec.expectation(Some(parent))? else {
            return fwd("a grant whose request isn't an expectation");
        };
        if !matches!(exp.detail, Py::Dict(_)) || exp.detail_get("form")?.is_some_and(Py::truthy) {
            return fwd("a request expectation_state reads its own way");
        }
        turn = exp.turn.clone();
    }
    let conversation = if parent.is_some() {
        grant.conversation.clone()
    } else {
        None
    };
    let Some(produced) = rec.relation_version(PRODUCED)? else {
        return fwd("no `produced` relation");
    };
    let digest = sha256_hex(&data);
    if sha.truthy() && sha.as_str() != Some(digest.as_str()) {
        return fwd("bytes that arrived as other than they were sent");
    }
    // Possession first: nothing below can forward.
    let fresh = put(&rec.blob_path(&digest), &data, &digest)?;
    let wrote = grant.runtime.as_ref().filter(|r| !r.is_empty()).map(|r| {
        let exe: String = grant
            .execution
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(8)
            .collect();
        format!("{r}/{exe}")
    });
    let size = Py::int(data.len());
    let mut envelope = pyjson::dict([
        ("size", size.clone()),
        ("door", Py::str("worker-return")),
        ("claimed_name", name.clone()),
        ("claimed_media_type", media.clone()),
    ]);
    if path != Py::None {
        envelope.set("claimed_path", path);
    }
    let payload_type = if media.truthy() {
        media.clone()
    } else {
        Py::str("application/octet-stream")
    };
    let adm = (world.new_id)("adm");
    rec.tx.append_entry(&EntryRecord {
        id: adm.clone(),
        family: "admission".into(),
        def_name: Some("admission".into()),
        def_version: Some(1),
        body: pyjson::dict([
            (
                "source",
                Py::str(format!(
                    "execution:{}",
                    grant.execution.as_deref().unwrap_or("None")
                )),
            ),
            ("locator", Py::str(format!("{LOCATOR}{digest}"))),
            ("observed_at", Py::None),
            ("admitted_at", Py::Float(world.now)),
            ("payload", Py::None),
            ("payload_type", payload_type),
            ("envelope", envelope),
            ("content", Py::str("held")),
            ("batch", Py::None),
        ]),
        attributed_to: actor.clone(),
        written_by: wrote.clone(),
        recorded_at: world.now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    let drawn = caretaker_drawn(
        rec,
        grant.execution.as_deref(),
        parent.as_deref(),
        grant.conversation.as_deref(),
    )?;
    let act = (world.new_id)("opr");
    let mut returned = ActRecord {
        id: act.clone(),
        at: world.now,
        actor: actor.clone(),
        act: RETURNED.into(),
        conversation,
        turn,
        execution: grant.execution.clone(),
        runtime: grant.runtime.clone(),
        because: Some(because),
        caused_by: parent,
        about: Some(Py::List(vec![Py::str(&adm)])),
        detail: Some({
            let mut detail = pyjson::dict([
                ("digest", Py::str(&digest)),
                ("size", size.clone()),
                ("claimed_name", name),
                ("new_blob", Py::Bool(fresh)),
            ]);
            // WHERE A CARETAKER RETURN CAME FROM (C2 review): what this run read as held
            // evidence from outside this Conversation or from restricted work.
            if !drawn.is_empty() {
                detail.set("drawn_from", Py::List(drawn));
            }
            detail
        }),
    };
    // A hand-started session's call says its claimed host and who authorized it on every act.
    if let Some(an) = &rec.annotation {
        an.stamp(&mut returned)?;
    }
    rec.tx.append_act(&returned)?;
    let link = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: link,
        family: "entry".into(),
        def_name: Some(PRODUCED.into()),
        def_version: Some(produced),
        body: pyjson::dict([("reason", Py::str("bytes crossed into Mentis"))]),
        attributed_to: actor,
        written_by: wrote,
        recorded_at: world.now,
        origin: None,
        link_from: Some(act.clone()),
        link_to: Some(adm.clone()),
        link_relation: Some(PRODUCED.into()),
        link_relation_version: Some(produced),
    })?;
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("ref", Py::str(adm)),
            ("digest", Py::str(digest)),
            ("size", size),
            ("act", Py::str(act)),
            ("note", Py::str(RETURN_NOTE)),
        ]),
    })
}

fn run(
    rec: &mut Rec<'_, '_>,
    op: &str,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    // A HAND-STARTED SESSION'S `under`, checked against what it carries, becomes the work this
    // call carries (`session_work::carried_grant`, `worker.session_carried_grant`).
    let carried = match crate::session_work::carried_grant(rec, grant, op, args)? {
        Ok(carried) => carried,
        Err(refused) => return Ok(refused),
    };
    let (grant, args) = match &carried {
        Some((g, a)) => (g, a),
        None => (grant, args),
    };
    if op == "read_artifact" {
        read_artifact(rec, grant, args, world)
    } else {
        return_artifact(rec, grant, args, world)
    }
}

/// One artifact op as the door answers it, inside one writer job. `return_artifact` is keyed
/// (`opkeys::keyed`: the key's look, the op and the key's act are one transaction);
/// `read_artifact` is not a keyed write in Python (`opkeys.is_write`), so it runs on its own, its
/// key checked and dropped. A forward leaves nothing written: every reason to forward is found
/// before the first write, and before any byte is put in `artifacts/`.
fn decide(
    tx: &mut Txn<'_>,
    op: &str,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
    objects: Option<&crate::objectref::Readings>,
) -> Result<Result<Answer, Forward>, WriteError> {
    if !args.is_dict() || !MOVED.contains(&op) {
        return Ok(Err(Forward("not an artifact op this answers")));
    }
    // A Magnet-scoped grant is confined first (`worker._magnet_confined`, before the op is run):
    // refused in Python's words, or Python's to decide, before anything is read for the op.
    // `read_artifact` is not keyed, so it is confined here; `return_artifact` is confined inside
    // its key's transaction, after the key's look (`_operate` runs under `keyed`), so a resend of a
    // recorded return replays whatever the confinement would now say.
    let magnet = crate::magnet_scope::parsed(&grant.scope).is_some();
    let session = grant.scope == "manual-session";
    if !(matches!(grant.scope.as_str(), "worker" | "organising" | TRANSIENT_SCOPE)
        || magnet
        || session)
    {
        return Ok(Err(Forward("a scope whose reach is Python's")));
    }
    // A HAND-STARTED SESSION'S CALL says its claimed host and who authorized it on every act it
    // writes, the key's own included (`_session_annotations` around `keyed`).
    let annotation = if session {
        match crate::turns::session_annotation(grant, args, op) {
            Ok(Ok(an)) => an,
            Ok(Err(refused)) => return Ok(Ok(refused)),
            Err(Stop::Forward(f)) => return Ok(Err(Forward(f))),
            Err(Stop::Write(e)) => return Err(e),
        }
    } else {
        None
    };
    let key_extra = annotation
        .as_ref()
        .filter(|an| {
            let owner = grant.participant.as_deref().or(grant.execution.as_deref());
            owner.is_some_and(|o| an.applies(o, grant.execution.as_deref()))
        })
        .map(|an| Py::Dict(an.extra.clone()));
    let granted = crate::magnet_scope::Granted {
        scope: &grant.scope,
        expectation: grant.expectation.as_deref(),
        run: grant.run.as_deref(),
        participant: grant.participant.as_deref(),
        execution: grant.execution.as_deref(),
        runtime: grant.runtime.as_deref(),
    };
    if magnet && op == "read_artifact" {
        let mut stamp = crate::magnet_scope::Stamp {
            now: world.now,
            new_id: &mut *world.new_id,
        };
        match confine(tx, world.root, &granted, &mut stamp, op, args)? {
            Ok(None) => {}
            Ok(Some(refused)) => return Ok(Ok(refused)),
            Err(f) => return Ok(Err(f)),
        }
    }
    let now = world.now;
    let root = world.root;
    let ids = std::cell::RefCell::new(&mut *world.new_id);
    let mut forwarded: Option<Forward> = None;
    let mut status = 200;
    let owner = grant
        .participant
        .clone()
        .or_else(|| grant.execution.clone())
        .unwrap_or_default();
    if op == "read_artifact" {
        if let Err(r) = opkeys::key_of(args) {
            return Ok(Ok(structured(
                r.op.as_deref().unwrap_or(op),
                "validation",
                r.why,
                r.recovery,
                None,
            )));
        }
        let plain = match args {
            Py::Dict(items) => Py::Dict(
                items
                    .iter()
                    .filter(|(k, _)| k != "op_key")
                    .cloned()
                    .collect(),
            ),
            other => other.clone(),
        };
        let mut next = |p: &str| (ids.borrow_mut())(p);
        let mut inner = World {
            now,
            root,
            new_id: &mut next,
        };
        let mut rec = Rec::new(tx, root);
        rec.objects = objects.cloned();
        rec.annotation = annotation.clone();
        return match run(&mut rec, op, grant, &plain, &mut inner) {
            Ok(a) => Ok(Ok(a)),
            Err(Stop::Forward(why)) => Ok(Err(Forward(why))),
            Err(Stop::Write(e)) => Err(e),
        };
    }
    let call = Call {
        owner: &owner,
        op,
        args,
        execution: grant.execution.as_deref(),
        runtime: grant.runtime.as_deref(),
        at: now,
        extra: key_extra.as_ref(),
    };
    let got = opkeys::keyed(tx, &call, &mut || (ids.borrow_mut())("opr"), |tx, plain| {
        if magnet {
            let mut next = |p: &str| (ids.borrow_mut())(p);
            let mut stamp = crate::magnet_scope::Stamp {
                now,
                new_id: &mut next,
            };
            match confine(tx, root, &granted, &mut stamp, op, plain)? {
                Ok(None) => {}
                Ok(Some(refused)) => {
                    status = refused.status;
                    return Ok(Err(refused.body));
                }
                Err(f) => {
                    forwarded = Some(f);
                    return Err(WriteError::Refused {
                        detail: "forwarded to Python".into(),
                    });
                }
            }
        }
        let mut next = |p: &str| (ids.borrow_mut())(p);
        let mut inner = World {
            now,
            root,
            new_id: &mut next,
        };
        let mut rec = Rec::new(tx, root);
        rec.objects = objects.cloned();
        rec.annotation = annotation.clone();
        match run(&mut rec, op, grant, plain, &mut inner) {
            Err(Stop::Forward(f)) => {
                forwarded = Some(Forward(f));
                // Rolls the job back: nothing of it is written.
                Err(WriteError::Refused {
                    detail: "forwarded to Python".into(),
                })
            }
            Err(Stop::Write(e)) => Err(e),
            Ok(a) if a.status == 200 => Ok(Ok(a.body)),
            Ok(a) => {
                status = a.status;
                Ok(Err(a.body))
            }
        }
    });
    if let Some(f) = forwarded {
        return Ok(Err(f));
    }
    match got? {
        Keyed::Ran(body) | Keyed::Replayed(body) => Ok(Ok(Answer { status: 200, body })),
        Keyed::OpRefused(body) => Ok(Ok(Answer { status, body })),
        Keyed::Refused(r) => Ok(Ok(structured(
            r.op.as_deref().unwrap_or(op),
            "validation",
            r.why,
            r.recovery,
            None,
        ))),
    }
}

/// `_magnet_confined` for a Magnet-scoped grant, read in this transaction: `None` where the call
/// goes on, its `place` refusal in Python's words, or Python's to decide.
fn confine(
    tx: &mut Txn<'_>,
    root: &Path,
    granted: &crate::magnet_scope::Granted<'_>,
    stamp: &mut crate::magnet_scope::Stamp<'_>,
    op: &str,
    args: &Py,
) -> Result<Result<Option<Answer>, Forward>, WriteError> {
    Ok(match crate::magnet_scope::decide(tx, root, granted, stamp, op, args)? {
        crate::magnet_scope::Decision::Allowed => Ok(None),
        crate::magnet_scope::Decision::Refused(why) => {
            Ok(Some(crate::leases::structured_with_message(
                op,
                "place",
                why.clone(),
                crate::magnet_scope::RECOVERY.iter().map(|r| (*r).to_owned()).collect(),
                Some(crate::magnet_scope::WHO.to_owned()),
                why,
            )))
        }
        crate::magnet_scope::Decision::Python(why) => Err(Forward(why)),
    })
}

/// One artifact op as the door answers it: the writer job (see [`decide`]). A forward is the job's
/// error (`leases::rolled_back`), so nothing of it is committed, wherever it was found.
pub fn answer(
    tx: &mut Txn<'_>,
    op: &str,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> Result<Answer, WriteError> {
    crate::leases::rolled_back(decide(tx, op, grant, args, world, None))
}

/// [`answer`], with what the engine said of the object references on the request's asking Turns
/// and its lineage, read before the job (`objectref::read_ahead`).
pub fn answer_with_objects(
    tx: &mut Txn<'_>,
    op: &str,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
    objects: Option<&crate::objectref::Readings>,
) -> Result<Answer, WriteError> {
    crate::leases::rolled_back(decide(tx, op, grant, args, world, objects))
}

/// How many sources a return's Caretaker provenance names (`DRAWN_MOST`).
const DRAWN_MOST: usize = 20;

/// `artifacts.caretaker_drawn`: what this run read as the Caretaker's held evidence from outside
/// its own Conversation or from restricted work, in the order it read them -- the provenance a
/// return it makes carries (`drawn_from`), so a reader of that return in a shared Conversation can
/// see where it came from. Empty for every other run.
pub(crate) fn caretaker_drawn(
    rec: &mut Rec<'_, '_>,
    execution: Option<&str>,
    request: Option<&str>,
    here: Option<&str>,
) -> R<Vec<Py>> {
    let (Some(execution), Some(request)) = (
        execution.filter(|e| !e.is_empty()),
        request.filter(|r| !r.is_empty()),
    ) else {
        return Ok(Vec::new());
    };
    let mut out: Vec<Py> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for a in rec.of_execution(execution)? {
        if !a.is(SUPPLIED) || a.caused_by.as_deref() != Some(request) {
            continue;
        }
        let Some(why) = a.detail_get("reachable")?.cloned() else {
            continue;
        };
        if why.get("because").and_then(Py::as_str) != Some("caretaker-held-evidence") {
            continue;
        }
        let conversation = why.get("conversation").cloned().unwrap_or(Py::None);
        let restriction = why.get("restriction").cloned().unwrap_or(Py::None);
        if conversation.as_str() == here && !restriction.truthy() {
            continue;
        }
        let r = why.get("ref").and_then(Py::as_str).unwrap_or("").to_owned();
        if seen.contains(&r) || out.len() >= DRAWN_MOST {
            continue;
        }
        seen.push(r.clone());
        out.push(pyjson::dict([
            ("ref", Py::str(r)),
            ("conversation", conversation),
            ("restriction", restriction),
        ]));
    }
    Ok(out)
}

/// `artifacts.drawn_marking`: the `drawn_from` a Caretaker return carries and the note a read of
/// it says, or `None`.
pub(crate) fn drawn_marking(rec: &mut Rec<'_, '_>, r: &str) -> R<Option<(Py, String)>> {
    let Some(made) = producing_act(rec, r)? else {
        return Ok(None);
    };
    let Some(Py::List(drawn)) = made.detail_get("drawn_from")?.cloned() else {
        return Ok(None);
    };
    if drawn.is_empty() {
        return Ok(None);
    }
    let shown = |v: Option<&Py>| match v {
        Some(Py::Str(s)) => s.clone(),
        _ => "None".to_owned(),
    };
    let named: Vec<String> = drawn
        .iter()
        .map(|d| {
            let mut said = format!(
                "{} from {}",
                shown(d.get("ref")),
                shown(d.get("conversation"))
            );
            if let Some(Py::Str(restricted)) = d.get("restriction") {
                said += &format!(" (restricted work {restricted})");
            }
            said
        })
        .collect();
    let note = format!(
        "PROVENANCE: the Caretaker returned this after reading material from outside this \
         Conversation or from restricted work: {}. Say where it came from when you use it.",
        named.join("; ")
    );
    Ok(Some((Py::List(drawn), note)))
}
