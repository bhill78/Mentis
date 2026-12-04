//! M5's secondary read (`docs/rust/M5-conversation-window.md`, "Secondary"): of the posts a window
//! drew, what Quiet draws beyond the light view -- `addressees`, `expectations` and `returned_with`,
//! each Python's `_turn_view` value for that Turn, key by key -- for at most [`MOST`] ids in a constant
//! number of statements. Nothing else of `_turn_view` or `_turn_detail` (versions, filings, the
//! inspector and the delivery log it scans) is read.
//!
//! **Python's exact value, or pending.** A Turn this can't answer exactly is named in `pending` with
//! nothing said of it, and the client reads it from Python. An edited or deleted Turn asked by its
//! own id is answered: these three fields are read from that Turn's own record and acts, and a
//! deleted Turn returned nothing. Pending today: a later version asked by its own id (`presented`
//! says what its line reads as), a body without lists of parts and addressees,
//! an id that is no Turn, a later addressing with no actor, a failure observation this can't read or
//! that two observations could answer, a returned artifact with no Brain to look in, an ask whose
//! continuation (`continues_work`) can't be read, and an answering reply `presented` can't read.
//! `live_execution`
//! is the overlay's, as on every Rust Turn read; the route says how old it is.

use std::collections::{HashMap, HashSet};

use mentis_record::{Flow, Id, Param, ReadScope};
use mentis_rules::{id_list, lines_of, now_reads};

use crate::acts::Act;
use crate::expectation_states::ExpectationState;
use crate::forms::{self, read_acts};
use crate::overlay::Overlay;
use crate::pyjson::{Py, dict, loads};
use crate::python;
use crate::stored::python_says;
use crate::views::{
    ViewRow, aliases, chose_of, expectation_py_from, expectation_states, once, py_body,
};
use crate::window::{Window, objects, reads};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, act_columns};

/// Each pending Turn, and why.
pub type Why = Vec<(String, &'static str)>;

/// The most ids one read answers, as `/api/turns?ids=`.
pub const MOST: usize = 64;

/// The keys each answered Turn carries besides its `id`.
pub const FIELDS: [&str; 3] = ["addressees", "expectations", "returned_with"];

const TURNS: &str = "SELECT id, family, def_name, link_relation, attributed_to, body FROM entry \
     WHERE id IN (SELECT value FROM json_each(?1))";

const ACTS: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE turn IN (SELECT value FROM json_each(?1)) ORDER BY seq"
);

/// [`ACTS`], each run start, operation and result read without its `detail` where SQLite finds that
/// JSON ([`Act::read_held`]): no reader of a Conversation's flow looks into them, and they are most
/// of a busy Conversation's bytes. A reader that does is refused, and the read forwards.
const ACTS_HELD: &str = "SELECT id, act, at, actor, conversation, turn, execution, runtime, because, \
     caused_by, about, CASE WHEN kept THEN NULL ELSE detail END, kept FROM ( \
       SELECT seq, id, act, at, actor, conversation, turn, execution, runtime, because, caused_by, \
              about, detail, \
              (+act IN ('execution-started', 'result-returned', 'operation-answered', \
                        'work-resumed', 'artifacts-made-available') \
               AND coalesce(json_valid(detail), 0)) AS kept \
       FROM operational WHERE turn IN (SELECT value FROM json_each(?1))) \
     ORDER BY seq";

/// [`ACTS`], of the one act [`addressees`] reads: what the Turns' status needs, without a busy
/// Conversation's runs (most of its acts and nearly all of their bytes).
const ADDRESSING: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE turn IN (SELECT value FROM json_each(?1)) \
     AND +act = 'turn-addressed' ORDER BY seq"
);

/// [`ACTS`], of the expectations recorded on these Turns: all [`continues_many`] reads of them.
const EXPECTING: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE turn IN (SELECT value FROM json_each(?1)) \
     AND +act = 'expectation-recorded' ORDER BY seq"
);

const UNRESOLVED: &str = "SELECT caused_by, because FROM operational \
     WHERE caused_by IN (SELECT value FROM json_each(?1)) AND +act = 'assignment-unresolved' \
     ORDER BY seq";

/// `observes` links to these Turns and what each observing entry is.
const OBSERVERS: &str = "SELECT l.link_to, e.id, e.family, e.def_name, e.body \
     FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_relation = 'observes' AND l.link_to IN (SELECT value FROM json_each(?1)) \
     ORDER BY e.seq";

/// Deliveries to these participants whose material names one of these ids, by the reference index
/// every writer keeps: `status_of`'s `delivered` decodes each and asks for an item naming the Turn.
/// The unary `+` keeps a participant's whole delivery history from driving the read.
const DELIVERED: &str = "SELECT participant, material FROM delivery \
     WHERE id IN (SELECT r.src FROM ref_index r \
       WHERE r.target IN (SELECT value FROM json_each(?2)) AND r.kind = 'material') \
       AND +participant IN (SELECT value FROM json_each(?1)) \
     ORDER BY +seq";
/// Where an id is not one the reference index holds: the same question, read from the deliveries.
const DELIVERED_UNINDEXED: &str = "SELECT participant, material FROM delivery \
     WHERE participant IN (SELECT value FROM json_each(?1)) \
       AND EXISTS (SELECT 1 FROM json_each(?2) t WHERE instr(material, t.value) > 0) \
     ORDER BY seq";

#[derive(Clone, Debug)]
pub struct ConversationSecondaryArgs {
    pub conversation: String,
    pub ids: Vec<String>,
    pub overlay: Overlay,
}

#[derive(Clone, Debug)]
pub struct TurnFieldsArgs {
    pub ids: Vec<String>,
    pub fields: Vec<String>,
    pub overlay: Overlay,
}

/// The read. `window` is where a returned artifact's bytes are looked for; without one, a Turn a run
/// returned something with is pending.
#[derive(Clone, Copy, Default)]
pub struct ConversationSecondary<'w> {
    pub window: Option<&'w Window>,
}

impl ReadOp for ConversationSecondary<'_> {
    const READS_ERASED: bool = true;
    type Args = ConversationSecondaryArgs;
    type Row = ViewRow;
    const NAME: &'static str = "conversation-secondary";
    /// The Turns, their lines, homes and links, their acts, forms, expectation states (twice: the
    /// asks and `continues_work`'s candidates), what they read beyond the state, aliases, replies,
    /// observers, deliveries and what runs returned.
    const BUDGET: Budget = Budget { statements: 80 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let (row, _) = self.explained(scope, request)?;
        Ok(ReadAnswer {
            rows: vec![ViewRow(row)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// One Turn as read: its author and its body's two lists.
pub(crate) struct Turn {
    pub(crate) author: Option<String>,
    pub(crate) addressed_to: Vec<String>,
}

/// Why each pending Turn is pending, first reason kept.
#[derive(Default)]
pub(crate) struct Pending(pub(crate) Vec<(String, &'static str)>);

impl Pending {
    fn add(&mut self, id: &str, why: &'static str) {
        if !self.has(id) {
            self.0.push((id.to_owned(), why));
        }
    }
    fn has(&self, id: &str) -> bool {
        self.0.iter().any(|(seen, _)| seen == id)
    }
}

/// `python_says` (a `NotOwned`) for one Turn is that Turn's pending; anything else fails the read.
pub(crate) fn per_turn<T>(got: Result<T, OpError>) -> Result<Option<T>, OpError> {
    match got {
        Ok(v) => Ok(Some(v)),
        Err(OpError::NotOwned { .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

impl ConversationSecondary<'_> {
    /// The answer, and why each pending Turn is pending.
    pub fn explained(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<ConversationSecondaryArgs>,
    ) -> Result<(Py, Why), OpError> {
        let args = &request.args;
        let asked = once(args.ids.iter().cloned());
        if asked.len() > MOST {
            return Err(python_says("more Turns than one secondary read answers"));
        }
        let mut pending = Pending::default();
        let shown = self.shown_here(scope, &args.conversation, &asked)?;
        let (answered, mut why) = self.values(scope, &shown, &args.overlay, &mut pending)?;

        // Pending in the order asked.
        let order: HashMap<&str, usize> = asked
            .iter()
            .enumerate()
            .map(|(n, id)| (id.as_str(), n))
            .collect();
        why.sort_by_key(|(id, _)| order.get(id.as_str()).copied().unwrap_or(usize::MAX));
        let out = dict([
            ("id", Py::str(&args.conversation)),
            ("secondary", Py::List(answered)),
            (
                "pending",
                Py::List(why.iter().map(|(id, _)| Py::str(id)).collect()),
            ),
        ]);
        Ok((out, why))
    }

    /// The three exact `_turn_view` field values for `shown`, with anything not exact in `pending`.
    fn values(
        &self,
        scope: &mut dyn ReadScope,
        shown: &[String],
        overlay: &Overlay,
        pending: &mut Pending,
    ) -> Result<(Vec<Py>, Why), OpError> {
        let mut turns = read_turns(scope, shown, pending)?;
        let live: Vec<String> = shown
            .iter()
            .filter(|id| turns.contains_key(*id))
            .cloned()
            .collect();
        let deleted = lines(scope, &live, pending)?.deleted;
        turns.retain(|id, _| !pending.has(id));
        let ids: Vec<String> = shown
            .iter()
            .filter(|id| turns.contains_key(*id))
            .cloned()
            .collect();

        let acts = turn_acts(scope, &ids)?;

        // A DELETED TURN SHOWS NOTHING AS CURRENTLY USABLE, what its run returned included.
        let standing: Vec<String> = ids
            .iter()
            .filter(|id| !deleted.contains(*id))
            .cloned()
            .collect();
        let returned = self.returned(scope, &standing, pending)?;
        let addressees = addressees(scope, &ids, &turns, &acts, pending)?;
        let expectations = expectations(scope, &ids, &turns, &acts, overlay, None, pending)?;

        let mut answered = Vec::with_capacity(ids.len());
        for id in &ids {
            if pending.has(id) {
                continue;
            }
            answered.push(dict([
                ("id", Py::str(id)),
                (
                    "addressees",
                    addressees.get(id).cloned().unwrap_or(Py::List(vec![])),
                ),
                (
                    "expectations",
                    expectations.get(id).cloned().unwrap_or(Py::List(vec![])),
                ),
                (
                    "returned_with",
                    returned.get(id).cloned().unwrap_or(Py::List(vec![])),
                ),
            ]));
        }
        Ok((answered, std::mem::take(&mut pending.0)))
    }

    /// The asked ids filed in this Conversation (home or linked into it), in the order asked. Any
    /// other id is left out.
    fn shown_here(
        &self,
        scope: &mut dyn ReadScope,
        conversation: &str,
        asked: &[String],
    ) -> Result<Vec<String>, OpError> {
        let named: Vec<&str> = asked.iter().map(String::as_str).collect();
        if named.is_empty() {
            return Ok(Vec::new());
        }
        let mut here: HashSet<String> = HashSet::new();
        for link in reads::links_from(scope, reads::IN_CONVERSATION, &named)? {
            if link.to == conversation {
                here.insert(link.from);
            }
        }
        for link in reads::links_from(scope, reads::LINKED_INTO, &named)? {
            if link.to == conversation {
                here.insert(link.from);
            }
        }
        Ok(asked
            .iter()
            .filter(|id| here.contains(*id))
            .cloned()
            .collect())
    }

    /// `returned_with`: `public(describe(ref, verify="cached"))` of each ref the returning acts name.
    fn returned(
        &self,
        scope: &mut dyn ReadScope,
        ids: &[String],
        pending: &mut Pending,
    ) -> Result<HashMap<String, Py>, OpError> {
        let named: Vec<&str> = ids.iter().map(String::as_str).collect();
        let refs = match per_turn(objects::returned_of(scope, &named))? {
            Some(refs) => refs,
            None => {
                // One unreadable act among them: say which Turns returned anything at all.
                for id in ids {
                    pending.add(id, "what a run returned, in a shape this can't read");
                }
                return Ok(HashMap::new());
            }
        };
        let all: Vec<String> = once(refs.values().flatten().cloned());
        let Some(window) = self.window.filter(|_| !all.is_empty()) else {
            for (id, found) in &refs {
                if !found.is_empty() {
                    pending.add(id, "a returned artifact, with no Brain to look in");
                }
            }
            return Ok(refs
                .into_iter()
                .filter(|(_, found)| found.is_empty())
                .map(|(id, _)| (id, Py::List(vec![])))
                .collect());
        };
        let described = match per_turn(objects::described_cached(window, scope, &all))? {
            Some(d) => d,
            None => {
                for (id, found) in &refs {
                    if !found.is_empty() {
                        pending.add(id, "a returned artifact this can't describe");
                    }
                }
                HashMap::new()
            }
        };
        let mut out = HashMap::with_capacity(refs.len());
        for (id, found) in refs {
            if pending.has(&id) {
                continue;
            }
            let listed: Option<Vec<Py>> = found.iter().map(|r| described.get(r).cloned()).collect();
            match listed {
                Some(listed) => {
                    out.insert(id, Py::List(listed));
                }
                None => pending.add(&id, "a returned artifact this can't describe"),
            }
        }
        Ok(out)
    }
}

/// Python's `/api/turns?ids=&fields=` form. Unlike Conversation secondary, every id is asked; if
/// even one value is pending the route forwards whole so Python can preserve its per-id exception.
#[derive(Clone, Copy, Default)]
pub struct TurnFields<'w> {
    pub window: Option<&'w Window>,
}

impl ReadOp for TurnFields<'_> {
    const READS_ERASED: bool = true;
    type Args = TurnFieldsArgs;
    type Row = ViewRow;
    const NAME: &'static str = "turn-fields";
    const BUDGET: Budget = Budget { statements: 80 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let asked = once(request.args.ids.iter().cloned());
        if asked.len() > MOST {
            return Err(python_says("more Turns than one fields read answers"));
        }
        let secondary = ConversationSecondary {
            window: self.window,
        };
        let mut pending = Pending::default();
        let (rows, why) = secondary.values(scope, &asked, &request.args.overlay, &mut pending)?;
        if !why.is_empty() {
            return Err(python_says("a Turn fields value this can't read exactly"));
        }
        let turns = rows
            .into_iter()
            .map(|row| {
                let id = row.get("id").cloned().unwrap_or(Py::None);
                let mut turn = dict([("id", id.clone())]);
                for field in &request.args.fields {
                    if let Some(value) = row.get(field).cloned() {
                        turn.set(field, value);
                    }
                }
                dict([("id", id), ("turn", turn)])
            })
            .collect();
        Ok(ReadAnswer {
            rows: vec![ViewRow(dict([
                ("turns", Py::List(turns)),
                ("limit", Py::int(MOST as i64)),
                (
                    "fields",
                    Py::List(request.args.fields.iter().map(Py::str).collect()),
                ),
            ]))],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// Each asked id the record holds as a Turn, with its body's lists. Anything else is pending.
pub(crate) fn read_turns(
    scope: &mut dyn ReadScope,
    ids: &[String],
    pending: &mut Pending,
) -> Result<HashMap<String, Turn>, OpError> {
    let mut out = HashMap::with_capacity(ids.len());
    if ids.is_empty() {
        return Ok(out);
    }
    let list = id_list(ids.iter().map(String::as_str));
    let mut odd: Vec<(String, &'static str)> = Vec::new();
    scope.query(TURNS, &[Param::Text(&list)], &mut |row| {
        let id = reads::text(row, 0)?.unwrap_or_default();
        let family = reads::text(row, 1)?.unwrap_or_default();
        let kind = reads::text(row, 2)?;
        let is_link = reads::text(row, 3)?.is_some();
        if family != "entry" || kind.as_deref() != Some(reads::CONTRIBUTION) || is_link {
            odd.push((id, "an id that is not a Turn"));
            return Ok(Flow::Continue);
        }
        let body = reads::text(row, 5)?.as_deref().and_then(|raw| {
            // A permanently deleted Turn reads as its Kind's empty shape.
            loads(raw).map(|body| crate::erased_shape(Some(reads::CONTRIBUTION), raw, body))
        });
        let lists = body.as_ref().and_then(|body| {
            let parts = matches!(body.get("parts"), Some(Py::List(_)));
            let Some(Py::List(to)) = body.get("addressed_to") else {
                return None;
            };
            let to: Option<Vec<String>> = to
                .iter()
                .map(|who| who.as_str().map(str::to_owned))
                .collect();
            to.filter(|_| parts)
        });
        match lists {
            Some(addressed_to) => {
                out.insert(
                    id,
                    Turn {
                        author: reads::text(row, 4)?,
                        addressed_to,
                    },
                );
            }
            None => odd.push((id, "a Turn without lists of parts and addressees")),
        }
        Ok(Flow::Continue)
    })?;
    for (id, why) in odd {
        pending.add(&id, why);
    }
    for id in ids {
        if !out.contains_key(id) {
            pending.add(id, "an id that is not a Turn");
        }
    }
    Ok(out)
}

/// What has happened to the lines of Turns asked by their own ids.
#[derive(Default)]
struct Lines {
    /// Those a deletion ends.
    deleted: HashSet<String>,
    /// Those edited or deleted.
    changed: Vec<String>,
}

/// The lines of `ids`. A later version asked by its own id is pending: what its line reads as
/// there is `presented`'s.
fn lines(
    scope: &mut dyn ReadScope,
    ids: &[String],
    pending: &mut Pending,
) -> Result<Lines, OpError> {
    let mut out = Lines::default();
    if ids.is_empty() {
        return Ok(out);
    }
    let asked: Vec<Id> = ids.iter().cloned().map(Id).collect();
    let lines = lines_of(scope, &asked)?;
    for id in &asked {
        match lines.get(id) {
            Some(line) if line.root == id.0 => {
                if line.deletion.is_some() {
                    out.deleted.insert(id.0.clone());
                }
                if line.deletion.is_some() || line.versions.len() > 1 {
                    out.changed.push(id.0.clone());
                }
            }
            _ => pending.add(&id.0, "a later version's line"),
        }
    }
    Ok(out)
}

/// `corpus.operational(turn=)` of each, in append order. One statement.
pub(crate) fn turn_acts(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, Vec<Act>>, OpError> {
    acts_of(scope, ACTS, ids)
}

/// [`turn_acts`], with the heavy acts' `detail` held back ([`ACTS_HELD`]).
pub(crate) fn turn_acts_held(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, Vec<Act>>, OpError> {
    let mut out: HashMap<String, Vec<Act>> = HashMap::with_capacity(ids.len());
    if ids.is_empty() {
        return Ok(out);
    }
    let list = id_list(ids.iter().map(String::as_str));
    scope.query(ACTS_HELD, &[Param::Text(&list)], &mut |row| {
        let act = Act::read_held(row, 0)?;
        if let Some(turn) = act.turn.clone() {
            out.entry(turn).or_default().push(act);
        }
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

/// [`turn_acts`], of `turn-addressed` alone: all [`addressees`] reads of them.
fn addressing_acts(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, Vec<Act>>, OpError> {
    acts_of(scope, ADDRESSING, ids)
}

fn acts_of(
    scope: &mut dyn ReadScope,
    sql: &'static str,
    ids: &[String],
) -> Result<HashMap<String, Vec<Act>>, OpError> {
    let mut out: HashMap<String, Vec<Act>> = HashMap::with_capacity(ids.len());
    if ids.is_empty() {
        return Ok(out);
    }
    for act in read_acts(scope, sql, &id_list(ids.iter().map(String::as_str)))? {
        if let Some(turn) = act.turn.clone() {
            out.entry(turn).or_default().push(act);
        }
    }
    Ok(out)
}

/// `_turn_view`'s `addressees`: for each of `addressees_of(...)["all"]`, `status_of` and the later
/// addressing.
pub(crate) fn addressees(
    scope: &mut dyn ReadScope,
    ids: &[String],
    turns: &HashMap<String, Turn>,
    acts: &HashMap<String, Vec<Act>>,
    pending: &mut Pending,
) -> Result<HashMap<String, Py>, OpError> {
    struct Later {
        participant: Option<String>,
        by: String,
        because: Option<String>,
    }
    let mut later: HashMap<&str, Vec<Later>> = HashMap::new();
    let mut all: HashMap<&str, Vec<String>> = HashMap::new();
    for id in ids {
        let turn = &turns[id];
        let mut rows = Vec::new();
        let mut bad = false;
        for act in acts
            .get(id)
            .into_iter()
            .flatten()
            .filter(|a| a.is("turn-addressed"))
        {
            let Some(about) = per_turn(act.about_items())? else {
                bad = true;
                break;
            };
            let participant = match about.first() {
                None => None,
                Some(first) => match per_turn(first.string())? {
                    Some(Some(who)) => Some(who),
                    _ => {
                        bad = true;
                        break;
                    }
                },
            };
            let Some(by) = act.actor.clone() else {
                bad = true;
                break;
            };
            rows.push(Later {
                participant,
                by,
                because: act.because.clone(),
            });
        }
        if bad {
            pending.add(id, "a later addressing this can't read");
            continue;
        }
        let who = once(
            turn.addressed_to.iter().cloned().chain(
                rows.iter()
                    .filter_map(|x| x.participant.clone())
                    .filter(|who| !who.is_empty()),
            ),
        );
        all.insert(id.as_str(), who);
        later.insert(id.as_str(), rows);
    }
    let with: Vec<&str> = ids
        .iter()
        .map(String::as_str)
        .filter(|id| all.get(id).is_some_and(|who| !who.is_empty()))
        .collect();
    if with.is_empty() {
        return Ok(all
            .into_keys()
            .map(|id| (id.to_owned(), Py::List(vec![])))
            .collect());
    }

    // Who replied to each, by the reply link's author.
    let mut replied: HashMap<String, HashSet<Option<String>>> = HashMap::new();
    for link in reads::links_to(scope, reads::REPLIES_TO, &with)? {
        replied
            .entry(link.to)
            .or_default()
            .insert(link.attributed_to);
    }
    // Each observer that is an observation of a failed delivery: (Turn, id, detail).
    let mut failures: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut unreadable: HashSet<String> = HashSet::new();
    let list = id_list(with.iter().copied());
    scope.query(OBSERVERS, &[Param::Text(&list)], &mut |row| {
        let turn = reads::text(row, 0)?.unwrap_or_default();
        let observer = reads::text(row, 1)?.unwrap_or_default();
        let family = reads::text(row, 2)?.unwrap_or_default();
        let kind = reads::text(row, 3)?;
        if family != "entry" || kind.as_deref() != Some("observation") {
            return Ok(Flow::Continue);
        }
        let body = reads::text(row, 4)?.as_deref().and_then(loads);
        match body.as_ref().and_then(|b| b.get("what")) {
            Some(Py::Str(what)) if what == "delivery-failed" => {
                // `body.get("detail", "")`, which only text can answer `startswith` of.
                match body.as_ref().and_then(|b| b.get("detail")) {
                    None => failures
                        .entry(turn)
                        .or_default()
                        .push((observer, String::new())),
                    Some(Py::Str(detail)) => failures
                        .entry(turn)
                        .or_default()
                        .push((observer, detail.clone())),
                    _ => {
                        unreadable.insert(turn);
                    }
                }
            }
            Some(Py::Str(_)) => {}
            _ => {
                unreadable.insert(turn);
            }
        }
        Ok(Flow::Continue)
    })?;
    // Which of these Turns each participant was delivered.
    let people = once(with.iter().flat_map(|id| all[id].iter().cloned()));
    let wanted: HashSet<&str> = with.iter().copied().collect();
    let mut delivered: HashSet<(String, String)> = HashSet::new();
    let mut undecodable = false;
    let delivered_read = if with.iter().all(|id| crate::in_reference_index(id)) {
        DELIVERED
    } else {
        DELIVERED_UNINDEXED
    };
    scope.query(
        delivered_read,
        &[
            Param::Text(&id_list(people.iter().map(String::as_str))),
            Param::Text(&list),
        ],
        &mut |row| {
            let participant = reads::text(row, 0)?.unwrap_or_default();
            let Some(material) = reads::text(row, 1)?.as_deref().and_then(loads) else {
                undecodable = true;
                return Ok(Flow::Stop);
            };
            for item in material.as_list().into_iter().flatten() {
                if let Some(entry) = item.get("entry").and_then(Py::as_str)
                    && wanted.contains(entry)
                {
                    delivered.insert((participant.clone(), entry.to_owned()));
                }
            }
            Ok(Flow::Continue)
        },
    )?;
    if undecodable {
        return Err(python_says("a delivery's material this cannot read"));
    }
    let mut named: Vec<String> = Vec::new();
    for id in &with {
        named.extend(all[id].iter().cloned());
        named.extend(later[id].iter().map(|x| x.by.clone()));
    }
    named.sort();
    named.dedup();
    let names = aliases(scope, &named)?;
    let alias = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_owned());

    let mut out = HashMap::with_capacity(all.len());
    for (id, who) in &all {
        if unreadable.contains(*id) && !who.is_empty() {
            pending.add(id, "an observation of a Turn this can't read");
            continue;
        }
        let mut rows = Vec::with_capacity(who.len());
        let mut ambiguous = false;
        for person in who {
            let turn = &turns[*id];
            let first_later = later[id]
                .iter()
                .find(|x| x.participant.as_deref() == Some(person.as_str()));
            let failed: Vec<&String> = failures
                .get(*id)
                .into_iter()
                .flatten()
                .filter(|(_, detail)| detail.starts_with(person.as_str()))
                .map(|(observer, _)| observer)
                .collect();
            if failed.len() > 1 {
                ambiguous = true;
                break;
            }
            let responded = replied
                .get(*id)
                .is_some_and(|by| by.contains(&Some(person.clone())));
            rows.push(dict([
                ("participant", Py::str(person)),
                ("alias", Py::str(alias(person))),
                (
                    "addressed",
                    Py::Bool(turn.addressed_to.contains(person) || first_later.is_some()),
                ),
                (
                    "delivered",
                    Py::Bool(delivered.contains(&(person.clone(), (*id).to_owned()))),
                ),
                ("responded", Py::Bool(responded)),
                ("failed", failed.first().map_or(Py::None, |f| Py::str(*f))),
                ("addressed_later", Py::Bool(first_later.is_some())),
                (
                    "addressed_by",
                    first_later.map_or(Py::None, |x| Py::str(alias(&x.by))),
                ),
                (
                    "addressed_because",
                    first_later.map_or(Py::None, |x| Py::opt_str(x.because.as_deref())),
                ),
            ]));
        }
        if ambiguous {
            pending.add(id, "two failure observations of one addressee");
            continue;
        }
        out.insert((*id).to_owned(), Py::List(rows));
    }
    Ok(out)
}

/// The original addressees' `_status_of` rows for each Turn, set-based across all ids. Later-only
/// addressees are deliberately omitted: `awaiting_response` and `failures_in` iterate the Turn
/// body's original `addressed_to` list.
pub(crate) fn original_addressee_status(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, Py>, OpError> {
    let mut pending = Pending::default();
    let mut turns = read_turns(scope, ids, &mut pending)?;
    let addressed: Vec<String> = ids
        .iter()
        .filter(|id| {
            turns
                .get(*id)
                .is_some_and(|turn| !turn.addressed_to.is_empty())
        })
        .cloned()
        .collect();
    // Python walks each Turn as it now reads: a deleted one addresses nobody, and an edited one
    // whoever its current version says.
    let changed: Vec<Id> = lines(scope, &addressed, &mut pending)?
        .changed
        .into_iter()
        .map(Id)
        .collect();
    if !changed.is_empty() {
        for (id, reading) in now_reads(scope, &changed)? {
            let now = (!reading.python_says)
                .then(|| loads(&reading.body_json))
                .flatten();
            let to: Option<Vec<String>> = now
                .as_ref()
                .and_then(|body| body.get("addressed_to"))
                .and_then(Py::as_list)
                .and_then(|to| {
                    to.iter()
                        .map(|who| who.as_str().map(str::to_owned))
                        .collect()
                });
            match (to, turns.get_mut(&id.0)) {
                (Some(to), Some(turn)) => turn.addressed_to = to,
                (None, _) => pending.add(&id.0, "an edited or deleted Turn this can't read"),
                (Some(_), None) => {}
            }
        }
    }
    turns.retain(|id, turn| !turn.addressed_to.is_empty() && !pending.has(id));
    let live: Vec<String> = ids
        .iter()
        .filter(|id| turns.contains_key(*id))
        .cloned()
        .collect();
    let acts = addressing_acts(scope, &live)?;
    let mut values = addressees(scope, &live, &turns, &acts, &mut pending)?;
    if !pending.0.is_empty() {
        return Err(python_says("an addressee status this cannot read exactly"));
    }
    for id in &live {
        let original = &turns[id].addressed_to;
        if let Some(Py::List(rows)) = values.get_mut(id) {
            rows.retain(|row| {
                row.get("participant")
                    .and_then(Py::as_str)
                    .is_some_and(|who| original.iter().any(|id| id == who))
            });
        }
    }
    Ok(values)
}

/// `_turn_view`'s `expectations`: each ask recorded on the Turn, then each question of the decision
/// forms on it, once, as `_expectation_view` shows it on this Turn.
pub(crate) fn expectations(
    scope: &mut dyn ReadScope,
    ids: &[String],
    turns: &HashMap<String, Turn>,
    acts: &HashMap<String, Vec<Act>>,
    overlay: &Overlay,
    known: Option<&HashMap<String, i64>>,
    pending: &mut Pending,
) -> Result<HashMap<String, Py>, OpError> {
    // `decision_forms_on`, then `decision_form` of each (one batch for every Turn).
    let mut forms_on: HashMap<&str, Vec<String>> = HashMap::new();
    for id in ids {
        let mut found = Vec::new();
        for act in acts.get(id).into_iter().flatten() {
            if act.is("decision-form") {
                found.push(act.id.clone());
            } else if act.is("decision-form-attached")
                && let Some(cause) = act.caused_by.clone().filter(|c| !c.is_empty())
            {
                found.push(cause);
            }
        }
        forms_on.insert(id.as_str(), once(found));
    }
    let all_forms = once(forms_on.values().flatten().cloned());
    let read = if all_forms.is_empty() {
        Ok(Vec::new())
    } else {
        forms::forms(scope, &all_forms)
    };
    let forms = match per_turn(read)? {
        Some(forms) => forms,
        None => {
            for id in ids {
                if !forms_on[id.as_str()].is_empty() {
                    pending.add(id, "a decision form this can't read");
                }
            }
            Vec::new()
        }
    };
    let mut asks_of: HashMap<&str, Vec<String>> = HashMap::new();
    for id in ids {
        let mut asks: Vec<String> = acts
            .get(id)
            .into_iter()
            .flatten()
            .filter(|a| a.is("expectation-recorded"))
            .map(|a| a.id.clone())
            .collect();
        for form_id in &forms_on[id.as_str()] {
            if let Some(form) = forms.iter().find(|f| f.form == *form_id) {
                asks.extend(form.questions.iter().map(|q| q.expectation.clone()));
            }
        }
        asks_of.insert(id.as_str(), once(asks));
    }
    let all_asks = once(asks_of.values().flatten().cloned());
    if all_asks.is_empty() {
        return Ok(ids
            .iter()
            .map(|id| (id.clone(), Py::List(vec![])))
            .collect());
    }
    let states = match per_turn(expectation_states(scope, all_asks.clone()))? {
        Some(states) => states,
        None => {
            for id in ids {
                if !asks_of[id.as_str()].is_empty() {
                    pending.add(id, "an ask whose state this can't read");
                }
            }
            return Ok(ids
                .iter()
                .filter(|id| asks_of[id.as_str()].is_empty())
                .map(|id| (id.clone(), Py::List(vec![])))
                .collect());
        }
    };
    let state_of: HashMap<&str, &ExpectationState> =
        states.iter().map(|s| (s.expectation.as_str(), s)).collect();

    // `unresolved_because`: the first `assignment-unresolved` each caused.
    let mut unresolved: HashMap<String, Option<String>> = HashMap::new();
    scope.query(
        UNRESOLVED,
        &[Param::Text(&id_list(all_asks.iter().map(String::as_str)))],
        &mut |row| {
            let cause = reads::text(row, 0)?.unwrap_or_default();
            let because = reads::text(row, 1)?;
            unresolved.entry(cause).or_insert(because);
            Ok(Flow::Continue)
        },
    )?;
    let answered = answered_many(scope, &states, known)?;
    let continues = continues_many(scope, ids, turns, &asks_of, &state_of)?;

    let mut named: Vec<String> = Vec::new();
    for state in &states {
        named.extend(state.expected_of.clone());
        named.extend(state.recorded_by.clone());
        if let Some(by) = state.withdrawn.as_ref().and_then(|w| w.by.clone()) {
            named.push(by);
        }
        if let Some(by) = state.lapsed.as_ref().and_then(|l| l.by.clone()) {
            named.push(by);
        }
    }
    named.sort();
    named.dedup();
    let names = aliases(scope, &named)?;

    let mut out = HashMap::with_capacity(ids.len());
    'turns: for id in ids {
        if pending.has(id) {
            continue;
        }
        let mut views = Vec::new();
        for ask in &asks_of[id.as_str()] {
            let Some(state) = state_of.get(ask.as_str()) else {
                pending.add(id, "an ask whose state this can't read");
                continue 'turns;
            };
            let continuing = match continues.get(&(id.clone(), ask.clone())) {
                Some(Some(continuing)) => *continuing,
                None => false,
                Some(None) => {
                    pending.add(id, "an ask whose continuation can't be read");
                    continue 'turns;
                }
            };
            let Some(Some(answer)) = answered.get(ask.as_str()).cloned() else {
                pending.add(id, "an answering reply this cannot read");
                continue 'turns;
            };
            let because = unresolved.get(ask).cloned().flatten();
            match per_turn(expectation_py_from(
                scope, state, overlay, &names, because, answer, continuing,
            ))? {
                Some(view) => views.push(view),
                None => {
                    pending.add(id, "an ask this can't show");
                    continue 'turns;
                }
            }
        }
        out.insert(id.clone(), Py::List(views));
    }
    Ok(out)
}

/// `_answering_reply` of each state: `Some(None)` where it can't be read here.
fn answered_many(
    scope: &mut dyn ReadScope,
    states: &[ExpectationState],
    known: Option<&HashMap<String, i64>>,
) -> Result<HashMap<String, Option<Py>>, OpError> {
    let mut out: HashMap<String, Option<Py>> = HashMap::with_capacity(states.len());
    let mut replies_of: HashMap<&str, Vec<String>> = HashMap::new();
    for state in states {
        let mut ids = Vec::with_capacity(state.replies_from_expected.len());
        let mut readable = true;
        for id in &state.replies_from_expected {
            match per_turn(id.string())? {
                Some(Some(id)) => ids.push(id),
                _ => readable = false,
            }
        }
        if readable {
            replies_of.insert(state.expectation.as_str(), ids);
        } else {
            out.insert(state.expectation.clone(), None);
        }
    }
    let every: Vec<String> = once(replies_of.values().flatten().cloned());
    let asked: Vec<&str> = every.iter().map(String::as_str).collect();
    let heads = if asked.is_empty() {
        HashMap::new()
    } else {
        reads::heads(scope, &asked)?
    };
    // `max` keeps the first of equal times.
    let mut chosen: HashMap<&str, (&str, &reads::Head)> = HashMap::new();
    for (ask, replies) in &replies_of {
        let mut newest: Option<(&str, &reads::Head)> = None;
        for reply in replies {
            if let Some(head) = heads.get(reply)
                && newest.is_none_or(|(_, held)| {
                    reads::as_f64(&head.recorded_at) > reads::as_f64(&held.recorded_at)
                })
            {
                newest = Some((reply.as_str(), head));
            }
        }
        match newest {
            Some(found) => {
                chosen.insert(ask, found);
            }
            None => {
                out.insert((*ask).to_owned(), Some(Py::None));
            }
        }
    }
    let picked: Vec<String> = once(chosen.values().map(|(id, _)| (*id).to_owned()));
    if picked.is_empty() {
        return Ok(out);
    }
    let picked_ids: Vec<Id> = picked.iter().cloned().map(Id).collect();
    let readings = now_reads(scope, &picked_ids)?;
    // A number ranks its whole Conversation, so one the caller has already ranked is not asked.
    let named: Vec<&str> = picked
        .iter()
        .map(String::as_str)
        .filter(|id| !known.is_some_and(|known| known.contains_key(*id)))
        .collect();
    let mut numbers = if named.is_empty() {
        HashMap::new()
    } else {
        let homes = reads::homes_of(scope, &named)?;
        reads::numbers_of(scope, &homes)?
    };
    if let Some(known) = known {
        for id in &picked {
            if let Some(number) = known.get(id) {
                numbers.insert(id.clone(), *number);
            }
        }
    }
    let reply_acts = turn_acts(scope, &picked)?;
    let none = Vec::new();
    for state in states {
        let Some((reply, head)) = chosen.get(state.expectation.as_str()) else {
            continue;
        };
        let view = (|| -> Result<Py, OpError> {
            let reading = readings
                .get(&Id((*reply).to_owned()))
                .filter(|r| !r.python_says)
                .ok_or_else(|| python_says("an answering reply this cannot read"))?;
            let body = py_body(&reading.body_json)?;
            let parts = match body.get("parts") {
                None | Some(Py::None) => Vec::new(),
                Some(Py::List(parts)) => parts.clone(),
                Some(_) => return Err(python_says("a reply's parts that are not a list")),
            };
            let mut said = Vec::new();
            for part in &parts {
                if !part.is_dict() {
                    return Err(python_says("a reply's part that is not an object"));
                }
                if part.get("type").and_then(Py::as_str) == Some("text") {
                    match part.get("text") {
                        None | Some(Py::None) => said.push(""),
                        Some(Py::Str(words)) => said.push(words.as_str()),
                        Some(_) => return Err(python_says("a reply's text that is not text")),
                    }
                }
            }
            let joined = said.join(" ");
            let withdrew = match &state.withdrawn {
                Some(w) => w.reply.string()?.as_deref() == Some(*reply),
                None => false,
            };
            Ok(dict([
                ("turn", Py::str(*reply)),
                (
                    "number",
                    numbers.get(*reply).copied().map_or(Py::None, Py::int),
                ),
                ("said", Py::str(python::strip(&joined))),
                ("author", Py::opt_str(head.attributed_to.as_deref())),
                ("chose", chose_of(reply_acts.get(*reply).unwrap_or(&none))?),
                ("withdrawn", Py::Bool(withdrew)),
            ]))
        })();
        out.insert(state.expectation.clone(), per_turn(view)?);
    }
    Ok(out)
}

/// `continues_work`, by (Turn, ask): the batch proves most false at once, and each one that might
/// be true is asked in full. `None` where it can't be read here.
fn continues_many(
    scope: &mut dyn ReadScope,
    ids: &[String],
    turns: &HashMap<String, Turn>,
    asks_of: &HashMap<&str, Vec<String>>,
    state_of: &HashMap<&str, &ExpectationState>,
) -> Result<HashMap<(String, String), Option<bool>>, OpError> {
    let mut out = HashMap::new();
    // The asks that need looking at: asked of somebody other than the post's author.
    let mut open: Vec<(&str, &str, &str)> = Vec::new();
    for id in ids {
        let author = turns[id].author.as_deref();
        for ask in &asks_of[id.as_str()] {
            let Some(state) = state_of.get(ask.as_str()) else {
                continue;
            };
            match state.expected_of.as_deref() {
                Some(requester) if author != Some(requester) => {
                    open.push((id.as_str(), ask.as_str(), requester));
                }
                _ => {
                    out.insert((id.clone(), ask.clone()), Some(false));
                }
            }
        }
    }
    if open.is_empty() {
        return Ok(out);
    }
    let posts: Vec<&str> = once(open.iter().map(|(id, _, _)| (*id).to_owned()))
        .into_iter()
        .map(|id| ids.iter().find(|x| **x == id).unwrap().as_str())
        .collect();
    let mut places: HashMap<&str, Vec<String>> = posts
        .iter()
        .map(|id| (*id, vec![(*id).to_owned()]))
        .collect();
    for link in reads::links_from(scope, reads::REPLIES_TO, &posts)? {
        if let Some(at) = places.get_mut(link.from.as_str()) {
            at.push(link.to);
        }
    }
    let every = once(places.values().flatten().cloned());
    let acts = acts_of(scope, EXPECTING, &every)?;
    let mut candidates_of: HashMap<&str, Vec<String>> = HashMap::new();
    for (post, at) in &places {
        let mut found = Vec::new();
        for turn in once(at.iter().cloned()) {
            for act in acts.get(&turn).into_iter().flatten() {
                if act.is("expectation-recorded") {
                    found.extend(act.caused_by.clone().filter(|c| !c.is_empty()));
                    found.push(act.id.clone());
                }
            }
        }
        candidates_of.insert(*post, once(found));
    }
    let all = once(candidates_of.values().flatten().cloned());
    let found = match per_turn(expectation_states(scope, all))? {
        Some(found) => found,
        None => {
            for (id, ask, _) in open {
                out.insert((id.to_owned(), ask.to_owned()), None);
            }
            return Ok(out);
        }
    };
    let found_of: HashMap<&str, &ExpectationState> =
        found.iter().map(|s| (s.expectation.as_str(), s)).collect();
    for (id, ask, requester) in open {
        let author = turns[id].author.as_deref();
        let may = candidates_of[id].iter().any(|c| {
            found_of.get(c.as_str()).is_some_and(|candidate| {
                candidate.recorded_by.as_deref() == Some(requester)
                    && candidate.satisfied_by.is_empty()
                    && candidate.expected_of.as_deref() == author
            })
        });
        // Only where one might be is the whole question asked, with its authority.
        let answer = match may {
            false => Some(false),
            true => per_turn(crate::continuation::continues_work(
                scope, id, requester, author,
            ))?,
        };
        out.insert((id.to_owned(), ask.to_owned()), answer);
    }
    Ok(out)
}
