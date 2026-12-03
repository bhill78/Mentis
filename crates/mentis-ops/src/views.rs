//! Durable R4.2 view foundations.  These are the small record-only projections shared by the
//! owner HTTP routes; live expectation booleans remain in [`crate::overlay`], where the durable
//! read and poll marker are checked in one scope.
//!
//! **Python's exact bytes, or nothing.** A field here is computed as Python computes it, or the
//! whole read is [`python_says`] and the route forwards. No field is filled with a null, a false or
//! an empty list because this can't work it out: each constant below is one a guard has proved.

use std::collections::{HashMap, HashSet};

use mentis_record::{Flow, Id, Param, ReadScope, RecordError, Row, Value};
use mentis_rules::{Reading, id_list, lines_of, now_reads, standing_many};

use crate::acts::Act;
use crate::conversation_secondary as secondary;
use crate::expectation_states::{ExpectationState, ExpectationStates, ExpectationStatesArgs};
use crate::forms::{self, Form};
use crate::overlay::{Overlay, execution_bool};
use crate::pyjson::{Py, dict, loads};
use crate::python;
use crate::stored::python_says;
use crate::turn_parts;
use crate::window::{Window, classify, objects, reads};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest};

/// An answer already in Python's JSON shape. Adapters use [`Py::dumps`]; this implementation only
/// satisfies the read catalogue's row bound.
#[derive(Debug)]
pub struct ViewRow(pub Py);

impl serde::Serialize for ViewRow {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&self.0.dumps())
    }
}

const PERSONAS: &str = "SELECT id, body FROM entry WHERE +family = 'entry' AND def_name = 'persona' \
    AND link_relation IS NULL ORDER BY seq";
const ROOT_KIND: &str = "SELECT def_name FROM entry WHERE id = ?1 LIMIT 1";
const LINKS_TO: &str = "SELECT id, link_from FROM entry WHERE link_relation = ?1 AND link_to = ?2 \
    ORDER BY seq";
const TOPICS: &str = "SELECT e.id FROM entry l JOIN entry e ON e.id = l.link_from \
    WHERE l.link_relation = 'topic-of' AND l.link_to = ?1 ORDER BY e.recorded_at, e.seq";

pub(crate) fn py_body(text: &str) -> Result<Py, OpError> {
    loads(text).ok_or_else(|| python_says("a body this cannot read"))
}

fn body_text(body: &Py, key: &str) -> Result<Option<String>, OpError> {
    if !body.is_dict() {
        return Err(python_says("a body that is not an object"));
    }
    match body.get(key) {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(value)) => Ok(Some(value.clone())),
        _ => Err(python_says("a field that is not text")),
    }
}

fn standing(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, mentis_rules::Standing>, OpError> {
    let asked: Vec<Id> = ids.iter().cloned().map(Id).collect();
    Ok(standing_many(scope, &asked, None)?
        .into_iter()
        .map(|(id, row)| (id.0, row))
        .collect())
}

/// `Conversations.alias`, for each of these: what [`crate::lists::aliases_of`] says, and a caller
/// shows anything it leaves out as itself.
pub(crate) fn aliases(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, String>, OpError> {
    let asked: Vec<Id> = ids.iter().cloned().map(Id).collect();
    crate::lists::aliases_of(scope, &asked)
}

/// Each once, where it first came.
pub(crate) fn once(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

pub(crate) fn expectation_states(
    scope: &mut dyn ReadScope,
    ids: Vec<String>,
) -> Result<Vec<ExpectationState>, OpError> {
    let asked = ReadRequest {
        args: ExpectationStatesArgs { ids },
        cursor: None,
        limit: None,
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(5),
    };
    Ok(ExpectationStates.read(scope, &asked)?.rows)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Personas;

impl ReadOp for Personas {
    type Args = ();
    type Row = ViewRow;
    const NAME: &'static str = "personas";
    const BUDGET: Budget = Budget { statements: 2 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        _: &ReadRequest<()>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let mut raw = Vec::new();
        scope.query(PERSONAS, &[], &mut |row| {
            raw.push((
                reads::text(row, 0)?.unwrap_or_default(),
                reads::text(row, 1)?.unwrap_or_default(),
            ));
            Ok(Flow::Continue)
        })?;
        let ids: Vec<String> = raw.iter().map(|(id, _)| id.clone()).collect();
        let states = standing(scope, &ids)?;
        let mut rows = Vec::new();
        for (id, body) in raw {
            if !states.get(&id).is_some_and(|state| state.stands) {
                continue;
            }
            let body = py_body(&body)?;
            rows.push(dict([
                ("persona", Py::str(id)),
                ("name", Py::opt_str(body_text(&body, "name")?.as_deref())),
                (
                    "behaviour",
                    Py::opt_str(body_text(&body, "behaviour")?.as_deref()),
                ),
                (
                    "about",
                    Py::str(body_text(&body, "about")?.unwrap_or_default()),
                ),
                ("stands", Py::Bool(true)),
            ]));
        }
        Ok(ReadAnswer {
            rows: vec![ViewRow(dict([("personas", Py::List(rows))]))],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct ConversationFieldsArgs {
    pub conversation: String,
    pub fields: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ConversationFields;

impl ReadOp for ConversationFields {
    const READS_ERASED: bool = true;
    type Args = ConversationFieldsArgs;
    type Row = ViewRow;
    const NAME: &'static str = "conversation-fields";
    const BUDGET: Budget = Budget { statements: 13 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let id = &request.args.conversation;
        let mut kind = None;
        scope.query(ROOT_KIND, &[Param::Text(id)], &mut |row| {
            kind = reads::text(row, 0)?;
            Ok(Flow::Stop)
        })?;
        if kind.as_deref() != Some("conversation") {
            return Err(OpError::NotFound { what: id.clone() });
        }
        let reads = now_reads(scope, &[Id(id.clone())])?;
        let now = reads
            .get(&Id(id.clone()))
            .ok_or_else(|| OpError::NotFound { what: id.clone() })?;
        if now.python_says {
            return Err(python_says("a Conversation version this cannot read"));
        }
        let body = py_body(&now.body_json)?;
        let mut out = dict([("id", Py::str(id))]);
        if request.args.fields.iter().any(|f| f == "name") {
            // `conv["body"]["name"]`, which raises where it is missing.
            if body.get("name").is_none() {
                return Err(python_says("a Conversation with no name"));
            }
            out.set("name", Py::opt_str(body_text(&body, "name")?.as_deref()));
        }
        if request.args.fields.iter().any(|f| f == "about") {
            out.set("about", Py::opt_str(body_text(&body, "about")?.as_deref()));
        }
        if request.args.fields.iter().any(|f| f == "participants") {
            out.set("participants", participants(scope, id)?);
        }
        if request.args.fields.iter().any(|f| f == "topics") {
            out.set("topics", topics(scope, id)?);
        }
        Ok(ReadAnswer {
            rows: vec![ViewRow(out)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

fn participants(scope: &mut dyn ReadScope, conversation: &str) -> Result<Py, OpError> {
    let mut links = Vec::new();
    scope.query(
        LINKS_TO,
        &[Param::Text("participates-in"), Param::Text(conversation)],
        &mut |row| {
            links.push((
                reads::text(row, 0)?.unwrap_or_default(),
                reads::text(row, 1)?.unwrap_or_default(),
            ));
            Ok(Flow::Continue)
        },
    )?;
    // `sorted(set(_linked(PARTICIPATES_IN, to=)))`: every participation link, as Python reads them.
    let mut ids: Vec<String> = links.into_iter().map(|(_, p)| p).collect();
    ids.sort();
    ids.dedup();
    let names = aliases(scope, &ids)?;

    let defaults = crate::lists::runtime_defaults(scope)?;
    if defaults
        .values()
        .any(|d| !matches!(d.runtime, Py::None | Py::Str(_)))
    {
        return Err(python_says("a field that is not text"));
    }
    let rows = ids
        .into_iter()
        .map(|id| {
            let mut row = dict([
                ("participant", Py::str(&id)),
                (
                    "alias",
                    Py::str(names.get(&id).cloned().unwrap_or_else(|| id.clone())),
                ),
            ]);
            let declared = defaults.get(&id);
            row.set(
                "default_runtime",
                declared.map_or(Py::None, |d| d.runtime.clone()),
            );
            row.set(
                "runtime_mode",
                Py::str(crate::lists::runtime_mode(declared)),
            );
            if let Some(d) = declared {
                row.set("runtime_declaration", Py::str(&d.declaration));
            }
            row
        })
        .collect();
    Ok(Py::List(rows))
}

fn topics(scope: &mut dyn ReadScope, conversation: &str) -> Result<Py, OpError> {
    let mut ids = Vec::new();
    scope.query(TOPICS, &[Param::Text(conversation)], &mut |row| {
        ids.push(reads::text(row, 0)?.unwrap_or_default());
        Ok(Flow::Continue)
    })?;
    ids.dedup();
    // `len(topic_contributions(t))`: the filings of each still in force, read for all at once.
    let named: Vec<&str> = ids.iter().map(String::as_str).collect();
    let filed = reads::links_to(scope, reads::ABOUT_TOPIC, &named)?;
    let mut filed_under: HashMap<String, HashSet<String>> = HashMap::new();
    for link in reads::in_force(scope, filed)? {
        filed_under.entry(link.to).or_default().insert(link.from);
    }
    let asked: Vec<Id> = ids.iter().cloned().map(Id).collect();
    let reads = now_reads(scope, &asked)?;
    let mut rows = Vec::new();
    for id in ids {
        let Some(read) = reads.get(&Id(id.clone())) else {
            continue;
        };
        if read.python_says {
            return Err(python_says("a Topic version this cannot read"));
        }
        let body = py_body(&read.body_json)?;
        // `t["body"]["name"]` and `["about"]`, which raise where they are missing.
        if body.get("name").is_none() || body.get("about").is_none() {
            return Err(python_says("a Topic missing a field"));
        }
        let count = filed_under.get(&id).map_or(0, HashSet::len);
        rows.push(dict([
            ("id", Py::str(id)),
            ("name", Py::opt_str(body_text(&body, "name")?.as_deref())),
            ("about", Py::opt_str(body_text(&body, "about")?.as_deref())),
            ("turns", Py::int(count)),
        ]));
    }
    Ok(Py::List(rows))
}

const TURN: &str = "SELECT id, family, def_name, body, attributed_to, written_by, recorded_at, \
    link_relation FROM entry WHERE id = ?1 LIMIT 1";
/// [`TURN`] of many Turns at once, for a flow's Turns.
const TURNS_OF: &str = "SELECT id, family, def_name, body, attributed_to, written_by, recorded_at, \
    link_relation FROM entry WHERE id IN (SELECT value FROM json_each(?1))";
/// What a flow reads for all its Turns at once, beyond the shared readings: registered with the
/// door's EXPLAIN-plan guard.
pub const FLOW_STATEMENTS: [&str; 1] = [TURNS_OF];
const TURN_ACTS: &str = "SELECT id, act, at, actor, conversation, turn, execution, runtime, because, \
    caused_by, about, detail FROM operational WHERE turn = ?1 ORDER BY seq";
const TURN_LINKS_FROM: &str = "SELECT id, link_to, link_relation, attributed_to, recorded_at FROM entry \
    WHERE link_from = ?1 AND link_relation IS NOT NULL ORDER BY seq";
const TURN_LINKS_TO: &str = "SELECT id, link_from, link_relation, attributed_to, recorded_at FROM entry \
    WHERE link_to = ?1 AND link_relation IS NOT NULL ORDER BY seq";
/// The deliveries whose material names `?2`, by the reference index every writer keeps; the unary
/// `+` leaves the id list, not the whole delivery stream, driving the read.
const TURN_DELIVERIES: &str = "SELECT id, execution, conversation, participant, runtime, mechanism, \
    at, material, behavioural_sources, operation_ok FROM delivery WHERE id IN (SELECT src FROM \
    ref_index WHERE target = ?2 AND kind = 'material') AND material LIKE ?1 ORDER BY +seq";
/// For an id the reference index never holds (not one of the record's own): Python's own read.
const TURN_DELIVERIES_UNINDEXED: &str = "SELECT id, execution, conversation, participant, runtime, \
    mechanism, at, material, behavioural_sources, operation_ok FROM delivery WHERE material LIKE ?1 \
    ORDER BY seq";
/// A Turn's reads of what was delivered, registered with the door's EXPLAIN-plan guard.
pub const DELIVERY_STATEMENTS: [&str; 1] = [TURN_DELIVERIES];
const CONVERSATION_TURNS: &str = "SELECT DISTINCT e.id, e.recorded_at, e.seq FROM entry l JOIN entry e \
    ON e.id = l.link_from WHERE l.link_relation = 'in-conversation' AND l.link_to = ?1 \
    AND e.family = 'entry' AND e.def_name = 'contribution' AND e.link_relation IS NULL \
    ORDER BY e.recorded_at, e.seq";

#[derive(Clone, Debug)]
pub struct TurnViewArgs {
    pub turn: String,
    pub overlay: Overlay,
}

/// `window` is where a Turn's artifacts are looked for; without one, a Turn that names any
/// forwards.
#[derive(Clone, Copy, Default)]
pub struct TurnView<'w> {
    pub window: Option<&'w Window>,
}

#[derive(Clone)]
struct TurnEntry {
    by: Option<String>,
    written_by: Option<String>,
    at: f64,
    body: String,
}

impl ReadOp for TurnView<'_> {
    type Args = TurnViewArgs;
    type Row = ViewRow;
    const NAME: &'static str = "turn-view";
    const BUDGET: Budget = Budget {
        statements: MOST_TURN_STATEMENTS,
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let shown = Shown {
            conversation: None,
            detail: true,
            window: self.window,
            flow: None,
        };
        let row = turn_view(scope, &request.args.turn, &request.args.overlay, shown)?;
        Ok(ReadAnswer {
            rows: vec![ViewRow(row)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// A row of [`TURN`] or [`TURNS_OF`], if it is a Turn's.
fn turn_row(row: &dyn Row) -> Result<Option<TurnEntry>, RecordError> {
    let family = reads::text(row, 1)?.unwrap_or_default();
    let kind = reads::text(row, 2)?;
    let is_link = !matches!(row.value(7)?, Value::Null);
    if family != "entry" || kind.as_deref() != Some("contribution") || is_link {
        return Ok(None);
    }
    let at = match row.value(6)? {
        Value::Real(v) => v,
        Value::Integer(v) => v as f64,
        _ => 0.0,
    };
    Ok(Some(TurnEntry {
        by: reads::text(row, 4)?,
        written_by: reads::text(row, 5)?,
        at,
        body: reads::text(row, 3)?.unwrap_or_default(),
    }))
}

/// The record's row, for a Turn. No row is [`OpError::NotFound`], Python's `IndexError`. A row that
/// is not a Turn gets `KeyError` or something further on from Python, which is Python's to word.
fn turn_entry(scope: &mut dyn ReadScope, id: &str) -> Result<TurnEntry, OpError> {
    let mut got = None;
    let mut held = false;
    scope.query(TURN, &[Param::Text(id)], &mut |row| {
        held = true;
        got = turn_row(row)?;
        Ok(Flow::Stop)
    })?;
    if !held {
        return Err(OpError::NotFound {
            what: id.to_owned(),
        });
    }
    got.ok_or_else(|| python_says("an entry that is not a Turn"))
}

/// A Turn's links from it, as `_turn_view` reads them: its home, its filings in order across both
/// relations, and the Turn it answers.
fn read_links(
    scope: &mut dyn ReadScope,
    turn: &str,
    home: &mut Option<String>,
    filings: &mut Vec<turn_parts::Filing>,
    answering: &mut Option<String>,
) -> Result<(), OpError> {
    scope.query(TURN_LINKS_FROM, &[Param::Text(turn)], &mut |row| {
        match reads::text(row, 2)?.as_deref() {
            Some("in-conversation") if home.is_none() => *home = reads::text(row, 1)?,
            Some(relation @ ("about-topic" | "linked-into")) => {
                filings.push(turn_parts::Filing {
                    link: reads::text(row, 0)?.unwrap_or_default(),
                    relation: relation.to_owned(),
                    to: reads::text(row, 1)?.unwrap_or_default(),
                    by: reads::text(row, 3)?,
                    at: reads::as_f64(&reads::number(row, 4)?),
                });
            }
            Some("replies-to") if answering.is_none() => *answering = reads::text(row, 1)?,
            _ => {}
        }
        Ok(Flow::Continue)
    })?;
    Ok(())
}

/// Whether anything supersedes this entry or it supersedes anything: edited, deleted, or itself a
/// later version, which `history_view` reads back to the root's whole line.
fn on_an_edited_line(scope: &mut dyn ReadScope, turn: &str) -> Result<bool, OpError> {
    let id = Id(turn.to_owned());
    let line = lines_of(scope, std::slice::from_ref(&id))?
        .remove(&id)
        .ok_or_else(|| OpError::NotFound {
            what: turn.to_owned(),
        })?;
    Ok(line.root != turn || line.versions.len() != 1 || line.deletion.is_some())
}

fn acts(scope: &mut dyn ReadScope, turn: &str) -> Result<Vec<Act>, OpError> {
    let mut out = Vec::new();
    scope.query(TURN_ACTS, &[Param::Text(turn)], &mut |row| {
        out.push(Act::read(row, 0)?);
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

fn act_py(act: &Act) -> Result<Py, OpError> {
    Ok(dict([
        ("id", Py::str(&act.id)),
        ("at", Py::Float(act.at)),
        ("actor", Py::opt_str(act.actor.as_deref())),
        ("act", Py::opt_str(act.act.as_deref())),
        ("conversation", Py::opt_str(act.conversation.as_deref())),
        ("turn", Py::opt_str(act.turn.as_deref())),
        ("execution", Py::opt_str(act.execution.as_deref())),
        ("runtime", Py::opt_str(act.runtime.as_deref())),
        ("because", Py::opt_str(act.because.as_deref())),
        ("caused_by", Py::opt_str(act.caused_by.as_deref())),
        ("about", py_body(act.about()?.text())?),
        ("detail", py_body(act.detail()?.text())?),
    ]))
}

/// `next(a["detail"]["chose"] for a in acts if a["act"] == "turn-said" and detail.get("chose"))`.
pub(crate) fn chose_of(ops: &[Act]) -> Result<Py, OpError> {
    for act in ops.iter().filter(|act| act.is("turn-said")) {
        let detail = act.detail_object()?;
        if detail.is_truthy("chose")? {
            return py_body(detail.get_or_null("chose").text());
        }
    }
    Ok(Py::None)
}

fn number_in(scope: &mut dyn ReadScope, turn: &str) -> Result<Option<i64>, OpError> {
    let homes = reads::homes_of(scope, &[turn])?;
    Ok(reads::numbers_of(scope, &homes)?.get(turn).copied())
}

fn aliases_for_states(
    scope: &mut dyn ReadScope,
    states: &[ExpectationState],
    also: &[String],
) -> Result<HashMap<String, String>, OpError> {
    let mut ids = also.to_vec();
    for state in states {
        if let Some(id) = &state.expected_of {
            ids.push(id.clone());
        }
        if let Some(id) = &state.recorded_by {
            ids.push(id.clone());
        }
        if let Some(w) = &state.withdrawn
            && let Some(id) = &w.by
        {
            ids.push(id.clone());
        }
        if let Some(l) = &state.lapsed
            && let Some(id) = &l.by
        {
            ids.push(id.clone());
        }
    }
    ids.sort();
    ids.dedup();
    aliases(scope, &ids)
}

/// `_answering_reply`. The newest reply by whoever carries it, as it now reads.
fn answered_by(scope: &mut dyn ReadScope, state: &ExpectationState) -> Result<Py, OpError> {
    let mut ids = Vec::with_capacity(state.replies_from_expected.len());
    for id in &state.replies_from_expected {
        ids.push(
            id.string()?
                .ok_or_else(|| python_says("an answering reply that isn't an id"))?,
        );
    }
    let asked: Vec<&str> = ids.iter().map(String::as_str).collect();
    let heads = reads::heads(scope, &asked)?;
    // `max` keeps the first of equal times.
    let mut newest: Option<(&str, &reads::Head)> = None;
    for id in &asked {
        if let Some(head) = heads.get(*id)
            && newest.is_none_or(|(_, held)| {
                reads::as_f64(&head.recorded_at) > reads::as_f64(&held.recorded_at)
            })
        {
            newest = Some((id, head));
        }
    }
    let Some((reply, head)) = newest else {
        return Ok(Py::None);
    };
    let id = Id(reply.to_owned());
    let reading = now_reads(scope, std::slice::from_ref(&id))?
        .remove(&id)
        .ok_or_else(|| python_says("an answering reply this cannot read"))?;
    if reading.python_says {
        return Err(python_says("an answering reply this cannot read"));
    }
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
    let number = number_in(scope, reply)?;
    let ops = acts(scope, reply)?;
    let withdrew = match &state.withdrawn {
        Some(w) => w.reply.string()?.as_deref() == Some(reply),
        None => false,
    };
    Ok(dict([
        ("turn", Py::str(reply)),
        ("number", number.map_or(Py::None, Py::int)),
        ("said", Py::str(python::strip(&joined))),
        ("author", Py::opt_str(head.attributed_to.as_deref())),
        ("chose", chose_of(&ops)?),
        ("withdrawn", Py::Bool(withdrew)),
    ]))
}

/// The post an ask is shown on, for `continues_work`: `entry["id"]` and `entry["attributed_to"]`.
#[derive(Clone, Copy)]
struct AskedOn<'a> {
    turn: &'a str,
    author: Option<&'a str>,
}

fn continues_work(
    scope: &mut dyn ReadScope,
    state: &ExpectationState,
    entry: Option<AskedOn<'_>>,
) -> Result<bool, OpError> {
    let (Some(entry), Some(requester)) = (entry, state.expected_of.as_deref()) else {
        return Ok(false);
    };
    if entry.author == Some(requester) {
        return Ok(false);
    }
    crate::continuation::continues_work(scope, entry.turn, requester, entry.author)
}

fn expectation_py(
    scope: &mut dyn ReadScope,
    state: &ExpectationState,
    overlay: &Overlay,
    names: &HashMap<String, String>,
    entry: Option<AskedOn<'_>>,
) -> Result<Py, OpError> {
    let mut unresolved = None;
    let sql = "SELECT because FROM operational WHERE caused_by = ?1 AND +act = 'assignment-unresolved' ORDER BY seq";
    scope.query(sql, &[Param::Text(&state.expectation)], &mut |row| {
        unresolved = reads::text(row, 0)?;
        Ok(Flow::Stop)
    })?;
    let answered = answered_by(scope, state)?;
    let continues = continues_work(scope, state, entry)?;
    expectation_py_from(
        scope, state, overlay, names, unresolved, answered, continues,
    )
}

/// `_expectation_view`, given what it reads beyond the state: `unresolved_because`, `answered_by`
/// and `continues_work`. Its only statement-free scope use is the overlay's read token.
pub(crate) fn expectation_py_from(
    scope: &mut dyn ReadScope,
    state: &ExpectationState,
    overlay: &Overlay,
    names: &HashMap<String, String>,
    unresolved: Option<String>,
    answered: Py,
    continues: bool,
) -> Result<Py, OpError> {
    let alias =
        |id: Option<&String>| id.map(|id| names.get(id).cloned().unwrap_or_else(|| id.clone()));
    let mut out = dict([
        ("id", Py::str(&state.expectation)),
        ("expects", py_body(state.expects.text())?),
        ("of", Py::opt_str(state.expected_of.as_deref())),
        (
            "of_alias",
            Py::opt_str(alias(state.expected_of.as_ref()).as_deref()),
        ),
        ("by", Py::opt_str(state.recorded_by.as_deref())),
        (
            "by_alias",
            Py::opt_str(alias(state.recorded_by.as_ref()).as_deref()),
        ),
        ("because", Py::opt_str(state.because.as_deref())),
        ("options", py_body(state.options.text())?),
        (
            "material",
            Py::List(
                state
                    .material
                    .iter()
                    .map(|v| py_body(v.text()))
                    .collect::<Result<_, _>>()?,
            ),
        ),
        ("response_present", Py::Bool(state.response_present)),
        (
            "live_execution",
            Py::Bool(execution_bool(overlay, state, scope)?),
        ),
        ("unassigned", Py::Bool(state.unassigned)),
        ("unresolved_because", Py::opt_str(unresolved.as_deref())),
        (
            "satisfied_by",
            Py::List(state.satisfied_by.iter().map(Py::str).collect()),
        ),
        (
            "withdrawn",
            match &state.withdrawn {
                None => Py::None,
                Some(w) => {
                    let mut v = serde_py(w)?;
                    v.set("by_alias", Py::opt_str(alias(w.by.as_ref()).as_deref()));
                    v
                }
            },
        ),
        (
            "lapsed",
            match &state.lapsed {
                None => Py::None,
                Some(l) => {
                    let mut v = serde_py(l)?;
                    v.set("by_alias", Py::opt_str(alias(l.by.as_ref()).as_deref()));
                    v
                }
            },
        ),
        ("answered_by", answered),
        ("delegations", serde_py(&state.delegations)?),
        ("failures", serde_py(&state.failures)?),
        (
            "requires",
            Py::List(
                state
                    .requires
                    .iter()
                    .map(|v| py_body(v.text()))
                    .collect::<Result<_, _>>()?,
            ),
        ),
        ("stopped_work", Py::None),
        ("continues_work", Py::Bool(continues)),
    ]);
    if let Some(form) = &state.form {
        out.set("form", py_body(form.text())?);
        out.set("index", py_body(state.index.as_ref().unwrap().text())?);
        out.set(
            "question",
            py_body(state.question.as_ref().unwrap().text())?,
        );
        out.set("answer", serde_py(&state.answer)?);
    }
    // Where `_expectation_view` puts them: right after `options`, as `presentation`,
    // `presentation_status`, `unheld`.
    if let Some(fields) = &state.presentation_fields
        && let (Py::Dict(added), Py::Dict(items)) = (serde_py(fields)?, &mut out)
    {
        let at = items
            .iter()
            .position(|(key, _)| key == "options")
            .map_or(items.len(), |at| at + 1);
        items.splice(at..at, added);
    }
    Ok(out)
}

fn serde_py<T: serde::Serialize>(value: &T) -> Result<Py, OpError> {
    py_body(&serde_json::to_string(value).map_err(|_| python_says("a value this cannot encode"))?)
}

/// `decision_form`'s answer, which has no `cursor`: that is `history set=<form>`'s, for the worker.
fn forms_py(forms: &[Form]) -> Result<Py, OpError> {
    let mut out = Vec::with_capacity(forms.len());
    for form in forms {
        let mut row = serde_py(form)?;
        if let Py::Dict(items) = &mut row {
            items.retain(|(key, _)| key != "cursor");
        }
        out.push(row);
    }
    Ok(Py::List(out))
}

/// How a Turn is shown: where, and whether with `_turn_detail`'s versions, filings and inspector
/// (the thread read shows none of them).
#[derive(Clone, Copy)]
struct Shown<'a> {
    conversation: Option<&'a str>,
    detail: bool,
    window: Option<&'a Window>,
    /// What was read for many Turns at once, this one among them.
    flow: Option<&'a Flowing>,
}

/// What `_turn_view` reads of each Turn that is read once for a whole flow: a thread's, or a
/// batch's. A number ranks the whole Conversation and the secondary read's statements don't
/// follow the number of Turns, so asking per Turn cost a page its whole time.
pub(crate) struct Flowing {
    /// The Conversation `numbers` ranks whole.
    home: String,
    numbers: HashMap<String, i64>,
    /// The Turns whose acts were read, and the acts of those that have any.
    read: HashSet<String>,
    acts: HashMap<String, Vec<Act>>,
    /// Each shown Turn's line of versions.
    lines: HashMap<Id, mentis_rules::Line>,
    /// The authors whose aliases were asked, and those that have one.
    named: HashSet<String>,
    names: HashMap<String, String>,
    addressees: HashMap<String, Py>,
    expectations: HashMap<String, Py>,
    work: HashMap<String, Py>,
    /// The rest of what `_turn_view` reads of each, read for all of them at once.
    each: Each,
}

/// What `_turn_view` reads of each Turn one at a time, read for a flow's Turns together: a fixed
/// number of statements however many Turns are shown. A Turn this didn't read, or read in a shape
/// whose answer the Turn's own read words (a refusal), is read alone as before, so nothing here
/// changes an answer: it only answers ahead.
#[derive(Default)]
struct Each {
    /// Rows that are Turns'.
    entries: HashMap<String, TurnEntry>,
    /// What each Turn's links from and to it say, for every Turn of the flow.
    links: HashMap<String, TurnLinks>,
    /// How each edited or deleted line reads now.
    readings: HashMap<Id, Reading>,
    /// What each run returned, for the Turns whose lines aren't deleted.
    returned: HashMap<String, Vec<String>>,
    /// What the returns and the parts name, read ahead of `describe`.
    described: objects::Described,
    /// The parts' anchors, viewed.
    anchor_views: HashMap<String, crate::annotations::AnchorKeys>,
    /// The anchors on each anchored Turn.
    anchors: HashMap<String, Py>,
    /// What the findings among them were discovered under.
    discovered: turn_parts::DiscoveredReads,
    /// Every form the Turns' acts name, by its id; `None` where they weren't read together.
    forms: Option<HashMap<String, Form>>,
    /// The filings' standing and their Topics' homes.
    filed: turn_parts::FiledReads,
}

/// A Turn's links, as `TURN_LINKS_FROM` and `TURN_LINKS_TO` give them to `_turn_view` (without the
/// interleaving of filings across relations, which only `_turn_detail` shows).
#[derive(Default)]
struct TurnLinks {
    home: Option<String>,
    filings: Vec<turn_parts::Filing>,
    answering: Option<String>,
    replies: Vec<String>,
    anchored: bool,
}

impl Each {
    fn read(
        scope: &mut dyn ReadScope,
        shown: &[String],
        lines: &HashMap<Id, mentis_rules::Line>,
        acts: &HashMap<String, Vec<Act>>,
    ) -> Result<Each, OpError> {
        let mut each = Each::default();
        if shown.is_empty() {
            return Ok(each);
        }
        let named: Vec<&str> = shown.iter().map(String::as_str).collect();
        let list = id_list(named.iter().copied());
        scope.query(TURNS_OF, &[Param::Text(&list)], &mut |row| {
            if let Some(entry) = turn_row(row)? {
                each.entries
                    .insert(reads::text(row, 0)?.unwrap_or_default(), entry);
            }
            Ok(Flow::Continue)
        })?;
        for turn in shown {
            each.links.insert(turn.clone(), TurnLinks::default());
        }
        for link in reads::links_from(scope, reads::IN_CONVERSATION, &named)? {
            let links = each.links.entry(link.from).or_default();
            links.home.get_or_insert(link.to);
        }
        for link in reads::links_from(scope, reads::REPLIES_TO, &named)? {
            let links = each.links.entry(link.from).or_default();
            links.answering.get_or_insert(link.to);
        }
        for relation in [reads::ABOUT_TOPIC, reads::LINKED_INTO] {
            for link in reads::links_from(scope, relation, &named)? {
                each.links
                    .entry(link.from.clone())
                    .or_default()
                    .filings
                    .push(turn_parts::Filing {
                        link: link.id,
                        relation: relation.to_owned(),
                        to: link.to,
                        by: link.attributed_to,
                        at: reads::as_f64(&link.recorded_at),
                    });
            }
        }
        for link in reads::links_to(scope, reads::REPLIES_TO, &named)? {
            each.links
                .entry(link.to)
                .or_default()
                .replies
                .push(link.from);
        }
        for link in reads::links_to(scope, "anchors-in", &named)? {
            each.links.entry(link.to).or_default().anchored = true;
        }
        // `filed`'s two reads, for every filing.
        let filings: Vec<&turn_parts::Filing> = each
            .links
            .values()
            .flat_map(|links| &links.filings)
            .collect();
        each.filed = ahead(turn_parts::FiledReads::read(scope, &filings))?;

        // Edited or deleted lines read as they now read.
        let changed: Vec<Id> = shown
            .iter()
            .map(|turn| Id(turn.clone()))
            .filter(|id| {
                lines
                    .get(id)
                    .is_some_and(|line| line.versions.len() > 1 || line.deletion.is_some())
            })
            .collect();
        if !changed.is_empty() {
            each.readings = now_reads(scope, &changed)?;
        }
        // What runs returned, where nothing was deleted; and what the current parts name.
        let kept: Vec<&str> = named
            .iter()
            .copied()
            .filter(|turn| {
                lines
                    .get(&Id((*turn).to_owned()))
                    .is_some_and(|line| line.deletion.is_none())
            })
            .collect();
        each.returned = ahead(objects::returned_of(scope, &kept))?;
        let mut refs: Vec<String> = each.returned.values().flatten().cloned().collect();
        let mut anchor_refs: Vec<String> = Vec::new();
        for turn in shown {
            let id = Id(turn.clone());
            let body = match each.readings.get(&id) {
                Some(reading) => Some(reading.body_json.as_str()),
                None => each.entries.get(turn).map(|entry| entry.body.as_str()),
            };
            let Some(Py::List(parts)) = body.and_then(loads).and_then(|b| b.get("parts").cloned())
            else {
                continue;
            };
            for part in &parts {
                if part.get("type").and_then(Py::as_str) == Some("anchor") {
                    if let Some(named) = part.get("ref").and_then(Py::as_str) {
                        anchor_refs.push(named.to_owned());
                    }
                } else if let Some(named) = turn_parts::artifact_ref(part) {
                    refs.push(named.to_owned());
                }
            }
        }
        refs.sort();
        refs.dedup();
        if !refs.is_empty() {
            each.described = ahead(objects::read_described(scope, &refs))?;
        }
        anchor_refs.sort();
        anchor_refs.dedup();
        let asked: Vec<&str> = anchor_refs.iter().map(String::as_str).collect();
        each.anchor_views = ahead(crate::annotations::anchor_views(scope, &asked))?;
        let anchored: Vec<&str> = named
            .iter()
            .copied()
            .filter(|turn| each.links.get(*turn).is_some_and(|links| links.anchored))
            .collect();
        if !anchored.is_empty() {
            let (rows, _) = ahead(crate::annotations::anchor_rows(scope, &anchored))?;
            each.anchors = rows.into_iter().collect();
        }
        // The forms and findings their acts name: the acts are every Turn's, in order.
        let held: Vec<&[Act]> = shown
            .iter()
            .map(|turn| acts.get(turn).map_or(&[][..], Vec::as_slice))
            .collect();
        each.discovered = ahead(turn_parts::DiscoveredReads::read(
            scope,
            held.iter().copied(),
        ))?;
        let named = once(held.iter().flat_map(|acts| forms::named_by(acts)));
        each.forms = match forms::forms(scope, &named) {
            Ok(read) => Some(
                read.into_iter()
                    .map(|form| (form.form.clone(), form))
                    .collect(),
            ),
            Err(OpError::NotOwned { .. }) => None,
            Err(other) => return Err(other),
        };
        Ok(each)
    }
}

/// [`Flowing`] for `shown`, whose numbers are in `numbers`: every Turn of `home`, ranked.
pub(crate) fn flowing(
    scope: &mut dyn ReadScope,
    home: &str,
    shown: &[String],
    numbers: HashMap<String, i64>,
    overlay: &Overlay,
) -> Result<Flowing, OpError> {
    let mut pending = secondary::Pending::default();
    let turns = secondary::read_turns(scope, shown, &mut pending)?;
    let acts = secondary::turn_acts_held(scope, shown)?;
    if let Some((_, why)) = pending.0.first() {
        return Err(python_says(why));
    }
    let addressees = secondary::addressees(scope, shown, &turns, &acts, &mut pending)?;
    let expectations = secondary::expectations(
        scope,
        shown,
        &turns,
        &acts,
        overlay,
        Some(&numbers),
        &mut pending,
    )?;
    if let Some((_, why)) = pending.0.first() {
        return Err(python_says(why));
    }
    let named: Vec<&str> = shown.iter().map(String::as_str).collect();
    // Each as `_turn_view` asks it, alone.
    let work = if named.is_empty() {
        HashMap::new()
    } else {
        classify::classify_each(scope, &named)?
    };
    let lines = lines_of(scope, &shown.iter().cloned().map(Id).collect::<Vec<_>>())?;
    let each = Each::read(scope, shown, &lines, &acts)?;
    // Each author, and whoever deleted a deleted Turn.
    let named: HashSet<String> = turns
        .values()
        .filter_map(|turn| turn.author.clone())
        .chain(
            each.readings
                .values()
                .filter_map(|reading| reading.deleted.as_ref())
                .filter_map(|deleted| deleted.by.as_ref().map(|by| by.0.clone())),
        )
        .collect();
    let names = if named.is_empty() {
        HashMap::new()
    } else {
        aliases(scope, &named.iter().cloned().collect::<Vec<_>>())?
    };
    Ok(Flowing {
        lines,
        named,
        names,
        home: home.to_owned(),
        numbers,
        read: shown.iter().cloned().collect(),
        acts,
        addressees,
        expectations,
        work,
        each,
    })
}

/// What a read ahead answers, or nothing where its answer is a refusal: the Turn whose own read
/// meets that refusal says it, in its own words, when it is read alone.
fn ahead<T: Default>(read: Result<T, OpError>) -> Result<T, OpError> {
    match read {
        Err(OpError::NotOwned { .. }) => Ok(T::default()),
        other => other,
    }
}

/// `_turn_view` of a Turn as the Conversation's own flow shows it.
pub(crate) fn turn_in_flow(
    scope: &mut dyn ReadScope,
    turn: &str,
    overlay: &Overlay,
    window: Option<&Window>,
    flow: &Flowing,
) -> Result<Py, OpError> {
    let shown = Shown {
        conversation: None,
        detail: false,
        window,
        flow: Some(flow),
    };
    turn_view(scope, turn, overlay, shown)
}

/// `_turn_view` of a Turn as another Conversation shows it (a linked Turn).
pub(crate) fn turn_shown_in(
    scope: &mut dyn ReadScope,
    turn: &str,
    overlay: &Overlay,
    conversation: &str,
    window: Option<&Window>,
    flow: Option<&Flowing>,
) -> Result<Py, OpError> {
    let shown = Shown {
        conversation: Some(conversation),
        detail: false,
        window,
        flow,
    };
    turn_view(scope, turn, overlay, shown)
}

/// `_turn_view` of the Turn as it now reads (`presented`), and with `detail` what `_turn_detail`
/// adds.
fn turn_view(
    scope: &mut dyn ReadScope,
    turn: &str,
    overlay: &Overlay,
    shown: Shown<'_>,
) -> Result<Py, OpError> {
    // What the flow read of this Turn with the others: what it holds is the same read's answer.
    let each = shown
        .flow
        .filter(|flow| flow.read.contains(turn))
        .map(|flow| &flow.each);
    let entry = match each.and_then(|each| each.entries.get(turn)) {
        Some(entry) => entry.clone(),
        None => turn_entry(scope, turn)?,
    };
    let id = Id(turn.to_owned());
    let held = shown.flow.and_then(|flow| flow.lines.get(&id)).cloned();
    let line = match held {
        Some(line) => line,
        None => lines_of(scope, std::slice::from_ref(&id))?
            .remove(&id)
            .ok_or_else(|| OpError::NotFound {
                what: turn.to_owned(),
            })?,
    };
    if line.root != turn {
        return Err(python_says("a later version asked by its own id"));
    }
    let stored = crate::erased_shape(Some("contribution"), &entry.body, py_body(&entry.body)?);
    // `addressees_of` reads the Turn's own list, whatever it says now; `["addressed_to"]` raises
    // where it is missing.
    let Some(Py::List(addressed_to)) = stored.get("addressed_to") else {
        return Err(python_says("a Turn without a list of addressees"));
    };
    let mut addressed = Vec::with_capacity(addressed_to.len());
    for who in addressed_to {
        addressed.push(
            who.as_str()
                .ok_or_else(|| python_says("an addressee that isn't an id"))?
                .to_owned(),
        );
    }
    // Edited or deleted: what it now says, and the two facts beside it.
    let mut revision = None;
    let mut deleted = None;
    let mut current = stored.clone();
    if line.versions.len() > 1 || line.deletion.is_some() {
        let ahead = each.and_then(|each| each.readings.get(&id)).cloned();
        let reading = match ahead {
            Some(reading) => Some(reading),
            None => now_reads(scope, std::slice::from_ref(&id))?.remove(&id),
        };
        let reading = reading
            .filter(|reading| !reading.python_says)
            .ok_or_else(|| python_says("a Turn's line this can't read"))?;
        current = crate::erased_shape(
            Some("contribution"),
            &reading.body_json,
            py_body(&reading.body_json)?,
        );
        revision = reading.revision;
        deleted = reading.deleted;
    }
    let Some(Py::List(said)) = current.get("parts") else {
        return Err(python_says("a Turn without a list of parts"));
    };

    let mut home = None;
    let mut filings = Vec::new();
    let mut answering = None;
    let mut replies = Vec::new();
    let mut anchored = false;
    // The flow's links keep each relation's order but not the interleaving of filings across
    // relations, which only `_turn_detail`'s `filings` shows.
    let links_ahead = each
        .filter(|_| !shown.detail)
        .and_then(|each| each.links.get(turn));
    if let Some(links) = links_ahead {
        home = links.home.clone();
        filings = links.filings.clone();
        answering = links.answering.clone();
        replies = links.replies.clone();
        anchored = links.anchored;
    } else {
        read_links(scope, turn, &mut home, &mut filings, &mut answering)?;
        scope.query(TURN_LINKS_TO, &[Param::Text(turn)], &mut |row| {
            match reads::text(row, 2)?.as_deref() {
                Some("replies-to") => replies.push(reads::text(row, 1)?.unwrap_or_default()),
                Some("anchors-in") => anchored = true,
                _ => {}
            }
            Ok(Flow::Continue)
        })?;
    }
    let Some(home) = home else {
        return Err(python_says("a Turn in no Conversation"));
    };
    let showing = shown.conversation.unwrap_or(&home);

    // The flow read every shown Turn's acts at once, in the same statement's order.
    let ops: std::borrow::Cow<'_, [Act]> = match shown.flow {
        Some(flow) if flow.read.contains(turn) => {
            std::borrow::Cow::Borrowed(flow.acts.get(turn).map_or(&[][..], Vec::as_slice))
        }
        _ => std::borrow::Cow::Owned(acts(scope, turn)?),
    };
    let ids = [turn.to_owned()];
    // `addressees` and `expectations` are the secondary read's, which answers these two fields of
    // `_turn_view` for many Turns; what it would leave pending forwards this whole read.
    let (addressees, expectations) = match shown.flow {
        Some(flow) => (
            flow.addressees.get(turn).cloned(),
            flow.expectations.get(turn).cloned(),
        ),
        None => {
            let turns = HashMap::from([(
                turn.to_owned(),
                secondary::Turn {
                    author: entry.by.clone(),
                    addressed_to: addressed,
                },
            )]);
            let by_turn = HashMap::from([(turn.to_owned(), ops.to_vec())]);
            let mut pending = secondary::Pending::default();
            let mut addressees =
                secondary::addressees(scope, &ids, &turns, &by_turn, &mut pending)?;
            let mut expectations = secondary::expectations(
                scope,
                &ids,
                &turns,
                &by_turn,
                overlay,
                None,
                &mut pending,
            )?;
            if let Some((_, why)) = pending.0.first() {
                return Err(python_says(why));
            }
            (addressees.remove(turn), expectations.remove(turn))
        }
    };
    // The flow's acts are every act on the Turn, in order: the forms they name need no statement.
    let forms = match each {
        // `forms` answers each id on its own: those it read for all the Turns are this Turn's.
        Some(Each {
            forms: Some(read), ..
        }) => forms::named_by(&ops)
            .iter()
            .filter_map(|id| read.get(id).cloned())
            .collect(),
        Some(_) => forms::on_turn_acts(scope, &ops)?,
        None => forms::on_turn(scope, turn)?,
    };

    // A DELETED TURN SHOWS NOTHING AS CURRENTLY USABLE, what its run returned included.
    let mut returned = Vec::new();
    if deleted.is_none() {
        let refs = match each.and_then(|each| each.returned.get(turn)) {
            Some(refs) => refs.clone(),
            None => objects::returned_of(scope, &[turn])?
                .remove(turn)
                .unwrap_or_default(),
        };
        if !refs.is_empty() {
            let Some(window) = shown.window else {
                return Err(python_says("a returned artifact, with no Brain to look in"));
            };
            let ahead = each
                .map(|each| &each.described)
                .filter(|described| refs.iter().all(|r| described.covers(r)));
            let described = match ahead {
                Some(ahead) => {
                    objects::describe_artifacts_read(window, ahead, &refs, objects::Verify::Cached)?
                        .into_iter()
                        .map(|(reference, detail)| (reference, detail.about))
                        .collect()
                }
                None => objects::described_cached(window, scope, &refs)?,
            };
            for named in &refs {
                returned.push(
                    described
                        .get(named)
                        .cloned()
                        .ok_or_else(|| python_says("a returned artifact this can't describe"))?,
                );
            }
        }
    }
    let recovered = turn_parts::recovered(scope, &ops)?;
    let discovered = turn_parts::discovered_under(
        scope,
        &ops,
        shown.flow.map(|flow| (flow.home.as_str(), &flow.numbers)),
        each.map(|each| &each.discovered),
    )?;
    let filed = turn_parts::filed(
        scope,
        &filings,
        showing,
        shown.detail,
        each.map(|each| &each.filed),
    )?;
    let mut anchors = Vec::new();
    if anchored {
        let rows = match each.and_then(|each| each.anchors.get(turn)) {
            Some(rows) => Some(rows.clone()),
            None => crate::annotations::anchor_rows(scope, &[turn])?
                .0
                .into_iter()
                .next()
                .map(|(_, rows)| rows),
        };
        let Some(Py::List(rows)) = rows else {
            return Err(python_says("anchors on a Turn this can't list"));
        };
        // `anchors_on` shows everything but each anchor's reaction history.
        for mut row in rows {
            if let Py::Dict(items) = &mut row {
                items.retain(|(key, _)| key != "history");
            }
            anchors.push(row);
        }
    }
    let parts = turn_parts::annotated_parts(
        scope,
        shown.window,
        said,
        each.map(|each| turn_parts::PartsAhead {
            anchor_views: &each.anchor_views,
            described: &each.described,
        }),
    )?;

    let mut who: Vec<String> = entry.by.iter().cloned().collect();
    who.extend(
        deleted
            .as_ref()
            .and_then(|d| d.by.as_ref().map(|by| by.0.clone())),
    );
    // The flow named every shown Turn's author at once.
    let names = match shown.flow {
        Some(flow) if who.iter().all(|id| flow.named.contains(id)) => flow.names.clone(),
        _ => aliases(scope, &who)?,
    };
    let alias = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_owned());
    let author_alias = entry.by.as_deref().map(alias);
    let number = match shown.flow.and_then(|flow| flow.numbers.get(turn)) {
        Some(number) => Some(*number),
        None => number_in(scope, turn)?,
    };
    let ran = ops.iter().rfind(|a| {
        a.execution.as_deref().is_some_and(|run| !run.is_empty())
            && !a.is("execution-started")
            && a.conversation.as_deref() == Some(showing)
    });
    let agent_work = match shown.flow {
        Some(flow) => flow.work.get(turn).cloned(),
        None => classify::classify(scope, &[turn])?.remove(turn),
    }
    .unwrap_or(Py::None);
    let revision = revision.map_or(Py::None, |revision| {
        dict([
            ("versions", Py::int(revision.versions)),
            ("current", Py::str(&revision.current.0)),
            ("edited_at", Py::Float(revision.edited_at)),
            (
                "edited_by",
                Py::opt_str(revision.edited_by.as_ref().map(|by| by.0.as_str())),
            ),
        ])
    });
    let deleted = deleted.map_or(Py::None, |deleted| {
        let by = deleted.by.as_ref().map(|by| by.0.as_str());
        dict([
            ("record", Py::str(&deleted.record.0)),
            ("at", Py::Float(deleted.at)),
            ("by", Py::opt_str(by)),
            ("because", Py::opt_str(deleted.because.as_deref())),
            ("by_alias", by.map_or(Py::None, |by| Py::str(alias(by)))),
        ])
    });
    let mut out = dict([
        ("id", Py::str(turn)),
        ("number", number.map_or(Py::None, Py::int)),
        ("parts", Py::List(parts)),
        ("anchors", Py::List(anchors)),
        ("returned_with", Py::List(returned)),
        ("recovered", recovered),
        (
            "execution",
            Py::opt_str(ran.and_then(|a| a.execution.as_deref())),
        ),
        (
            "runtime",
            Py::opt_str(ran.and_then(|a| a.runtime.as_deref())),
        ),
        ("author", Py::opt_str(entry.by.as_deref())),
        ("author_alias", Py::opt_str(author_alias.as_deref())),
        ("written_by", Py::opt_str(entry.written_by.as_deref())),
        ("at", Py::Float(entry.at)),
        ("addressees", addressees.unwrap_or(Py::List(vec![]))),
        ("topics", Py::List(filed.topics)),
        ("linked_into", Py::List(filed.linked_into)),
        ("answering", Py::opt_str(answering.as_deref())),
        (
            "replies",
            Py::List(replies.into_iter().map(Py::str).collect()),
        ),
        ("chose", chose_of(&ops)?),
        ("expectations", expectations.unwrap_or(Py::List(vec![]))),
        ("decision_forms", forms_py(&forms)?),
        ("operational_acts", Py::int(ops.len())),
        ("discovered_under", discovered),
        ("agent_work", agent_work),
        ("revision", revision),
        ("deleted", deleted),
    ]);
    if !shown.detail {
        return Ok(out);
    }
    let mut versions = turn_parts::history(scope, turn, &line)?;
    if let Some(Py::List(rows)) = versions.get("versions").cloned() {
        let mut annotated = Vec::with_capacity(rows.len());
        for mut row in rows {
            let Some(Py::List(parts)) = row.get("parts").cloned() else {
                return Err(python_says("a version without a list of parts"));
            };
            let mut shown_parts = Vec::with_capacity(parts.len());
            for part in &parts {
                shown_parts.push(turn_parts::artifact_part(scope, shown.window, part, None)?);
            }
            row.set("parts", Py::List(shown_parts));
            annotated.push(row);
        }
        versions.set("versions", Py::List(annotated));
    }
    out.set("versions", versions);
    out.set("filings", Py::List(filed.filings));
    let operational: Vec<Py> = ops.iter().map(act_py).collect::<Result<_, _>>()?;
    let deliveries = deliveries(scope, turn)?;
    let standing = standing(scope, &ids)?
        .remove(turn)
        .ok_or_else(|| python_says("a Turn with no standing"))?;
    let incoming = Py::Dict(
        standing
            .incoming
            .into_iter()
            .map(|(k, v)| (k, Py::List(v.into_iter().map(|id| Py::str(id.0)).collect())))
            .collect(),
    );
    let root = turn_parts::thread_root_of(scope, turn, &home)?;
    out.set(
        "inspector",
        dict([
            ("kind", Py::str("contribution")),
            ("stands", Py::Bool(standing.stands)),
            ("incoming", incoming),
            ("operational", Py::List(operational)),
            ("deliveries", Py::List(deliveries)),
            ("conversation", Py::str(&home)),
            ("root", Py::str(root)),
            ("number", number.map_or(Py::None, Py::int)),
        ]),
    );
    Ok(out)
}

fn deliveries(scope: &mut dyn ReadScope, turn: &str) -> Result<Vec<Py>, OpError> {
    let mut out = Vec::new();
    let like = format!("%{turn}%");
    let (sql, params) = if crate::in_reference_index(turn) {
        (TURN_DELIVERIES, vec![Param::Text(&like), Param::Text(turn)])
    } else {
        (TURN_DELIVERIES_UNINDEXED, vec![Param::Text(&like)])
    };
    scope.query(sql, &params, &mut |row| {
        let material = reads::text(row, 7)?
            .and_then(|raw| loads(&raw))
            .ok_or_else(|| mentis_record::RecordError::Sqlite {
                detail: "delivery material is not JSON".into(),
            })?;
        let names_turn = material.as_list().is_some_and(|items| {
            items
                .iter()
                .any(|item| item.get("entry").and_then(Py::as_str) == Some(turn))
        });
        if !names_turn {
            return Ok(Flow::Continue);
        }
        let at = match row.value(6)? {
            Value::Real(v) => Py::Float(v),
            Value::Integer(v) => Py::int(v),
            _ => Py::None,
        };
        let sources = reads::text(row, 8)?
            .and_then(|raw| loads(&raw))
            .unwrap_or(Py::List(vec![]));
        let ok = row.value(9)?.integer().is_some_and(|v| v != 0);
        out.push(dict([
            ("id", Py::opt_str(reads::text(row, 0)?.as_deref())),
            ("execution", Py::opt_str(reads::text(row, 1)?.as_deref())),
            ("conversation", Py::opt_str(reads::text(row, 2)?.as_deref())),
            ("participant", Py::opt_str(reads::text(row, 3)?.as_deref())),
            ("runtime", Py::opt_str(reads::text(row, 4)?.as_deref())),
            ("mechanism", Py::opt_str(reads::text(row, 5)?.as_deref())),
            ("at", at),
            ("material", material),
            ("behavioural_sources", sources),
            ("operation_ok", Py::Bool(ok)),
        ]));
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

const INTAKE_LINKS: &str = "SELECT id, link_from, link_to, attributed_to, written_by, recorded_at \
    FROM entry WHERE def_name = 'carries-intake' AND link_relation = 'carries-intake' ORDER BY seq";
const UNRESOLVED: &str = "SELECT caused_by, actor FROM operational WHERE act = \
    'assignment-unresolved' ORDER BY at, seq";
const REPLIES_TO: &str = "SELECT e.attributed_to FROM entry l JOIN entry e ON e.id = l.link_from \
    WHERE l.link_relation = 'replies-to' AND l.link_to = ?1 ORDER BY l.seq";

#[derive(Clone, Debug)]
pub struct IntakeViewArgs {
    pub overlay: Overlay,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct IntakeView;

impl ReadOp for IntakeView {
    type Args = IntakeViewArgs;
    type Row = ViewRow;
    const NAME: &'static str = "intake-view";
    const BUDGET: Budget = Budget { statements: 20 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let mut links = Vec::new();
        scope.query(INTAKE_LINKS, &[], &mut |row| {
            let at = match row.value(5)? {
                Value::Real(v) => v,
                Value::Integer(v) => v as f64,
                _ => 0.0,
            };
            links.push((
                reads::text(row, 0)?.unwrap_or_default(),
                reads::text(row, 1)?.unwrap_or_default(),
                reads::text(row, 2)?.unwrap_or_default(),
                reads::text(row, 3)?,
                reads::text(row, 4)?,
                at,
            ));
            Ok(Flow::Continue)
        })?;
        let link_ids: Vec<String> = links.iter().map(|x| x.0.clone()).collect();
        let link_states = standing(scope, &link_ids)?;
        let persona_ids: Vec<String> = links.iter().map(|x| x.2.clone()).collect();
        let persona_states = standing(scope, &persona_ids)?;
        let people: Vec<String> = links.iter().map(|x| x.1.clone()).collect();
        let names = aliases(scope, &people)?;
        let persona_reads = now_reads(
            scope,
            &persona_ids.iter().cloned().map(Id).collect::<Vec<_>>(),
        )?;
        let mut rows = Vec::new();
        for (designation, participant, persona, by, written, at) in &links {
            let state = &link_states[designation];
            let pstate = &persona_states[persona];
            let pname = persona_reads
                .get(&Id(persona.clone()))
                .and_then(|r| loads(&r.body_json))
                .and_then(|b| body_text(&b, "name").ok().flatten());
            rows.push(dict([
                ("designation", Py::str(designation)),
                ("participant", Py::str(participant)),
                ("persona", Py::str(persona)),
                ("stands", Py::Bool(state.stands)),
                (
                    "established_by",
                    Py::List(state.established_by.iter().map(|x| Py::str(&x.0)).collect()),
                ),
                (
                    "superseded_by",
                    Py::List(state.superseded_by.iter().map(|x| Py::str(&x.0)).collect()),
                ),
                ("attributed_to", Py::opt_str(by.as_deref())),
                ("written_by", Py::opt_str(written.as_deref())),
                ("at", Py::Float(*at)),
                (
                    "alias",
                    Py::str(
                        names
                            .get(participant)
                            .cloned()
                            .unwrap_or_else(|| participant.clone()),
                    ),
                ),
                ("persona_name", Py::opt_str(pname.as_deref())),
                ("persona_stands", Py::Bool(pstate.stands)),
            ]));
        }
        let standing_rows: Vec<_> = links.iter().filter(|x| link_states[&x.0].stands).collect();
        let carrier = if standing_rows.is_empty() {
            dict([
                ("resolved", Py::Bool(false)),
                ("reason", Py::str("none in force")),
                (
                    "detail",
                    Py::str(if links.is_empty() {
                        "no Participant is designated to carry requests addressed to nobody in this Brain".into()
                    } else {
                        format!("{} designation(s) written, none standing", links.len())
                    }),
                ),
                ("candidates", Py::List(vec![])),
            ])
        } else if standing_rows.len() > 1 {
            dict([
                ("resolved", Py::Bool(false)),
                ("reason", Py::str("more than one in force")),
                (
                    "detail",
                    Py::str(
                        "several designations stand at once; which one applies is a decision only a person can make",
                    ),
                ),
                (
                    "candidates",
                    Py::List(standing_rows.iter().map(|x| Py::str(&x.0)).collect()),
                ),
            ])
        } else {
            let x = standing_rows[0];
            if !persona_states[&x.2].stands {
                dict([
                    ("resolved", Py::Bool(false)),
                    ("reason", Py::str("persona does not stand")),
                    (
                        "detail",
                        Py::str(
                            "the designated Persona is not established, or has been superseded, so the designation cannot be honoured as it was made",
                        ),
                    ),
                    ("candidates", Py::List(vec![Py::str(&x.0)])),
                ])
            } else {
                dict([
                    ("resolved", Py::Bool(true)),
                    ("designation", Py::str(&x.0)),
                    ("participant", Py::str(&x.1)),
                    ("persona", Py::str(&x.2)),
                    (
                        "alias",
                        Py::str(names.get(&x.1).cloned().unwrap_or_else(|| x.1.clone())),
                    ),
                ])
            }
        };
        let resumable = resumable(scope, &request.args.overlay)?;
        let answer = dict([
            ("carrier", carrier),
            ("designations", Py::List(rows)),
            ("requires", Py::List(vec![Py::str("call_mentis_tools")])),
            (
                "resumable",
                Py::List(resumable.into_iter().map(Py::str).collect()),
            ),
            (
                "note",
                Py::str(
                    "one designation in force resolves; none or several is unresolved and is a person's decision, never a tie broken by recency",
                ),
            ),
        ]);
        Ok(ReadAnswer {
            rows: vec![ViewRow(answer)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// `resumable_intake`: `_resume_refusal` of each, in its order, the record's refusals before the
/// live one so that a request already refused needs nothing from the overlay.
fn resumable(scope: &mut dyn ReadScope, overlay: &Overlay) -> Result<Vec<String>, OpError> {
    let mut candidates = Vec::new();
    let mut said_by: HashMap<String, Vec<Option<String>>> = HashMap::new();
    scope.query(UNRESOLVED, &[], &mut |row| {
        if let Some(id) = reads::text(row, 0)?.filter(|id| !id.is_empty()) {
            if !said_by.contains_key(&id) {
                candidates.push(id.clone());
            }
            said_by.entry(id).or_default().push(reads::text(row, 1)?);
        }
        Ok(Flow::Continue)
    })?;
    let states = expectation_states(scope, candidates)?;
    let mut out = Vec::new();
    for state in states {
        // `_unresolved_intake`: only the requester's own act says intake left it unassigned.
        let by_requester = said_by
            .get(&state.expectation)
            .is_some_and(|actors| actors.contains(&state.requested_by));
        if !by_requester || !state.unassigned || !state.satisfied_by.is_empty() {
            continue;
        }
        // A request with no Turn has no replies (and no Turn to be inert): nothing answers it.
        let mut replied = false;
        if let Some(turn) = state.turn.as_deref() {
            scope.query(REPLIES_TO, &[Param::Text(turn)], &mut |row| {
                let by = reads::text(row, 0)?;
                if by != state.requested_by {
                    replied = true
                }
                Ok(Flow::Continue)
            })?;
        }
        if replied || execution_bool(overlay, &state, scope)? {
            continue;
        }
        let Some(turn) = state.turn.as_deref() else {
            out.push(state.expectation);
            continue;
        };
        // `inert_refusal(turn)`: refused by a deleted line, and an edited one takes reading.
        let plain_turn = reads::heads(scope, &[turn])?
            .get(turn)
            .is_some_and(reads::Head::is_post);
        if !plain_turn || on_an_edited_line(scope, turn)? {
            return Err(python_says(
                "a resumable request on a Turn that isn't plain",
            ));
        }
        out.push(state.expectation)
    }
    Ok(out)
}

#[derive(Clone, Debug)]
pub struct TurnsViewArgs {
    pub turns: Vec<String>,
    pub overlay: Overlay,
}

#[derive(Clone, Copy, Default)]
pub struct TurnsView<'w> {
    pub window: Option<&'w Window>,
}

impl ReadOp for TurnsView<'_> {
    type Args = TurnsViewArgs;
    type Row = ViewRow;
    const NAME: &'static str = "turns-view";
    const BUDGET: Budget = Budget {
        statements: 64 * MOST_TURN_STATEMENTS,
    };
    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let mut rows = Vec::new();
        let shown = Shown {
            conversation: None,
            detail: true,
            window: self.window,
            flow: None,
        };
        for id in &request.args.turns {
            match turn_view(scope, id, &request.args.overlay, shown) {
                Ok(turn) => rows.push(dict([("id", Py::str(id)), ("turn", turn)])),
                Err(OpError::NotFound { .. }) => rows.push(dict([
                    ("id", Py::str(id)),
                    ("turn", Py::None),
                    ("error", Py::str("list index out of range")),
                    ("kind", Py::str("IndexError")),
                ])),
                Err(error) => return Err(error),
            }
        }
        Ok(ReadAnswer {
            rows: vec![ViewRow(dict([
                ("turns", Py::List(rows)),
                ("limit", Py::int(64)),
            ]))],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct ThreadViewArgs {
    pub conversation: String,
    pub root: String,
    pub overlay: Overlay,
}
#[derive(Clone, Copy, Default)]
pub struct ThreadView<'w> {
    pub window: Option<&'w Window>,
}
impl ReadOp for ThreadView<'_> {
    type Args = ThreadViewArgs;
    type Row = ViewRow;
    const NAME: &'static str = "thread-view";
    const BUDGET: Budget = Budget {
        statements: MOST_THREAD as u32 * MOST_TURN_STATEMENTS,
    };
    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let row = thread_of(scope, &request.args, self.window)?;
        Ok(ReadAnswer {
            rows: vec![ViewRow(row)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// What one Turn's view may take: its row, line, links, acts, the secondary read's two fields,
/// forms, returns, filings, anchors, parts and, in detail, its versions and inspector.
const MOST_TURN_STATEMENTS: u32 = 600;

/// The Turns a thread's statement budget is sized for (a test bound, never a limit at run time).
const MOST_THREAD: usize = 512;

/// The thread route, where its refusals are answers.
fn thread_of(
    scope: &mut dyn ReadScope,
    args: &ThreadViewArgs,
    window: Option<&Window>,
) -> Result<Py, OpError> {
    let root = args.root.as_str();
    let mut turns = Vec::new();
    scope.query(
        CONVERSATION_TURNS,
        &[Param::Text(&args.conversation)],
        &mut |row| {
            turns.push(reads::text(row, 0)?.unwrap_or_default());
            Ok(Flow::Continue)
        },
    )?;
    let order: HashMap<&str, usize> = turns
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    if !order.contains_key(root) {
        return Ok(dict([
            (
                "error",
                Py::str(format!("{root} is not a turn of this conversation")),
            ),
            ("thread", Py::str(root)),
        ]));
    }
    let asked: Vec<&str> = turns.iter().map(String::as_str).collect();
    let chain = reads::first_to(&reads::links_from(scope, reads::REPLIES_TO, &asked)?);
    let thread = thread_root(root, &chain, &order);
    if thread != root {
        return Ok(dict([
            (
                "error",
                Py::str(format!(
                    "{root} is a reply, not a thread root; its thread is {thread}"
                )),
            ),
            ("thread", Py::str(root)),
            ("root", Py::str(thread)),
        ]));
    }
    let members: Vec<&str> = turns
        .iter()
        .map(String::as_str)
        .filter(|turn| thread_root(turn, &chain, &order) == root)
        .collect();
    let mut views: HashMap<String, Py> = HashMap::new();
    let shown_here: Vec<String> = members.iter().map(|turn| (*turn).to_owned()).collect();
    let numbers: HashMap<String, i64> = turns
        .iter()
        .enumerate()
        .map(|(at, turn)| (turn.clone(), at as i64 + 1))
        .collect();
    let flow = flowing(
        scope,
        &args.conversation,
        &shown_here,
        numbers,
        &args.overlay,
    )?;
    for turn in &members {
        let shown = Shown {
            conversation: Some(&args.conversation),
            detail: false,
            window,
            flow: Some(&flow),
        };
        let view = turn_view(scope, turn, &args.overlay, shown)?;
        views.insert((*turn).to_owned(), view);
    }

    // `_subtree` and `_placed`, over only this Conversation's reply graph.  A descendant is any
    // later member whose parent walk reaches this Turn; cycles have already been assigned one
    // stable root by `thread_root`, and the seen set bounds every walk. Each member walks up once
    // and is counted under every Turn it reaches, so a long chain costs its length per member.
    let mut under: HashMap<&str, Vec<&str>> = HashMap::new();
    for candidate in &members {
        let mut seen = HashSet::new();
        let mut reached = HashSet::new();
        let mut up = *candidate;
        while let Some(parent) = chain.get(up).map(String::as_str) {
            if parent != *candidate && reached.insert(parent) {
                under.entry(parent).or_default().push(candidate);
            }
            if !order.contains_key(parent) || !seen.insert(up) {
                break;
            }
            up = parent;
        }
    }
    for turn in &members {
        // Members are walked in the Conversation's order, so each list is in it already.
        let descendants = under.remove(turn).unwrap_or_default();
        let mut repliers = Vec::new();
        for descendant in descendants.iter().rev() {
            let author = views
                .get(*descendant)
                .and_then(|view| view.get("author"))
                .and_then(Py::as_str);
            if let Some(author) = author
                && !repliers.iter().any(|held: &String| held == author)
            {
                repliers.push(author.to_owned());
                if repliers.len() == 3 {
                    break;
                }
            }
        }
        let parent = chain
            .get(*turn)
            .filter(|parent| order.contains_key(parent.as_str()));
        let view = views.get_mut(*turn).unwrap();
        view.set("root", Py::str(root));
        view.set(
            "answering_number",
            parent
                .and_then(|parent| order.get(parent.as_str()))
                .map_or(Py::None, |number| Py::int(*number + 1)),
        );
        view.set(
            "parent_in_scope",
            parent.map_or(Py::None, |_| Py::Bool(true)),
        );
        view.set("thread_replies", Py::int(descendants.len()));
        view.set(
            "thread_repliers",
            Py::List(repliers.into_iter().map(Py::str).collect()),
        );
    }
    let head = views.remove(root).unwrap();
    let replies = members
        .iter()
        .filter(|turn| **turn != root)
        .map(|turn| views.remove(*turn).unwrap())
        .collect();
    Ok(dict([
        ("conversation", Py::str(&args.conversation)),
        ("root", Py::str(root)),
        ("turn", head),
        ("replies_total", Py::int(members.len() - 1)),
        ("replies", Py::List(replies)),
    ]))
}

/// `_threads_of`'s `climb`: what this ultimately answers among these Turns, and of a cycle, its
/// oldest.
pub(crate) fn thread_root<'a>(
    turn: &'a str,
    chain: &'a HashMap<String, String>,
    order: &HashMap<&str, usize>,
) -> &'a str {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut up = turn;
    loop {
        let Some(next) = chain.get(up).map(String::as_str) else {
            return up;
        };
        if !order.contains_key(next) {
            return up;
        }
        if seen.contains(next) || next == turn {
            seen.insert(up);
            seen.insert(next);
            return seen
                .into_iter()
                .min_by_key(|id| (order.get(id).copied().unwrap_or(0), *id))
                .unwrap_or(up);
        }
        seen.insert(up);
        up = next;
    }
}

#[derive(Clone, Debug)]
pub struct DecisionsViewArgs {
    pub post: Option<String>,
    pub ids: Vec<String>,
    pub overlay: Overlay,
}
#[derive(Clone, Copy, Default)]
pub struct DecisionsView<'w> {
    pub window: Option<&'w Window>,
}
impl ReadOp for DecisionsView<'_> {
    type Args = DecisionsViewArgs;
    type Row = ViewRow;
    const NAME: &'static str = "decisions-view";
    const BUDGET: Budget = Budget {
        statements: 64 * MOST_TURN_STATEMENTS,
    };
    // Permanent deletion keeps the post and expectation skeletons readable, with every erased
    // value presented through the same empty shapes as Python.  This view never returns the raw
    // erasure marker or reconstructs the removed bytes.
    const READS_ERASED: bool = true;
    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let held_owner = classify::owner_of(scope)?;
        let answer = if let Some(post) = &request.args.post {
            // `decisions_read` answers `None` of what is not a post, which the route says as 404.
            let is_post = reads::heads(scope, &[post.as_str()])?
                .get(post)
                .is_some_and(reads::Head::is_post);
            if !is_post {
                return Err(OpError::NotFound { what: post.clone() });
            }
            let shown = Shown {
                conversation: None,
                detail: false,
                window: self.window,
                flow: None,
            };
            let view = turn_view(scope, post, &request.args.overlay, shown)?;
            let home = reads::homes_of(scope, &[post.as_str()])?.remove(post);
            let summary = dict([
                ("id", Py::str(post)),
                ("number", view.get("number").cloned().unwrap_or(Py::None)),
                ("author", view.get("author").cloned().unwrap_or(Py::None)),
                (
                    "author_alias",
                    view.get("author_alias").cloned().unwrap_or(Py::None),
                ),
                (
                    "topics",
                    view.get("topics").cloned().unwrap_or(Py::List(vec![])),
                ),
                ("conversation", Py::opt_str(home.as_deref())),
                (
                    "deleted",
                    Py::Bool(view.get("deleted").is_some_and(Py::truthy)),
                ),
            ]);
            dict([
                ("post", summary),
                ("you", Py::opt_str(held_owner.as_deref())),
                (
                    "expectations",
                    view.get("expectations")
                        .cloned()
                        .unwrap_or(Py::List(vec![])),
                ),
                (
                    "decision_forms",
                    view.get("decision_forms")
                        .cloned()
                        .unwrap_or(Py::List(vec![])),
                ),
            ])
        } else {
            decisions_of_ids(
                scope,
                &request.args.ids,
                &request.args.overlay,
                held_owner.as_deref(),
            )?
        };
        Ok(ReadAnswer {
            rows: vec![ViewRow(answer)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// `decisions_read(ids=)`: of each ask, its whole form with every question, or itself.
fn decisions_of_ids(
    scope: &mut dyn ReadScope,
    ids: &[String],
    overlay: &Overlay,
    owner: Option<&str>,
) -> Result<Py, OpError> {
    let listed = id_list(ids.iter().map(String::as_str));
    let read = forms::read_acts(scope, forms::BY_ID, &listed)?;
    let by_id: HashMap<&str, &Act> = read.iter().map(|act| (act.id.as_str(), act)).collect();
    let mut form_ids = Vec::new();
    let mut asks = Vec::new();
    for id in ids {
        let Some(act) = by_id.get(id.as_str()) else {
            continue;
        };
        if !act.is("expectation-recorded") {
            continue;
        }
        let detail = act.detail_object()?;
        if detail.is_truthy("form")? {
            form_ids.push(
                detail
                    .text("form")?
                    .ok_or_else(|| python_says("a form that isn't a reference"))?,
            );
        } else {
            asks.push(id.clone());
        }
    }
    let forms = forms::forms(scope, &once(form_ids))?;
    let mut wanted: Vec<String> = forms
        .iter()
        .flat_map(|form| form.questions.iter().map(|q| q.expectation.clone()))
        .collect();
    wanted.extend(asks);
    let states = expectation_states(scope, once(wanted))?;
    let names = aliases_for_states(scope, &states, &[])?;
    let turns: Vec<&str> = states.iter().filter_map(|s| s.turn.as_deref()).collect();
    let heads = reads::heads(scope, &turns)?;
    let mut views = Vec::with_capacity(states.len());
    for state in &states {
        let on = state.turn.as_deref().and_then(|turn| {
            heads.get(turn).map(|head| AskedOn {
                turn,
                author: head.attributed_to.as_deref(),
            })
        });
        views.push(expectation_py(scope, state, overlay, &names, on)?);
    }
    Ok(dict([
        ("post", Py::None),
        ("you", Py::opt_str(owner)),
        ("expectations", Py::List(views)),
        ("decision_forms", forms_py(&forms)?),
    ]))
}
