//! What the Ladder's and Governance's reads ask of the record, each fact once.
//!
//! Python asks `read`, `links`, `stands` and the names an item at a time. This asks the same
//! questions of the same rows, a whole set of ids at a time where a read knows them, and keeps each
//! answer for the one request it serves. Every statement is keyed by ids the answer names: none
//! walks unrelated history.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use mentis_record::{Flow, Id, Param, ReadScope, Row, Value};
use mentis_rules::{Standing, Versioned, standing_many};

use crate::acts::Act;
use crate::pyjson::{Py, loads};
use crate::stored::python_says;
use crate::vocabulary::{KindDefinition, Vocabulary};
use crate::window::reads::{number, text};
use crate::{OpError, act_columns, python};

const ENTRIES: &str = "SELECT id, family, def_name, def_version, body, attributed_to, written_by, \
     recorded_at, origin, link_from, link_to, link_relation, seq FROM entry \
     WHERE id IN (SELECT value FROM json_each(?1))";

/// Every link to any of these, of every relation.
const LINKS_TO: &str = "SELECT id, family, def_name, def_version, body, attributed_to, written_by, \
     recorded_at, origin, link_from, link_to, link_relation, seq FROM entry \
     WHERE link_to IN (SELECT value FROM json_each(?1)) AND link_relation IS NOT NULL";

/// Every link from any of these, of every relation.
const LINKS_FROM: &str = "SELECT id, family, def_name, def_version, body, attributed_to, \
     written_by, recorded_at, origin, link_from, link_to, link_relation, seq FROM entry \
     WHERE link_from IN (SELECT value FROM json_each(?1)) AND link_relation IS NOT NULL";

/// `entries_of_kind`.
const OF_KIND: &str = "SELECT id, family, def_name, def_version, body, attributed_to, written_by, \
     recorded_at, origin, link_from, link_to, link_relation, seq FROM entry \
     WHERE def_name = ?1 AND +family = 'entry' AND link_relation IS NULL ORDER BY seq";

/// Every link of one relation: `corpus.links(relation=)`. A link is written against the
/// Relation's own definition, so the definition index finds them.
const OF_RELATION: &str = "SELECT id, family, def_name, def_version, body, attributed_to, written_by, \
     recorded_at, origin, link_from, link_to, link_relation, seq FROM entry \
     WHERE def_name = ?1 AND +link_relation = ?1 ORDER BY seq";

const ACTS_BY_ID: &str = concat!(
    "SELECT ",
    act_columns!(),
    ", seq FROM operational WHERE id IN (SELECT value FROM json_each(?1))"
);

/// The acts whose `about` or `detail` (or `because`) names any of these, by the reference index.
const ACTS_NAMING: &str = "SELECT r.target, r.kind, r.src FROM ref_index r \
     WHERE r.target IN (SELECT value FROM json_each(?1))";

const ACTS_OF_EXECUTION: &str = "SELECT at FROM operational WHERE execution = ?1";

const STARTS_IN: &str = "SELECT at, actor FROM operational \
     WHERE conversation = ?1 AND +act = 'execution-started'";

pub const STATEMENTS: &[&str] = &[
    ENTRIES,
    LINKS_TO,
    LINKS_FROM,
    OF_KIND,
    OF_RELATION,
    ACTS_BY_ID,
    ACTS_NAMING,
    ACTS_OF_EXECUTION,
    STARTS_IN,
];

/// One row of `entry`, as `corpus.read` and `corpus.links` give it.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub id: String,
    pub family: String,
    pub kind: Option<String>,
    pub version: Option<i64>,
    pub body: Py,
    pub attributed_to: Option<String>,
    pub written_by: Option<String>,
    /// `recorded_at`, as Python hands it on.
    pub at: Py,
    pub recorded_at: f64,
    pub origin: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub relation: Option<String>,
    pub seq: i64,
}

impl Entry {
    pub fn is_node(&self) -> bool {
        self.family == "entry" && self.relation.is_none()
    }

    pub fn is_kind(&self, kind: &str) -> bool {
        self.family == "entry" && self.kind.as_deref() == Some(kind)
    }

    /// `(entry.get("body") or {}).get(name)`; a true body that isn't an object is Python's to raise.
    pub fn get(&self, name: &str) -> Result<Option<&Py>, OpError> {
        if !self.body.truthy() {
            return Ok(None);
        }
        if !self.body.is_dict() {
            return Err(python_says("a body that is not an object"));
        }
        Ok(self.body.get(name))
    }

    /// `body.get(name)`, or `None`.
    pub fn field(&self, name: &str) -> Result<Py, OpError> {
        Ok(self.get(name)?.cloned().unwrap_or(Py::None))
    }

    /// The body's fields, in order. Empty where the body is false.
    pub fn fields(&self) -> Result<&[(String, Py)], OpError> {
        match &self.body {
            Py::Dict(fields) => Ok(fields),
            body if !body.truthy() => Ok(&[]),
            _ => Err(python_says("a body that is not an object")),
        }
    }

    /// The link's `from`, which every link row holds.
    pub fn source(&self) -> &str {
        self.from.as_deref().unwrap_or_default()
    }

    pub fn target(&self) -> &str {
        self.to.as_deref().unwrap_or_default()
    }
}

fn entry_row(row: &dyn Row) -> Result<(Entry, Option<String>), mentis_record::RecordError> {
    let body = text(row, 4)?;
    let entry = Entry {
        id: text(row, 0)?.unwrap_or_default(),
        family: text(row, 1)?.unwrap_or_default(),
        kind: text(row, 2)?,
        version: match row.value(3)? {
            Value::Integer(version) => Some(version),
            _ => None,
        },
        body: Py::None,
        attributed_to: text(row, 5)?,
        written_by: text(row, 6)?,
        at: number(row, 7)?,
        recorded_at: 0.0,
        origin: text(row, 8)?,
        from: text(row, 9)?,
        to: text(row, 10)?,
        relation: text(row, 11)?,
        seq: match row.value(12)? {
            Value::Integer(seq) => seq,
            _ => 0,
        },
    };
    Ok((entry, body))
}

fn read_entries(
    scope: &mut dyn ReadScope,
    sql: &'static str,
    param: &str,
) -> Result<Vec<Rc<Entry>>, OpError> {
    let mut raw = Vec::new();
    scope.query(sql, &[Param::Text(param)], &mut |row| {
        raw.push(entry_row(row)?);
        Ok(Flow::Continue)
    })?;
    raw.into_iter()
        .map(|(mut entry, body)| {
            entry.recorded_at = crate::window::reads::as_f64(&entry.at);
            if let Some(body) = body {
                let parsed = loads(&body).ok_or_else(|| python_says("a body that is not JSON"))?;
                entry.body = crate::erased_shape(entry.kind.as_deref(), &body, parsed);
            }
            Ok(Rc::new(entry))
        })
        .collect()
}

/// One act with its place in the record.
#[derive(Clone, Debug)]
pub(crate) struct Written {
    pub act: Act,
    pub seq: i64,
}

type Links = Rc<Vec<Rc<Entry>>>;

pub(crate) struct Records<'a> {
    pub scope: &'a mut dyn ReadScope,
    entries: HashMap<String, Option<Rc<Entry>>>,
    to: HashMap<String, Links>,
    from: HashMap<String, Links>,
    standing: HashMap<String, Standing>,
    vocabulary: Option<Rc<Vocabulary>>,
    kinds: Option<Rc<BTreeMap<String, KindDefinition>>>,
    acts: HashMap<String, Option<Rc<Written>>>,
    /// target -> (act kind of reference, source id)
    naming: HashMap<String, Rc<Vec<(String, String)>>>,
    aliases: HashMap<String, String>,
    shown: HashMap<String, Py>,
    conversations: HashMap<String, Py>,
    numbers: HashMap<(String, String), Option<i64>>,
}

impl<'a> Records<'a> {
    pub fn new(scope: &'a mut dyn ReadScope) -> Self {
        Records {
            scope,
            entries: HashMap::new(),
            to: HashMap::new(),
            from: HashMap::new(),
            standing: HashMap::new(),
            vocabulary: None,
            kinds: None,
            acts: HashMap::new(),
            naming: HashMap::new(),
            aliases: HashMap::new(),
            shown: HashMap::new(),
            conversations: HashMap::new(),
            numbers: HashMap::new(),
        }
    }

    // -- entries and links ------------------------------------------------------------------

    pub fn load<S: AsRef<str>>(&mut self, ids: &[S]) -> Result<(), OpError> {
        let missing: Vec<&str> = missing(&self.entries, ids);
        if missing.is_empty() {
            return Ok(());
        }
        let list = mentis_rules::id_list(missing.iter().copied());
        let found = read_entries(self.scope, ENTRIES, &list)?;
        for id in &missing {
            self.entries.insert((*id).to_owned(), None);
        }
        for entry in found {
            self.entries.insert(entry.id.clone(), Some(entry));
        }
        Ok(())
    }

    /// `corpus.read([id])`.
    pub fn entry(&mut self, id: &str) -> Result<Option<Rc<Entry>>, OpError> {
        if !self.entries.contains_key(id) {
            self.load(&[id])?;
        }
        Ok(self.entries.get(id).cloned().flatten())
    }

    /// `entries_of_kind`, in append order; each is kept as read.
    pub fn of_kind(&mut self, kind: &str) -> Result<Vec<Rc<Entry>>, OpError> {
        let found = read_entries(self.scope, OF_KIND, kind)?;
        for entry in &found {
            self.entries.insert(entry.id.clone(), Some(entry.clone()));
        }
        Ok(found)
    }

    /// `corpus.links(relation=)`, in append order.
    pub fn of_relation(&mut self, relation: &str) -> Result<Vec<Rc<Entry>>, OpError> {
        read_entries(self.scope, OF_RELATION, relation)
    }

    fn load_links<S: AsRef<str>>(&mut self, ids: &[S], to: bool) -> Result<(), OpError> {
        let held = if to { &self.to } else { &self.from };
        let missing: Vec<&str> = missing(held, ids);
        if missing.is_empty() {
            return Ok(());
        }
        let list = mentis_rules::id_list(missing.iter().copied());
        let mut found = read_entries(self.scope, if to { LINKS_TO } else { LINKS_FROM }, &list)?;
        found.sort_by_key(|link| link.seq);
        let mut by: HashMap<String, Vec<Rc<Entry>>> = missing
            .iter()
            .map(|id| ((*id).to_owned(), Vec::new()))
            .collect();
        for link in found {
            let end = if to { link.target() } else { link.source() };
            if let Some(held) = by.get_mut(end) {
                held.push(link);
            }
        }
        let into = if to { &mut self.to } else { &mut self.from };
        for (id, links) in by {
            into.insert(id, Rc::new(links));
        }
        Ok(())
    }

    pub fn load_to<S: AsRef<str>>(&mut self, ids: &[S]) -> Result<(), OpError> {
        self.load_links(ids, true)
    }

    pub fn load_from<S: AsRef<str>>(&mut self, ids: &[S]) -> Result<(), OpError> {
        self.load_links(ids, false)
    }

    /// `corpus.links(to=id)`: every relation, in append order.
    pub fn links_to(&mut self, id: &str) -> Result<Links, OpError> {
        self.load_to(&[id])?;
        Ok(self.to.get(id).cloned().unwrap_or_default())
    }

    /// `corpus.links(frm=id)`.
    pub fn links_from(&mut self, id: &str) -> Result<Links, OpError> {
        self.load_from(&[id])?;
        Ok(self.from.get(id).cloned().unwrap_or_default())
    }

    /// `corpus.links(relation=, to=)`.
    #[allow(clippy::wrong_self_convention)]
    pub fn to_by(&mut self, relation: &str, id: &str) -> Result<Vec<Rc<Entry>>, OpError> {
        Ok(of(&self.links_to(id)?, relation))
    }

    /// `corpus.links(relation=, frm=)`.
    #[allow(clippy::wrong_self_convention)]
    pub fn from_by(&mut self, relation: &str, id: &str) -> Result<Vec<Rc<Entry>>, OpError> {
        Ok(of(&self.links_from(id)?, relation))
    }

    // -- standing ---------------------------------------------------------------------------

    pub fn stand<S: AsRef<str>>(&mut self, ids: &[S]) -> Result<(), OpError> {
        let missing: Vec<Id> = missing(&self.standing, ids)
            .into_iter()
            .map(|id| Id(id.to_owned()))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        for (id, standing) in standing_many(self.scope, &missing, None)? {
            self.standing.insert(id.0, standing);
        }
        Ok(())
    }

    /// `corpus.stands(id)`.
    pub fn stands(&mut self, id: &str) -> Result<Standing, OpError> {
        self.stand(&[id])?;
        self.standing
            .get(id)
            .cloned()
            .ok_or_else(|| python_says("a standing nothing read"))
    }

    // -- vocabulary -------------------------------------------------------------------------

    pub fn vocabulary(&mut self) -> Result<Rc<Vocabulary>, OpError> {
        if self.vocabulary.is_none() {
            self.vocabulary = Some(Rc::new(Vocabulary::read(self.scope)?));
        }
        Ok(self.vocabulary.clone().expect("just read"))
    }

    pub fn kinds(&mut self) -> Result<Rc<BTreeMap<String, KindDefinition>>, OpError> {
        if self.kinds.is_none() {
            self.kinds = Some(Rc::new(self.vocabulary()?.kinds()?));
        }
        Ok(self.kinds.clone().expect("just read"))
    }

    /// `knowing_of`: `"that"`, `"how"`, or `None` for anything else.
    pub fn knowing(&mut self, kind: Option<&str>) -> Result<Option<String>, OpError> {
        let Some(kind) = kind.filter(|kind| !kind.is_empty()) else {
            return Ok(None);
        };
        match self.kinds()?.get(kind) {
            Some(definition) => definition.knowing.string(),
            None => Ok(None),
        }
    }

    // -- acts -------------------------------------------------------------------------------

    pub fn load_acts<S: AsRef<str>>(&mut self, ids: &[S]) -> Result<(), OpError> {
        let missing: Vec<&str> = missing(&self.acts, ids);
        if missing.is_empty() {
            return Ok(());
        }
        let list = mentis_rules::id_list(missing.iter().copied());
        let mut found = Vec::new();
        self.scope
            .query(ACTS_BY_ID, &[Param::Text(&list)], &mut |row| {
                let act = Act::read(row, 0)?;
                let seq = match row.value(crate::acts::COLUMNS)? {
                    Value::Integer(seq) => seq,
                    _ => 0,
                };
                found.push(Written { act, seq });
                Ok(Flow::Continue)
            })?;
        for id in &missing {
            self.acts.insert((*id).to_owned(), None);
        }
        for written in found {
            self.acts
                .insert(written.act.id.clone(), Some(Rc::new(written)));
        }
        Ok(())
    }

    /// `corpus.operational(id=)`.
    pub fn act(&mut self, id: &str) -> Result<Option<Rc<Written>>, OpError> {
        self.load_acts(&[id])?;
        Ok(self.acts.get(id).cloned().flatten())
    }

    pub fn load_naming<S: AsRef<str>>(&mut self, ids: &[S]) -> Result<(), OpError> {
        let missing: Vec<&str> = missing(&self.naming, ids);
        if missing.is_empty() {
            return Ok(());
        }
        let list = mentis_rules::id_list(missing.iter().copied());
        let mut by: HashMap<String, Vec<(String, String)>> = missing
            .iter()
            .map(|id| ((*id).to_owned(), Vec::new()))
            .collect();
        self.scope
            .query(ACTS_NAMING, &[Param::Text(&list)], &mut |row| {
                let target = text(row, 0)?.unwrap_or_default();
                let kind = text(row, 1)?.unwrap_or_default();
                let src = text(row, 2)?.unwrap_or_default();
                if let Some(held) = by.get_mut(&target) {
                    held.push((kind, src));
                }
                Ok(Flow::Continue)
            })?;
        for (id, found) in by {
            self.naming.insert(id, Rc::new(found));
        }
        Ok(())
    }

    /// The acts the reference index says name `target`, as `about` (`in_about`) or anywhere in
    /// their detail, of one of `acts` where any are given; oldest first, in the record's order.
    pub fn acts_naming(
        &mut self,
        target: &str,
        in_about: bool,
        acts: &[&str],
    ) -> Result<Vec<Rc<Written>>, OpError> {
        if !crate::in_reference_index(target) {
            return Err(python_says("a reference the index doesn't hold"));
        }
        self.load_naming(&[target])?;
        let found = self.naming.get(target).cloned().unwrap_or_default();
        let mut ids = Vec::new();
        for (kind, src) in found.iter() {
            let (side, act) = match kind.split_once(':') {
                Some(parts) => parts,
                None => continue,
            };
            // An id an act is `about` is indexed as that alone, however its detail names it too.
            let wanted = match side {
                "act" => true,
                "detail" => !in_about,
                _ => false,
            };
            if wanted && (acts.is_empty() || acts.contains(&act)) {
                ids.push(src.clone());
            }
        }
        self.load_acts(&ids)?;
        let mut out = Vec::new();
        for id in ids {
            if let Some(written) = self.act(&id)? {
                out.push(written);
            }
        }
        out.sort_by_key(|written| written.seq);
        out.dedup_by_key(|written| written.seq);
        Ok(out)
    }

    /// `corpus.operational(execution=)`'s times.
    pub fn times_of_execution(&mut self, execution: &str) -> Result<Vec<f64>, OpError> {
        let mut out = Vec::new();
        self.scope
            .query(ACTS_OF_EXECUTION, &[Param::Text(execution)], &mut |row| {
                out.push(crate::window::reads::as_f64(&number(row, 0)?));
                Ok(Flow::Continue)
            })?;
        Ok(out)
    }

    /// The runs started in a Conversation: when, and by whom.
    pub fn starts_in(&mut self, conversation: &str) -> Result<Vec<(f64, Option<String>)>, OpError> {
        let mut out = Vec::new();
        self.scope
            .query(STARTS_IN, &[Param::Text(conversation)], &mut |row| {
                out.push((
                    crate::window::reads::as_f64(&number(row, 0)?),
                    text(row, 1)?,
                ));
                Ok(Flow::Continue)
            })?;
        Ok(out)
    }

    // -- names ------------------------------------------------------------------------------

    pub fn load_aliases(&mut self, ids: &[String]) -> Result<(), OpError> {
        let missing: Vec<String> = missing(&self.aliases, ids)
            .into_iter()
            .map(str::to_owned)
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let found = crate::views::aliases(self.scope, &missing)?;
        for id in missing {
            let alias = found.get(&id).cloned().unwrap_or_else(|| id.clone());
            self.aliases.insert(id, alias);
        }
        Ok(())
    }

    /// `Conversations.alias`: a Participant's current alias; anything else as itself.
    pub fn alias(&mut self, id: &str) -> Result<String, OpError> {
        self.load_aliases(&[id.to_owned()])?;
        Ok(self
            .aliases
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_owned()))
    }

    /// `cv.alias(who) if who else None`.
    pub fn alias_or_none(&mut self, who: Option<&str>) -> Result<Py, OpError> {
        match who.filter(|who| !who.is_empty()) {
            Some(who) => Ok(Py::Str(self.alias(who)?)),
            None => Ok(Py::None),
        }
    }

    /// Preload `governance._alias` for a set of proposal authors in one versioned read.
    pub fn load_shown_aliases(&mut self, ids: &[String]) -> Result<(), OpError> {
        let missing: Vec<String> = missing(&self.shown, ids)
            .into_iter()
            .map(str::to_owned)
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let asked: Vec<Id> = missing.iter().cloned().map(Id).collect();
        let seen = mentis_rules::reads(self.scope, &asked, Versioned::All)?;
        for who in missing {
            let alias = match seen.get(&Id(who.clone())) {
                None => Py::str(&who),
                Some(one) => {
                    if one.reading.python_says {
                        return Err(python_says("somebody this can't read"));
                    }
                    let body = loads(&one.reading.body_json).unwrap_or(Py::None);
                    if body.truthy() && !body.is_dict() {
                        return Err(python_says("a body that is not an object"));
                    }
                    match body.get("alias") {
                        Some(alias) if alias.truthy() => alias.clone(),
                        _ => Py::str(&who),
                    }
                }
            };
            self.shown.insert(who, alias);
        }
        Ok(())
    }

    /// `governance._alias`: whoever it is as they now read, or their own id; `None` for nobody.
    pub fn shown_alias(&mut self, who: Option<&str>) -> Result<Py, OpError> {
        let Some(who) = who.filter(|who| !who.is_empty()) else {
            return Ok(Py::None);
        };
        self.load_shown_aliases(&[who.to_owned()])?;
        Ok(self.shown.get(who).cloned().unwrap_or_else(|| Py::str(who)))
    }

    /// `Conversations.conversation_name`: a Conversation's current name, or `None`.
    pub fn conversation_name(&mut self, conversation: &str) -> Result<Py, OpError> {
        if let Some(held) = self.conversations.get(conversation) {
            return Ok(held.clone());
        }
        let id = Id(conversation.to_owned());
        let seen = mentis_rules::reads(
            self.scope,
            std::slice::from_ref(&id),
            Versioned::ConversationsAndParticipants,
        )?;
        let name = match seen.get(&id) {
            Some(one) if one.kind.as_deref() == Some("conversation") => {
                if one.reading.python_says {
                    return Err(python_says("a Conversation this can't read"));
                }
                let body = loads(&one.reading.body_json).unwrap_or(Py::None);
                // A permanently deleted Conversation is named as every Python reader is handed it.
                let body = crate::erased_shape(Some("conversation"), &one.reading.body_json, body);
                if body.truthy() && !body.is_dict() {
                    return Err(python_says("a body that is not an object"));
                }
                body.get("name").cloned().unwrap_or(Py::None)
            }
            _ => Py::None,
        };
        self.conversations
            .insert(conversation.to_owned(), name.clone());
        Ok(name)
    }

    /// `Conversations.conversation_of`: the first Conversation a Turn is linked into.
    pub fn conversation_of(&mut self, turn: &str) -> Result<Option<String>, OpError> {
        Ok(self
            .from_by("in-conversation", turn)?
            .first()
            .map(|link| link.target().to_owned()))
    }

    /// `Conversations.turn_number` of each (Turn, its Conversation), read together.
    pub fn load_numbers(&mut self, pairs: &[(String, String)]) -> Result<(), OpError> {
        let mut wanted: Vec<(String, String)> = pairs
            .iter()
            .filter(|pair| !self.numbers.contains_key(*pair))
            .cloned()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        wanted.sort();
        while !wanted.is_empty() {
            // `numbers_of` takes one home for each post, so a Turn asked twice waits a round.
            let mut homes: HashMap<String, String> = HashMap::new();
            let mut rest = Vec::new();
            for (turn, home) in wanted {
                match homes.entry(turn.clone()) {
                    std::collections::hash_map::Entry::Vacant(slot) => {
                        slot.insert(home);
                    }
                    std::collections::hash_map::Entry::Occupied(_) => rest.push((turn, home)),
                }
            }
            let found = crate::window::reads::numbers_of(self.scope, &homes)?;
            for (turn, home) in homes {
                let number = found.get(&turn).copied();
                self.numbers.insert((turn, home), number);
            }
            wanted = rest;
        }
        Ok(())
    }

    /// `Conversations.turn_number(turn)`.
    pub fn turn_number(&mut self, turn: &str) -> Result<Py, OpError> {
        let Some(home) = self.conversation_of(turn)? else {
            return Ok(Py::None);
        };
        let pair = (turn.to_owned(), home);
        self.load_numbers(std::slice::from_ref(&pair))?;
        Ok(self
            .numbers
            .get(&pair)
            .copied()
            .flatten()
            .map_or(Py::None, Py::int))
    }
}

fn missing<'i, V, S: AsRef<str>>(held: &HashMap<String, V>, ids: &'i [S]) -> Vec<&'i str> {
    let mut seen = HashSet::new();
    ids.iter()
        .map(AsRef::as_ref)
        .filter(|id| !held.contains_key(*id) && seen.insert(*id))
        .collect()
}

fn of(links: &[Rc<Entry>], relation: &str) -> Vec<Rc<Entry>> {
    links
        .iter()
        .filter(|link| link.relation.as_deref() == Some(relation))
        .cloned()
        .collect()
}

/// `str(value)` of a value `json.loads` gives, which the Ladder's searches join and its outcome
/// counts read.
pub(crate) fn str_of(value: &Py) -> String {
    match value {
        Py::Str(text) => text.clone(),
        other => repr_of(other),
    }
}

/// `repr(value)` of a value `json.loads` gives.
pub(crate) fn repr_of(value: &Py) -> String {
    match value {
        Py::None => "None".to_owned(),
        Py::Bool(true) => "True".to_owned(),
        Py::Bool(false) => "False".to_owned(),
        Py::Int(digits) => digits.clone(),
        Py::Float(f) if f.is_nan() => "nan".to_owned(),
        Py::Float(f) if f.is_infinite() => if *f > 0.0 { "inf" } else { "-inf" }.to_owned(),
        Py::Float(f) => crate::pyjson::float_repr(*f),
        Py::Str(text) => repr_text(text),
        Py::List(items) => {
            let said: Vec<String> = items.iter().map(repr_of).collect();
            format!("[{}]", said.join(", "))
        }
        Py::Dict(items) => {
            let said: Vec<String> = items
                .iter()
                .map(|(key, item)| format!("{}: {}", repr_text(key), repr_of(item)))
                .collect();
            format!("{{{}}}", said.join(", "))
        }
    }
}

/// `repr` of a `str`: its quotes, its escapes, and what prints as itself (`str.isprintable`).
fn repr_text(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            ' '..='~' => out.push(c),
            c if !c.is_ascii() && mentis_record::pyunicode::isprintable(c) => out.push(c),
            c if u32::from(c) <= 0xff => out.push_str(&format!("\\x{:02x}", u32::from(c))),
            c if u32::from(c) <= 0xffff => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push_str(&format!("\\U{:08x}", u32::from(c))),
        }
    }
    out.push(quote);
    out
}

/// `text.lower()`, or Python's to say.
pub(crate) fn lowered(text: &str) -> Result<String, OpError> {
    python::lower(text).ok_or_else(|| python_says("words in newer letters"))
}
