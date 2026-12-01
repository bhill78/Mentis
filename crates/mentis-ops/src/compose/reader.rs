//! What the composer reads of the record, each fact once.
//!
//! Python's `compose` asks `read`, `stands`, `links` and `current_definition` an item at a time.
//! This asks the same questions of the same rows and keeps each answer for the composition it is
//! building, so material that is placed, named and carried at once is read once. Every statement is
//! keyed by the ids the composition names (a Conversation, a Persona, the material placed or named);
//! none walks unrelated history.

use std::collections::{BTreeMap, HashMap, HashSet};

use mentis_record::{Flow, Id, Param, ReadScope};
use mentis_rules::{Standing, standing_many};

use crate::pyjson::{Py, loads};
use crate::vocabulary::{KindDefinition, Vocabulary};
use crate::window::reads::{self, text};
use crate::{OpError, python};

const ENTRIES: &str = "SELECT id,family,def_name,body,link_relation,link_from,\
     attributed_to FROM entry WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const LINKS_TO: &str = "SELECT id,link_from,link_to,body,recorded_at FROM entry \
     WHERE link_relation IS NOT NULL AND link_relation = ?1 \
       AND link_to IN (SELECT value FROM json_each(?2)) ORDER BY seq";
const LINKS_FROM: &str = "SELECT id,link_from,link_to,body,recorded_at FROM entry \
     WHERE link_relation IS NOT NULL AND link_relation = ?1 \
       AND link_from IN (SELECT value FROM json_each(?2)) ORDER BY seq";
const WHOLE_BRAIN: &str = "SELECT id FROM entry WHERE +family = 'entry' \
     AND def_name = 'whole-brain' AND link_relation IS NULL ORDER BY seq";

pub const STATEMENTS: &[&str] = &[ENTRIES, LINKS_TO, LINKS_FROM, WHOLE_BRAIN];

pub(crate) fn not_owned(why: &str) -> OpError {
    OpError::NotOwned {
        why: format!("composition: {why}"),
    }
}

/// One entry, as `corpus.read` gives it.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub id: String,
    pub family: String,
    pub kind: Option<String>,
    pub body: Py,
    pub link_from: Option<String>,
    pub is_link: bool,
    pub attributed_to: Option<String>,
}

impl Entry {
    /// `_kind_of`.
    pub fn kind_of(&self) -> &str {
        self.kind
            .as_deref()
            .filter(|k| !k.is_empty())
            .unwrap_or("entry")
    }

    /// `is_node`.
    pub fn is_node(&self) -> bool {
        self.family == "entry" && !self.is_link
    }

    /// `_is(entry, kind)`.
    pub fn is(&self, kind: &str) -> bool {
        self.family == "entry" && self.kind.as_deref() == Some(kind)
    }

    pub fn is_deletion(&self) -> bool {
        self.is_node() && self.kind.as_deref() == Some("deletion")
    }
}

/// One link, with its body.
#[derive(Clone, Debug)]
pub(crate) struct Link {
    pub id: String,
    pub from: String,
    pub to: String,
    pub body: Py,
    pub recorded_at: f64,
}

/// `current_of`.
#[derive(Clone, Debug)]
pub(crate) struct Current {
    pub entry: Option<String>,
    pub stands: bool,
    pub why: Option<&'static str>,
    pub superseded: bool,
}

pub(crate) struct Reader<'a> {
    pub scope: &'a mut dyn ReadScope,
    entries: HashMap<String, Option<Entry>>,
    standing: HashMap<String, Standing>,
    kinds: Option<BTreeMap<String, KindDefinition>>,
    whole: Option<Vec<String>>,
    aliases: HashMap<String, String>,
}

impl<'a> Reader<'a> {
    pub fn new(scope: &'a mut dyn ReadScope) -> Self {
        Reader {
            scope,
            entries: HashMap::new(),
            standing: HashMap::new(),
            kinds: None,
            whole: None,
            aliases: HashMap::new(),
        }
    }

    /// Read what is not held yet.
    pub fn load(&mut self, ids: &[String]) -> Result<(), OpError> {
        let missing: Vec<&str> = ids
            .iter()
            .filter(|id| !self.entries.contains_key(*id))
            .map(String::as_str)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let list = mentis_rules::id_list(missing.iter().copied());
        let mut raw = Vec::new();
        self.scope
            .query(ENTRIES, &[Param::Text(&list)], &mut |row| {
                raw.push((
                    text(row, 0)?.unwrap_or_default(),
                    text(row, 1)?.unwrap_or_default(),
                    text(row, 2)?,
                    text(row, 3)?,
                    text(row, 4)?,
                    text(row, 5)?,
                    text(row, 6)?,
                ));
                Ok(Flow::Continue)
            })?;
        for id in &missing {
            self.entries.insert((*id).to_owned(), None);
        }
        for (id, family, kind, body, relation, from, attributed_to) in raw {
            let body = match body.as_deref() {
                None => Py::None,
                Some(raw) => crate::erased_shape(
                    kind.as_deref(),
                    raw,
                    loads(raw).ok_or_else(|| not_owned("a body that is not JSON"))?,
                ),
            };
            self.entries.insert(
                id.clone(),
                Some(Entry {
                    id,
                    family,
                    kind,
                    body,
                    link_from: from,
                    is_link: relation.is_some(),
                    attributed_to,
                }),
            );
        }
        Ok(())
    }

    pub fn entry(&mut self, id: &str) -> Result<Option<Entry>, OpError> {
        if !self.entries.contains_key(id) {
            self.load(&[id.to_owned()])?;
        }
        Ok(self.entries.get(id).cloned().flatten())
    }

    /// `corpus.stands` of each, kept.
    pub fn stand(&mut self, ids: &[String]) -> Result<(), OpError> {
        let missing: Vec<Id> = ids
            .iter()
            .filter(|id| !self.standing.contains_key(*id))
            .cloned()
            .collect::<HashSet<_>>()
            .into_iter()
            .map(Id)
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        for (id, standing) in standing_many(self.scope, &missing, None)? {
            self.standing.insert(id.0, standing);
        }
        Ok(())
    }

    /// `(stands, superseded_by is not empty)`.
    pub fn stands(&mut self, id: &str) -> Result<(bool, bool), OpError> {
        self.stand(&[id.to_owned()])?;
        Ok(self
            .standing
            .get(id)
            .map(|s| (s.stands, !s.superseded_by.is_empty()))
            .unwrap_or((false, false)))
    }

    pub fn superseded_by(&mut self, id: &str) -> Result<Vec<String>, OpError> {
        self.stand(&[id.to_owned()])?;
        Ok(self
            .standing
            .get(id)
            .map(|s| s.superseded_by.iter().map(|id| id.0.clone()).collect())
            .unwrap_or_default())
    }

    /// `"superseded"` or `"not established"`, for what does not stand.
    pub fn why_not(&mut self, id: &str) -> Result<Option<&'static str>, OpError> {
        let (stands, superseded) = self.stands(id)?;
        Ok(if stands {
            None
        } else if superseded {
            Some("superseded")
        } else {
            Some("not established")
        })
    }

    fn links(
        &mut self,
        sql: &'static str,
        relation: &str,
        ids: &[&str],
    ) -> Result<Vec<Link>, OpError> {
        let mut raw = Vec::new();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let list = mentis_rules::id_list(ids.iter().copied());
        self.scope.query(
            sql,
            &[Param::Text(relation), Param::Text(&list)],
            &mut |row| {
                raw.push((
                    text(row, 0)?.unwrap_or_default(),
                    text(row, 1)?.unwrap_or_default(),
                    text(row, 2)?.unwrap_or_default(),
                    text(row, 3)?,
                    reads::as_f64(&reads::number(row, 4)?),
                ));
                Ok(Flow::Continue)
            },
        )?;
        raw.into_iter()
            .map(|(id, from, to, body, recorded_at)| {
                let body = match body.as_deref() {
                    None => Py::None,
                    Some(body) => {
                        loads(body).ok_or_else(|| not_owned("a link body that is not JSON"))?
                    }
                };
                Ok(Link {
                    id,
                    from,
                    to,
                    body,
                    recorded_at,
                })
            })
            .collect()
    }

    /// `corpus.links(relation=, to=)`, in append order.
    pub fn links_to(&mut self, relation: &str, to: &[&str]) -> Result<Vec<Link>, OpError> {
        self.links(LINKS_TO, relation, to)
    }

    /// `corpus.links(relation=, frm=)`, in append order.
    pub fn links_from(&mut self, relation: &str, from: &[&str]) -> Result<Vec<Link>, OpError> {
        self.links(LINKS_FROM, relation, from)
    }

    /// `_links_now`: the links nothing has ended.
    pub fn in_force(&mut self, links: Vec<Link>) -> Result<Vec<Link>, OpError> {
        let ids: Vec<&str> = links.iter().map(|link| link.id.as_str()).collect();
        let ended = mentis_rules::ended(self.scope, &ids)?;
        Ok(links
            .into_iter()
            .filter(|link| !ended.contains(&link.id))
            .collect())
    }

    pub fn kinds(&mut self) -> Result<&BTreeMap<String, KindDefinition>, OpError> {
        if self.kinds.is_none() {
            self.kinds = Some(Vocabulary::read(self.scope)?.kinds()?);
        }
        Ok(self.kinds.as_ref().unwrap())
    }

    /// `knowing_of`.
    pub fn knowing(&mut self, kind: &str) -> Result<Option<String>, OpError> {
        match self.kinds()?.get(kind) {
            Some(definition) => definition.knowing.string(),
            None => Ok(None),
        }
    }

    /// `_supplied_as`.
    pub fn supplied_as(&mut self, kind: &str) -> Result<Option<&'static str>, OpError> {
        Ok(match self.knowing(kind)?.as_deref() {
            Some("that") => Some("knowledge"),
            Some("how") => Some("governance"),
            _ => None,
        })
    }

    /// `rendering_of`: the fields and form the Kind's current definition declares.
    pub fn rendering(&mut self, kind: &str) -> Result<(Vec<String>, Py), OpError> {
        let Some(definition) = self.kinds()?.get(kind) else {
            return Ok((Vec::new(), Py::Dict(Vec::new())));
        };
        let fields = match loads(definition.fields.text()) {
            Some(Py::List(items)) => items
                .into_iter()
                .map(|item| match item {
                    Py::Str(name) => Ok(name),
                    _ => Err(not_owned("a declared field whose name is not text")),
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(other) if !other.truthy() => Vec::new(),
            _ => return Err(not_owned("declared fields that are not a list")),
        };
        let form = loads(definition.form.text())
            .filter(Py::truthy)
            .unwrap_or_else(|| Py::Dict(Vec::new()));
        Ok((fields, form))
    }

    /// `whole_brain_ids`, sorted.
    pub fn whole_brain(&mut self) -> Result<Vec<String>, OpError> {
        if self.whole.is_none() {
            let mut whole = Vec::new();
            self.scope.query(WHOLE_BRAIN, &[], &mut |row| {
                whole.push(text(row, 0)?.unwrap_or_default());
                Ok(Flow::Continue)
            })?;
            whole.sort();
            self.whole = Some(whole);
        }
        Ok(self.whole.clone().unwrap())
    }

    /// `placed_procedural`: what is placed there now and whose Kind directs work, by id.
    pub fn placed_procedural(&mut self, at: &str) -> Result<Vec<Entry>, OpError> {
        let links = self.links_to("scoped-to", &[at])?;
        let links = self.in_force(links)?;
        let mut ids: Vec<String> = links.into_iter().map(|link| link.from).collect();
        ids.sort();
        ids.dedup();
        self.load(&ids)?;
        let mut out = Vec::new();
        for id in ids {
            let Some(entry) = self.entry(&id)? else {
                continue;
            };
            if entry.is_node() && self.knowing(entry.kind_of())?.as_deref() == Some("how") {
                out.push(entry);
            }
        }
        Ok(out)
    }

    /// `current_of`.
    pub fn current_of(&mut self, reference: &str) -> Result<Current, OpError> {
        let held = if reference.is_empty() {
            None
        } else {
            self.entry(reference)?
        };
        if held.is_none() {
            return Ok(Current {
                entry: None,
                stands: false,
                why: Some("not in this record"),
                superseded: false,
            });
        }
        let lines = mentis_rules::lines_of(self.scope, &[Id(reference.to_owned())])?;
        let line = lines
            .get(&Id(reference.to_owned()))
            .ok_or_else(|| not_owned("a line that moved while it was read"))?;
        if line.deletion.is_some() {
            return Ok(Current {
                entry: None,
                stands: false,
                why: Some("deleted"),
                superseded: false,
            });
        }
        let now = line
            .versions
            .last()
            .map(|entry| entry.id.clone())
            .unwrap_or_else(|| reference.to_owned());
        let (stands, _) = self.stands(&now)?;
        Ok(Current {
            superseded: now != reference,
            entry: Some(now),
            stands,
            why: if stands {
                None
            } else {
                Some("not established")
            },
        })
    }

    /// Whether any line leading on from this entry ends in a deletion (`deletion_of`, then
    /// `line_deletion`), or the entry is itself a deletion's record or link: `inert_refusal`.
    pub fn inert(&mut self, id: &str) -> Result<bool, OpError> {
        let Some(entry) = self.entry(id)? else {
            return Ok(false);
        };
        if entry.is_deletion() {
            return Ok(true);
        }
        if let Some(from) = entry.link_from.as_deref().filter(|from| !from.is_empty()) {
            if self.entry(from)?.is_some_and(|source| source.is_deletion()) {
                return Ok(true);
            }
        }
        if !entry.is_node() {
            return Ok(false);
        }
        if entry.kind.as_deref() == Some("anchor") {
            return Err(not_owned("material that draws on an anchor"));
        }
        let mut seen: HashSet<String> = HashSet::from([id.to_owned()]);
        let mut todo = vec![id.to_owned()];
        while let Some(current) = todo.pop() {
            for next in self.superseded_by(&current)? {
                if !seen.insert(next.clone()) {
                    continue;
                }
                match self.entry(&next)? {
                    Some(record) if record.is_deletion() => return Ok(true),
                    Some(_) => todo.push(next),
                    None => {}
                }
            }
        }
        Ok(false)
    }

    /// `Conversations.alias`: a Participant's current alias; anything else as itself.
    pub fn alias(&mut self, id: &str) -> Result<String, OpError> {
        if let Some(held) = self.aliases.get(id) {
            return Ok(held.clone());
        }
        let found = crate::views::aliases(self.scope, &[id.to_owned()])?;
        let alias = found.get(id).cloned().unwrap_or_else(|| id.to_owned());
        self.aliases.insert(id.to_owned(), alias.clone());
        Ok(alias)
    }
}

/// A body's field as text: absent and null are `None`; anything that is not text is Python's.
pub(crate) fn text_of(body: &Py, field: &str) -> Result<Option<String>, OpError> {
    match body.get(field) {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(value)) => Ok(Some(value.clone())),
        Some(_) => Err(not_owned(&format!("a `{field}` that is not text"))),
    }
}

/// `str(value)` for the values whose Python spelling is exact here.
pub(crate) fn python_str(value: &Py) -> Result<String, OpError> {
    match value {
        Py::None => Ok("None".to_owned()),
        Py::Bool(true) => Ok("True".to_owned()),
        Py::Bool(false) => Ok("False".to_owned()),
        Py::Int(value) | Py::Str(value) => Ok(value.clone()),
        Py::Float(_) | Py::List(_) | Py::Dict(_) => python_repr(value),
    }
}

/// `repr(value)`: what `str` says of a list or an object, and of what is inside one.
fn python_repr(value: &Py) -> Result<String, OpError> {
    let words = || not_owned("structured words Python has to render");
    Ok(match value {
        Py::Str(text) => repr(text).ok_or_else(words)?,
        Py::Float(value) if value.is_nan() => "nan".to_owned(),
        Py::Float(value) if value.is_infinite() => {
            if *value > 0.0 { "inf" } else { "-inf" }.to_owned()
        }
        Py::Float(value) => crate::pyjson::float_repr(*value),
        Py::List(items) => {
            let said = items
                .iter()
                .map(python_repr)
                .collect::<Result<Vec<_>, _>>()?;
            format!("[{}]", said.join(", "))
        }
        Py::Dict(items) => {
            let mut said = Vec::with_capacity(items.len());
            for (key, item) in items {
                said.push(format!(
                    "{}: {}",
                    repr(key).ok_or_else(words)?,
                    python_repr(item)?
                ));
            }
            format!("{{{}}}", said.join(", "))
        }
        Py::None | Py::Bool(_) | Py::Int(_) => python_str(value)?,
    })
}

/// `str(value or "").strip()`.
pub(crate) fn stripped_or_empty(value: Option<&Py>) -> Result<String, OpError> {
    match value {
        Some(value) if value.truthy() => Ok(python::strip(&python_str(value)?).to_owned()),
        _ => Ok(String::new()),
    }
}

/// `repr(text)` of a `str`, where its Python spelling is exact here: ASCII with the usual escapes,
/// and other characters that are plainly printable. `None` leaves the words to Python.
pub(crate) fn repr(text: &str) -> Option<String> {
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
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c if c.is_ascii() => out.push(c),
            c if c.is_alphanumeric() => out.push(c),
            _ => return None,
        }
    }
    out.push(quote);
    Some(out)
}
