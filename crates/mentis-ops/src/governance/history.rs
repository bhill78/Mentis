//! `/api/governance/*`'s reads, `mentis/conversation/governance.py`: one item's history and
//! standing, how material could reach anybody, what delivery records name, the four history
//! questions and what changed since somebody last looked. Reads only; nothing here scores.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use mentis_record::{Flow, Id, Param, ReadScope, Value};
use mentis_rules::{Standing, standing_many};

use crate::acts::Act;
use crate::pyjson::{Py, dict, loads};
use crate::stored::python_says;
use crate::vocabulary::standing_state;
use crate::window::Window;
use crate::window::collections::PyRow;
use crate::window::reads::{number, text};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, act_columns, python};

use super::answer;
use super::delivered::{Delivery, Named};
use super::facts::{self, SCOPED_TO};
use super::records::{Entry, Records};

const OF_EXECUTION: &str = "SELECT id, participant, runtime, conversation, mechanism, at, \
     behavioural_sources FROM delivery WHERE execution = ?1 ORDER BY seq";

const ACTS_OF: &str = concat!(
    "SELECT ",
    act_columns!(),
    ", seq FROM operational WHERE act = ?1 ORDER BY seq"
);

const ACTS_IN: &str = concat!(
    "SELECT ",
    act_columns!(),
    ", seq FROM operational WHERE conversation = ?1 AND +act = ?2 ORDER BY seq"
);

const ARRIVALS: &str = concat!(
    "SELECT ",
    act_columns!(),
    ", seq FROM operational WHERE actor = ?1 AND +act = 'governance-arrived' ORDER BY seq"
);

/// A run's start, sent receipt and end, by its execution (`_observed`).
const RUN_ACTS: &str = concat!(
    "SELECT ",
    act_columns!(),
    ", seq FROM operational WHERE execution = ?1 AND +act IN ('execution-started', \
     'prompt-sent', 'result-returned', 'delivery-failed') ORDER BY seq"
);

pub const STATEMENTS: &[&str] = &[OF_EXECUTION, ACTS_OF, ACTS_IN, ARRIVALS, RUN_ACTS];

/// `_STORED_LEVEL`: what a delivery row stores of its level and rendering, shown as stored.
const STORED_LEVEL: [&str; 7] = [
    "level",
    "level_why",
    "condition",
    "met_by",
    "rendered_chars",
    "rendered_sha256",
    "group",
];

/// `PAYLOAD_PROVES`.
const PAYLOAD_PROVES: &str = "the digest of the exact text handed to the runtime's transport: it \
     proves equality to a separately obtained copy, not that the runtime received, kept or read it";

/// `GOVERNANCE_ACTS`.
const GOVERNANCE_ACTS: [&str; 10] = [
    "material-proposed",
    "material-placed",
    "placement-ended",
    "supersession-proposed",
    "material-established",
    "material-superseded",
    "material-disputed",
    "dispute-set-aside",
    "material-revised",
    "material-edited",
];
const GOVERNANCE_ACTS_TAIL: &str = "material-deleted";

fn governance_acts() -> impl Iterator<Item = &'static str> {
    GOVERNANCE_ACTS.into_iter().chain([GOVERNANCE_ACTS_TAIL])
}

const PERSONA_SCOPE: &str = "invocation:persona";
const NAMED_SCOPE: &str = "invocation:named";
/// `PROPOSALS_READ_LIMIT`.
const PROPOSALS_LIMIT: usize = 50;
/// `what_changed`'s `limit`.
const CHANGES_LIMIT: usize = 500;
const GROUPS: [&str; 7] = [
    "persona_selected",
    "named",
    "placed",
    "supplied",
    "orientation",
    "request",
    "other",
];
const CONFERS: &str = "nothing. Every predecessor named here stands exactly as it stood; only an \
     owner establishing a successor replaces anything, and that writes its own link.";

/// Which read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    History,
    Standing,
    Disputes,
    Applies,
    Conditions,
    Execution,
    Deliveries,
    Questions,
    Since,
}

/// As sent.
#[derive(Clone)]
pub struct GovernanceArgs {
    pub ask: Ask,
    /// Every name and value of the query, in the order sent, blanks left out.
    pub query: Vec<(String, String)>,
    pub window: Arc<Window>,
}

impl GovernanceArgs {
    fn one(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    }

    fn all(&self, name: &str) -> Vec<String> {
        self.query
            .iter()
            .filter(|(field, _)| field == name)
            .map(|(_, value)| value.clone())
            .collect()
    }

    /// `float(value)` of a time sent: `None` where it isn't plainly a number.
    fn time(&self, name: &str) -> Result<Option<f64>, OpError> {
        let Some(raw) = self.one(name) else {
            return Ok(None);
        };
        let plain = raw.bytes().any(|b| b.is_ascii_digit())
            && raw.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && raw.bytes().filter(|b| *b == b'.').count() <= 1;
        plain
            .then(|| raw.parse().ok())
            .flatten()
            .map(Some)
            .ok_or_else(|| python_says("a time Python has to read"))
    }
}

fn error(words: &str, more: Vec<(&str, Py)>) -> Py {
    let mut out = vec![("error".to_owned(), Py::str(words))];
    out.extend(more.into_iter().map(|(key, value)| (key.to_owned(), value)));
    Py::Dict(out)
}

fn strings<I: IntoIterator<Item = S>, S: Into<String>>(items: I) -> Py {
    Py::List(items.into_iter().map(Py::str).collect())
}

/// `corpus.stands`'s dict.
fn standing_py(standing: &Standing) -> Vec<(String, Py)> {
    let ids = |ids: &[Id]| strings(ids.iter().map(|id| id.0.clone()));
    vec![
        ("entry".to_owned(), Py::str(&standing.entry.0)),
        ("stands".to_owned(), Py::Bool(standing.stands)),
        ("established_by".to_owned(), ids(&standing.established_by)),
        ("superseded_by".to_owned(), ids(&standing.superseded_by)),
        (
            "incoming".to_owned(),
            Py::Dict(
                standing
                    .incoming
                    .iter()
                    .map(|(relation, found)| (relation.clone(), ids(found)))
                    .collect(),
            ),
        ),
    ]
}

fn unknown_payload() -> Py {
    dict([
        ("known", Py::Bool(false)),
        (
            "why",
            Py::str(
                "the entries are immutable and can be read exactly as they were; how they were \
                 assembled into the payload is not kept. Unknown.",
            ),
        ),
    ])
}

fn unknown_model() -> Py {
    dict([
        ("known", Py::Bool(false)),
        (
            "why",
            Py::str(
                "no delivery record carries a model. Unknown, and not 'not recorded' by any other \
                 record's account.",
            ),
        ),
    ])
}

/// `_how`: which way a source reached, from the scope and kind the composition recorded.
fn how(scope: &str, kind: &str) -> Result<(&'static str, String), OpError> {
    let said = |group, why: &str| Ok((group, why.to_owned()));
    if scope == PERSONA_SCOPE {
        return said(
            "persona_selected",
            "selected as the Persona for this execution",
        );
    }
    if scope == NAMED_SCOPE {
        return said("named", "named explicitly for this invocation");
    }
    if scope == "whole-brain" {
        return said(
            "placed",
            "durable material placed on the whole Brain, which reaches every Conversation and \
             Brain-scope work",
        );
    }
    if scope.starts_with("persona:") {
        return said(
            "placed",
            "carried by the Persona this execution operated as: material placed on that Persona",
        );
    }
    if scope == "brain" || kind.ends_with("orientation") {
        return said("orientation", "compact orientation, computed at the time");
    }
    if kind == "request" {
        return said("request", "what was being asked");
    }
    if scope.starts_with("conversation:") {
        return said("placed", "durable material placed at that conversation");
    }
    if scope == "invocation" {
        return said("supplied", "supplied for this execution only");
    }
    let shown = python::repr(scope).ok_or_else(|| python_says("a scope Python has to show"))?;
    Ok(("other", format!("recorded with scope {shown}")))
}

/// A source's `name` as `s.get(name) or ""` reads it.
fn word<'a>(source: &'a Py, name: &str) -> Result<&'a str, OpError> {
    match source.get(name) {
        Some(Py::Str(word)) => Ok(word),
        Some(value) if value.truthy() => Err(python_says("a source this can't read")),
        _ => Ok(""),
    }
}

struct Governance<'a, 'w> {
    rec: Records<'a>,
    window: &'w Window,
}

impl Governance<'_, '_> {
    fn held(&mut self, entry: Option<&str>) -> Result<Option<Rc<Entry>>, OpError> {
        match entry {
            Some(entry) if !entry.is_empty() => self.rec.entry(entry),
            _ => Ok(None),
        }
    }

    fn which_item(&self, entry: Option<&str>) -> Py {
        error(
            "which item? name an entry this record holds",
            vec![("entry", Py::opt_str(entry))],
        )
    }

    fn whole_brain(&mut self) -> Result<HashSet<String>, OpError> {
        Ok(self
            .rec
            .of_kind("whole-brain")?
            .iter()
            .map(|entry| entry.id.clone())
            .collect())
    }

    /// `disputes_of`'s rows, whole.
    fn disputes(&mut self, id: &str) -> Result<Vec<Py>, OpError> {
        facts::dispute_rows(&mut self.rec, id)
    }

    /// `governance.proposed_supersessions`, unlimited but by the spine's own cap.
    fn proposed(&mut self, id: &str, relation: Option<&str>) -> Result<Py, OpError> {
        let Some(relation) = relation else {
            return Ok(Py::None);
        };
        let mut sides = Vec::new();
        for (links, to) in [
            (self.rec.to_by(relation, id)?, true),
            (self.rec.from_by(relation, id)?, false),
        ] {
            let ids: Vec<&str> = links.iter().map(|link| link.id.as_str()).collect();
            self.rec.stand(&ids)?;
            let mut kept: Vec<&Rc<Entry>> = Vec::new();
            let mut withdrawn = 0u64;
            for link in &links {
                if self.rec.stands(&link.id)?.superseded_by.is_empty() {
                    kept.push(link);
                } else {
                    withdrawn += 1;
                }
            }
            kept.sort_by(|a, b| b.recorded_at.total_cmp(&a.recorded_at));
            let total = kept.len();
            let mut items = Vec::new();
            for link in kept.into_iter().take(PROPOSALS_LIMIT) {
                let other = if to { link.source() } else { link.target() };
                let (kind, words) = facts::kind_and_words(&mut self.rec, other)?;
                let standing = self.rec.stands(other)?;
                let by_alias = self.rec.shown_alias(link.attributed_to.as_deref())?;
                items.push(dict([
                    ("entry", Py::str(other)),
                    ("link", Py::str(&link.id)),
                    ("reason", link.field("reason")?),
                    ("attributed_to", Py::opt_str(link.attributed_to.as_deref())),
                    ("written_by", Py::opt_str(link.written_by.as_deref())),
                    ("at", link.at.clone()),
                    ("kind", Py::opt_str(kind.as_deref())),
                    ("summary", Py::opt_str(words.as_deref())),
                    ("by_alias", by_alias),
                    ("stands", Py::Bool(standing.stands)),
                    ("state", Py::str(standing_state(&standing))),
                ]));
            }
            sides.push(dict([
                ("items", Py::List(items)),
                ("total", Py::int(total)),
                ("omitted", Py::int(total.saturating_sub(PROPOSALS_LIMIT))),
                ("withdrawn", Py::int(withdrawn)),
            ]));
        }
        let predecessors = sides.pop().unwrap_or(Py::None);
        let successors = sides.pop().unwrap_or(Py::None);
        Ok(dict([
            ("entry", Py::str(id)),
            ("relation", Py::str(relation)),
            ("successors", successors),
            ("predecessors", predecessors),
            ("confers", Py::str(CONFERS)),
        ]))
    }

    fn history(&mut self, args: &GovernanceArgs) -> Result<Py, OpError> {
        let asked = args.one("entry");
        if self.held(asked)?.is_none() {
            return Ok(self.which_item(asked));
        }
        let entry = asked.unwrap_or_default();
        let chain = mentis_rules::history_of(self.rec.scope, &Id(entry.to_owned()))?;
        let vocabulary = self.rec.vocabulary()?;
        let supersedes = vocabulary.superseding_relation()?;
        let proposal = vocabulary.proposal_relation()?;
        let mut timeline = Vec::new();
        for id in &chain {
            let Some(held) = self.rec.entry(id)? else {
                timeline.push(dict([("entry", Py::str(id)), ("missing", Py::Bool(true))]));
                continue;
            };
            let standing = self.rec.stands(id)?;
            let incoming = self.rec.links_to(id)?;
            let outgoing = self.rec.links_from(id)?;
            let mut established = Vec::new();
            for link in incoming.iter() {
                if standing.established_by.iter().any(|by| by.0 == link.id) {
                    established.push(facts::link_view(&mut self.rec, link)?);
                }
            }
            let brain_wide = self.whole_brain()?;
            let mut placed = Vec::new();
            for link in self.rec.from_by(SCOPED_TO, id)? {
                let mut row = facts::link_view(&mut self.rec, &link)?;
                row.set("whole_brain", Py::Bool(brain_wide.contains(link.target())));
                let ended = self.rec.stands(&link.id)?.superseded_by;
                row.set("ended_by", strings(ended.into_iter().map(|id| id.0)));
                placed.push(row);
            }
            let mut ended_by = Vec::new();
            for link in incoming.iter() {
                if link.relation.as_deref() == Some(&supersedes) {
                    ended_by.push(facts::link_view(&mut self.rec, link)?);
                }
            }
            let mut ended = Vec::new();
            for link in outgoing.iter() {
                if link.relation.as_deref() == Some(&supersedes) {
                    ended.push(facts::link_view(&mut self.rec, link)?);
                }
            }
            let disputes = self.disputes(id)?;
            let proposed = self.proposed(id, proposal.as_deref())?;
            timeline.push(dict([
                ("entry", Py::str(id)),
                ("kind", Py::opt_str(held.kind.as_deref())),
                ("body", held.body.clone()),
                ("at", held.at.clone()),
                ("attributed_to", Py::opt_str(held.attributed_to.as_deref())),
                ("written_by", Py::opt_str(held.written_by.as_deref())),
                ("state", Py::str(standing_state(&standing))),
                ("established", Py::List(established)),
                ("placed_at", Py::List(placed)),
                ("superseded_by", Py::List(ended_by)),
                ("supersedes", Py::List(ended)),
                ("disputes", Py::List(disputes)),
                ("proposed", proposed),
            ]));
        }
        Ok(dict([
            ("entry", Py::str(entry)),
            ("chain", strings(chain)),
            ("timeline", Py::List(timeline)),
            ("oldest_first", Py::Bool(true)),
            ("proposal_relation", Py::opt_str(proposal.as_deref())),
            ("proposals_readable", Py::Bool(proposal.is_some())),
        ]))
    }

    fn standing(&mut self, args: &GovernanceArgs) -> Result<Py, OpError> {
        let asked = args.one("entry");
        if self.held(asked)?.is_none() {
            return Ok(self.which_item(asked));
        }
        let entry = asked.unwrap_or_default();
        if args.one("as_at").is_none() {
            return Ok(error(
                "as at when? give a time, as the record stamps them",
                vec![("entry", Py::str(entry))],
            ));
        }
        let Some(when) = args.time("as_at")? else {
            return Err(python_says("a time Python has to read"));
        };
        let id = Id(entry.to_owned());
        let then = standing_many(self.rec.scope, std::slice::from_ref(&id), Some(when))?
            .remove(&id)
            .ok_or_else(|| python_says("a standing nothing read"))?;
        let now = self.rec.stands(entry)?;
        let said = |standing: &Standing| {
            let mut out = standing_py(standing);
            out.push(("state".to_owned(), Py::str(standing_state(standing))));
            Py::Dict(out)
        };
        Ok(dict([
            ("entry", Py::str(entry)),
            ("as_at", Py::Float(when)),
            ("then", said(&then)),
            ("now", said(&now)),
            (
                "changed",
                Py::Bool(standing_state(&then) != standing_state(&now)),
            ),
        ]))
    }

    fn disputed(&mut self, args: &GovernanceArgs) -> Result<Py, OpError> {
        let asked = args.one("entry");
        if self.held(asked)?.is_none() {
            return Ok(self.which_item(asked));
        }
        let entry = asked.unwrap_or_default();
        let standing = self.rec.stands(entry)?;
        let disputes = self.disputes(entry)?;
        Ok(dict([
            ("entry", Py::str(entry)),
            ("disputes", Py::List(disputes)),
            ("stands", Py::Bool(standing.stands)),
            ("state", Py::str(standing_state(&standing))),
            (
                "coexist",
                Py::str(
                    "a dispute revokes nothing. Disputed and standing are two facts, and both can \
                     be true.",
                ),
            ),
        ]))
    }

    /// `_material`: every entry of every Kind these reads walk, standing or not.
    fn material(&mut self) -> Result<Vec<Rc<Entry>>, OpError> {
        let order = self.rec.vocabulary()?.declared_order()?;
        let kinds = self.rec.kinds()?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for name in order {
            let Some(definition) = kinds.get(&name) else {
                continue;
            };
            if definition.knowing.string()?.as_deref() != Some("how")
                && !definition.standing_apt.is_true()
            {
                continue;
            }
            for entry in self.rec.of_kind(&name)? {
                if seen.insert(entry.id.clone()) {
                    out.push(entry);
                }
            }
        }
        Ok(out)
    }

    /// `_name_of`.
    fn name_of(&mut self, id: &str) -> Result<Py, OpError> {
        match self.rec.entry(id)? {
            Some(entry) => entry.field("name"),
            None => Ok(Py::None),
        }
    }

    fn applies(&mut self, args: &GovernanceArgs) -> Result<Py, OpError> {
        let mut ids = args.all("entry");
        if ids.is_empty() {
            let material = self.material()?;
            let every: Vec<String> = material.iter().map(|entry| entry.id.clone()).collect();
            self.rec.stand(&every)?;
            for id in every {
                if self.rec.stands(&id)?.stands {
                    ids.push(id);
                }
            }
        }
        let personas: HashSet<String> = self
            .rec
            .of_kind("persona")?
            .iter()
            .map(|entry| entry.id.clone())
            .collect();
        let brain_wide = self.whole_brain()?;
        self.rec.load(&ids)?;
        self.rec.load_from(&ids)?;
        let kinds = self.rec.kinds()?;
        let mut rows = Vec::new();
        let (mut placed_count, mut persona_count, mut named_count) = (0u64, 0u64, 0u64);
        for id in &ids {
            let placed = facts::placements_now(&mut self.rec, id)?;
            let everywhere = placed.iter().any(|p| brain_wide.contains(p));
            let kind = self.rec.entry(id)?.and_then(|entry| entry.kind.clone());
            let directs = self.rec.knowing(kind.as_deref())?.as_deref() == Some("how");
            let on_any: Vec<&String> = placed.iter().filter(|p| personas.contains(*p)).collect();
            let elsewhere = placed.iter().any(|p| !personas.contains(p));
            let mut on = Vec::new();
            let mut idle = Vec::new();
            for persona in on_any {
                if self.rec.stands(persona)?.stands {
                    on.push(persona.clone());
                } else {
                    idle.push(persona.clone());
                }
            }
            let mut carried = Vec::new();
            for persona in &on {
                let name = self.name_of(persona)?;
                carried.push((persona.clone(), name));
            }
            let named = |name: &Py, id: &str| -> Result<String, OpError> {
                match name {
                    Py::Str(name) if !name.is_empty() => Ok(name.clone()),
                    name if !name.truthy() => Ok(id.to_owned()),
                    _ => Err(python_says("a Persona's name that isn't text")),
                }
            };
            let (way, why) = if !idle.is_empty() && directs && on.is_empty() && !elsewhere {
                let mut names = Vec::new();
                for persona in &idle {
                    let name = self.name_of(persona)?;
                    names.push(named(&name, persona)?);
                }
                (
                    "when_named",
                    format!(
                        "placed on Persona {}, which does not stand, so it carries this to nobody; \
                         it reaches an execution only when named for that invocation",
                        names.join(", ")
                    ),
                )
            } else if !on.is_empty() && directs {
                let mut names = Vec::new();
                for (persona, name) in &carried {
                    names.push(named(name, persona)?);
                }
                let mut why = format!(
                    "carried by Persona {}: placed on that Persona, and its Kind declares that its \
                     material directs how work is done, so it reaches an execution operating as \
                     that Persona",
                    names.join(", ")
                );
                if elsewhere {
                    why.push_str("; it is also placed ");
                    why.push_str(if everywhere {
                        "on the whole Brain"
                    } else {
                        "at a conversation"
                    });
                    why.push_str(", and reaches everybody acting there");
                }
                ("placed", why)
            } else if !placed.is_empty() && directs && everywhere {
                (
                    "placed",
                    "placed on the whole Brain, and its Kind declares that its material directs \
                     how work is done, so it reaches everybody acting in every Conversation and at \
                     Brain scope"
                        .to_owned(),
                )
            } else if !placed.is_empty() && directs {
                (
                    "placed",
                    "placed at a conversation, and its Kind declares that its material directs how \
                     work is done, so it reaches everybody acting there"
                        .to_owned(),
                )
            } else if personas.contains(id) {
                (
                    "by_persona",
                    "behavioural material a participant may be operating as; it reaches an \
                     execution that selected it"
                        .to_owned(),
                )
            } else if !placed.is_empty() {
                (
                    "when_named",
                    "placed, but its Kind does not declare that its material directs how work is \
                     done, so placement carries it to nobody; it reaches an execution only when \
                     named for that invocation"
                        .to_owned(),
                )
            } else {
                (
                    "when_named",
                    "nothing carries it; it reaches an execution only when named for that \
                     invocation"
                        .to_owned(),
                )
            };
            match way {
                "placed" => placed_count += 1,
                "by_persona" => persona_count += 1,
                _ => named_count += 1,
            }
            let truth_apt = match kind.as_deref().and_then(|kind| kinds.get(kind)) {
                Some(definition) => loads(definition.truth_apt.text())
                    .ok_or_else(|| python_says("a declaration this can't hold"))?,
                None => Py::None,
            };
            let mut row = vec![
                ("entry".to_owned(), Py::str(id)),
                ("kind".to_owned(), Py::opt_str(kind.as_deref())),
                ("applies".to_owned(), Py::str(way)),
                ("why".to_owned(), Py::Str(why)),
                ("placed_at".to_owned(), strings(placed.clone())),
                ("whole_brain".to_owned(), Py::Bool(everywhere)),
                (
                    "whole_brain_at".to_owned(),
                    strings(placed.iter().filter(|p| brain_wide.contains(*p)).cloned()),
                ),
                (
                    "carried_by".to_owned(),
                    Py::List(
                        carried
                            .into_iter()
                            .map(|(persona, name)| {
                                dict([("persona", Py::Str(persona)), ("name", name)])
                            })
                            .collect(),
                    ),
                ),
            ];
            if !idle.is_empty() {
                row.push(("on_personas_not_standing".to_owned(), strings(idle)));
            }
            row.push(("truth_apt".to_owned(), truth_apt));
            rows.push(Py::Dict(row));
        }
        let any = rows.len();
        Ok(dict([
            ("rows", Py::List(rows)),
            (
                "facets",
                dict([
                    ("any_way", Py::int(any)),
                    ("placed", Py::int(placed_count)),
                    ("by_persona", Py::int(persona_count)),
                    ("when_named", Py::int(named_count)),
                ]),
            ),
            (
                "limit",
                Py::str(
                    "what could reach an execution from where this material sits now. Not a record \
                     that anything did.",
                ),
            ),
        ]))
    }

    fn conditions(&mut self, args: &GovernanceArgs) -> Result<Py, OpError> {
        let ids = args.all("entry");
        if ids.is_empty() {
            return Ok(error("which items? name one or more `entry`", Vec::new()));
        }
        let found = self.window.delivered.naming(self.rec.scope, &ids)?;
        let every = self.window.delivered.records(self.rec.scope)?;
        let executions: HashSet<Option<&str>> = every
            .iter()
            .map(|delivery| delivery.execution.as_deref())
            .collect();
        let mut rows = Vec::new();
        for id in &ids {
            let named = found.get(id).map_or(&[][..], Vec::as_slice);
            let (mut any, mut persona, mut by_name) = (0u64, 0u64, 0u64);
            let mut seen: HashSet<Option<&str>> = HashSet::new();
            for one in named {
                for way in one.ways.iter() {
                    any += 1;
                    seen.insert(one.delivery.execution.as_deref());
                    match way.scope.as_str() {
                        Some(PERSONA_SCOPE) => persona += 1,
                        Some(NAMED_SCOPE) => by_name += 1,
                        _ => {}
                    }
                }
            }
            rows.push(dict([
                ("entry", Py::str(id)),
                ("records", Py::int(any)),
                ("selected_as_persona_in", Py::int(persona)),
                ("named_in", Py::int(by_name)),
                ("executions", Py::int(seen.len())),
                ("uncounted", Py::Bool(any == 0)),
                (
                    "why_uncounted",
                    if any == 0 {
                        Py::str("no delivery record names it")
                    } else {
                        Py::None
                    },
                ),
            ]));
        }
        Ok(dict([
            ("rows", Py::List(rows)),
            ("executions_with_records", Py::int(executions.len())),
            (
                "counts_are",
                Py::str(
                    "counts of delivery records. They say how often something was named, never how \
                     good it is and never that anybody read it.",
                ),
            ),
        ]))
    }

    fn execution(&mut self, args: &GovernanceArgs) -> Result<Py, OpError> {
        let Some(execution) = args.one("execution") else {
            return Ok(error("which execution? name one", Vec::new()));
        };
        struct Held {
            id: Option<String>,
            participant: Option<String>,
            runtime: Option<String>,
            conversation: Option<String>,
            mechanism: Option<String>,
            at: Py,
            sources: Option<String>,
        }
        let mut records = Vec::new();
        self.rec
            .scope
            .query(OF_EXECUTION, &[Param::Text(execution)], &mut |row| {
                records.push(Held {
                    id: text(row, 0)?,
                    participant: text(row, 1)?,
                    runtime: text(row, 2)?,
                    conversation: text(row, 3)?,
                    mechanism: text(row, 4)?,
                    at: number(row, 5)?,
                    sources: text(row, 6)?,
                });
                Ok(Flow::Continue)
            })?;
        let mut groups: Vec<Vec<Py>> = GROUPS.iter().map(|_| Vec::new()).collect();
        let mut total = 0u64;
        let mut persona = None;
        for record in &records {
            let sources = loads(record.sources.as_deref().unwrap_or("[]"))
                .ok_or_else(|| python_says("delivery sources this can't read"))?;
            let sources = match &sources {
                Py::List(items) => items.as_slice(),
                value if !value.truthy() => &[],
                _ => return Err(python_says("delivery sources that aren't a list")),
            };
            for source in sources {
                if !source.is_dict() {
                    return Err(python_says("a source that isn't an object"));
                }
                total += 1;
                let field = |name: &str| source.get(name).cloned().unwrap_or(Py::None);
                let (group, why) = how(word(source, "scope")?, word(source, "source_kind")?)?;
                let id = field("source_id");
                if persona.is_none()
                    && source.get("scope").and_then(Py::as_str) == Some(PERSONA_SCOPE)
                    && id.truthy()
                {
                    persona = Some(id.clone());
                }
                let mut row = vec![
                    ("source_kind".to_owned(), field("source_kind")),
                    ("source_id".to_owned(), id.clone()),
                    ("scope".to_owned(), field("scope")),
                    ("how".to_owned(), Py::str(group)),
                    ("why".to_owned(), Py::Str(why)),
                ];
                let also = field("also");
                if also.truthy() {
                    row.push(("also".to_owned(), also));
                }
                for name in STORED_LEVEL {
                    if let Some(value) = source.get(name) {
                        row.push((name.to_owned(), value.clone()));
                    }
                }
                let durable = id != Py::None;
                row.push(("durable".to_owned(), Py::Bool(durable)));
                row.push((
                    "text".to_owned(),
                    if durable {
                        Py::str("read it from the entry, which is immutable")
                    } else {
                        Py::None
                    },
                ));
                let at = GROUPS.iter().position(|g| *g == group).unwrap_or(6);
                groups[at].push(Py::Dict(row));
            }
        }
        let persona = persona_answer(!records.is_empty(), persona);
        let groups = Py::Dict(
            GROUPS
                .iter()
                .zip(groups)
                .map(|(name, rows)| ((*name).to_owned(), Py::List(rows)))
                .collect(),
        );
        let observed = self.observed(Some(execution))?;
        let Some(last) = records.last() else {
            let mut answer = dict([
                ("execution", Py::str(execution)),
                ("record", Py::str("absent")),
                ("groups", groups),
                ("sources", Py::int(0)),
                (
                    "why",
                    Py::str(
                        "no delivery record names this execution, so what it received is not held. \
                         That is absent, not empty.",
                    ),
                ),
                ("persona", persona),
            ]);
            for (name, value) in observed {
                answer.set(name, value);
            }
            return Ok(answer);
        };
        let mut answer = dict([
            ("execution", Py::str(execution)),
            (
                "record",
                Py::str(if total == 0 { "empty" } else { "present" }),
            ),
            (
                "records",
                Py::List(
                    records
                        .iter()
                        .map(|r| Py::opt_str(r.id.as_deref()))
                        .collect(),
                ),
            ),
            ("participant", Py::opt_str(last.participant.as_deref())),
            ("runtime", Py::opt_str(last.runtime.as_deref())),
            ("conversation", Py::opt_str(last.conversation.as_deref())),
            ("mechanism", Py::opt_str(last.mechanism.as_deref())),
            ("at", last.at.clone()),
            ("groups", groups),
            ("sources", Py::int(total)),
            (
                "why",
                if total == 0 {
                    Py::str(
                        "the delivery record lists no behavioural material, so this execution \
                         received none. That is empty, not absent.",
                    )
                } else {
                    Py::None
                },
            ),
            ("persona", persona),
        ]);
        for (name, value) in observed {
            answer.set(name, value);
        }
        Ok(answer)
    }

    /// `_observed`: what the record says was sent to the run of `execution` (delivery
    /// observability, A-1): `sent`, `rendered_payload`, `plan`, `retrieval` and `model`.
    fn observed(&mut self, execution: Option<&str>) -> Result<Vec<(&'static str, Py)>, OpError> {
        let acts = match execution.filter(|x| !x.is_empty()) {
            Some(execution) => self.acts(RUN_ACTS, &[Param::Text(execution)])?,
            None => Vec::new(),
        };
        let Some((start, _)) = acts.iter().rev().find(|(a, _)| a.is("execution-started")) else {
            return Ok(vec![
                ("sent", Py::str("unknown")),
                ("rendered_payload", unknown_payload()),
                ("plan", Py::None),
                ("retrieval", Py::None),
                ("model", unknown_model()),
            ]);
        };
        let mine = |a: &Act| a.caused_by.as_deref() == Some(start.id.as_str());
        let receipt = acts
            .iter()
            .rev()
            .map(|(a, _)| a)
            .find(|a| mine(a) && a.is("prompt-sent"));
        let end = acts
            .iter()
            .rev()
            .map(|(a, _)| a)
            .find(|a| mine(a) && (a.is("result-returned") || a.is("delivery-failed")));
        let detail_of = |a: Option<&Act>| -> Result<Py, OpError> {
            Ok(match a {
                Some(a) => loads(a.detail()?.text()).unwrap_or(Py::None),
                None => Py::None,
            })
        };
        let told = detail_of(receipt)?;
        let ended = detail_of(end)?;
        let started = detail_of(Some(start))?;
        let sent = if receipt.is_some() {
            "sent"
        } else if end.is_some()
            && ended
                .get("sent_digest")
                .and_then(|sent| sent.get("transport"))
                .and_then(Py::as_str)
                .is_some_and(|transport| matches!(transport, "refused" | "write-failed"))
        {
            "send-failed"
        } else if end.is_some() {
            "uncertain"
        } else {
            "planned"
        };
        let field = |value: &Py, name: &str| value.get(name).cloned().unwrap_or(Py::None);
        let payload = match receipt {
            Some(receipt) => {
                let mut sections: Vec<Py> = Vec::new();
                for span in told.get("manifest").and_then(Py::as_list).unwrap_or_default() {
                    if let Some(label) = span.get("label")
                        && !sections.contains(label)
                    {
                        sections.push(label.clone());
                    }
                }
                dict([
                    ("known", Py::Bool(true)),
                    ("payload", field(&told, "payload")),
                    ("sha256", field(&told, "sha256")),
                    ("bytes", field(&told, "bytes")),
                    ("chars", field(&told, "chars")),
                    ("sections", Py::List(sections)),
                    ("manifest_ok", field(&told, "manifest_ok")),
                    ("receipt", Py::str(&receipt.id)),
                    ("proves", Py::str(PAYLOAD_PROVES)),
                ])
            }
            None => unknown_payload(),
        };
        let plan = match started.get("delivery_plan") {
            Some(plan) if plan.is_dict() => {
                let components = plan
                    .get("components")
                    .and_then(Py::as_list)
                    .unwrap_or_default();
                let mut levels = [0u64; 3];
                for c in components {
                    match c.get("level").and_then(Py::as_str) {
                        Some("full") => levels[0] += 1,
                        Some("conditional") => levels[1] += 1,
                        Some("reference") => levels[2] += 1,
                        _ => {}
                    }
                }
                dict([
                    ("mode", field(plan, "mode")),
                    ("components", Py::int(components.len())),
                    (
                        "levels",
                        dict([
                            ("full", Py::int(levels[0])),
                            ("conditional", Py::int(levels[1])),
                            ("reference", Py::int(levels[2])),
                        ]),
                    ),
                    (
                        "withheld",
                        Py::int(
                            plan.get("withheld")
                                .and_then(Py::as_list)
                                .unwrap_or_default()
                                .len(),
                        ),
                    ),
                    ("conflicts", field(plan, "conflicts")),
                    ("knowledge_unread", field(plan, "knowledge_unread")),
                    ("cuts", field(plan, "cuts")),
                ])
            }
            _ => Py::None,
        };
        let retrieval = if end.is_some() {
            field(&ended, "retrieval")
        } else {
            dict([
                ("known", Py::Bool(false)),
                (
                    "why",
                    Py::str(
                        "the run has no end act: what it retrieved is written only at its end, so \
                         it is not held",
                    ),
                ),
            ])
        };
        let model = match told.get("model").filter(|model| model.truthy()) {
            Some(model) => dict([
                ("known", Py::Bool(true)),
                ("model", model.clone()),
                ("from", Py::str("prompt-sent")),
            ]),
            None => unknown_model(),
        };
        Ok(vec![
            ("sent", Py::str(sent)),
            ("rendered_payload", payload),
            ("plan", plan),
            ("retrieval", retrieval),
            ("model", model),
        ])
    }

    /// `deliveries_naming`, as the route answers it.
    fn naming(
        &mut self,
        asked: &[String],
        conversation: Option<&str>,
        limit: usize,
    ) -> Result<Naming, OpError> {
        let found = self.window.delivered.naming(self.rec.scope, asked)?;
        let every = self.window.delivered.records(self.rec.scope)?;
        let here = |delivery: &Delivery| {
            conversation.is_none_or(|c| delivery.conversation.as_deref() == Some(c))
        };
        let considered = every.iter().filter(|d| here(d)).count();
        let listing_nothing = every.iter().filter(|d| here(d) && d.sources == 0).count();
        // By record, and in each the items in the order its sources first name them.
        let mut matched: HashMap<i64, Vec<(usize, usize, Named)>> = HashMap::new();
        for (at, id) in asked.iter().enumerate() {
            for named in found.get(id).map_or(&[][..], Vec::as_slice) {
                if here(&named.delivery) {
                    matched.entry(named.delivery.seq).or_default().push((
                        named.ways.first().map_or(0, |way| way.index),
                        at,
                        named.clone(),
                    ));
                }
            }
        }
        let mut records: Vec<Vec<(usize, usize, Named)>> = matched.into_values().collect();
        for record in &mut records {
            record.sort_by_key(|(first, _, _)| *first);
        }
        // Newest first, and the later-written first among equal times.
        records.sort_by(|a, b| {
            let (a, b) = (&a[0].2.delivery, &b[0].2.delivery);
            let at = |d: &Delivery| crate::window::reads::as_f64(&d.at);
            at(b).total_cmp(&at(a)).then_with(|| b.seq.cmp(&a.seq))
        });
        let mut per_entry = Vec::new();
        for (at, id) in asked.iter().enumerate() {
            let mine: Vec<&Arc<Delivery>> = records
                .iter()
                .filter(|record| record.iter().any(|(_, one, _)| *one == at))
                .map(|record| &record[0].2.delivery)
                .collect();
            per_entry.push(PerEntry::new(id, &mine)?);
        }
        let both: Vec<&Arc<Delivery>> = records
            .iter()
            .filter(|record| asked.len() > 1 && record.len() == asked.len())
            .map(|record| &record[0].2.delivery)
            .collect();
        let intersection = if asked.len() > 1 {
            dict([
                ("asked", Py::int(asked.len())),
                ("records", Py::int(both.len())),
                (
                    "executions",
                    Py::int(
                        both.iter()
                            .map(|d| d.execution.as_deref())
                            .collect::<HashSet<_>>()
                            .len(),
                    ),
                ),
                (
                    "deliveries",
                    Py::List(
                        both.iter()
                            .take(limit)
                            .map(|d| Py::opt_str(d.id.as_deref()))
                            .collect(),
                    ),
                ),
                (
                    "means",
                    Py::str(
                        "delivery records that name every item asked about. It says they arrived \
                         together, not that anything followed from their arriving together.",
                    ),
                ),
            ])
        } else {
            dict([
                ("asked", Py::int(asked.len())),
                ("records", Py::None),
                (
                    "why",
                    Py::str(
                        "one item alone intersects nothing. Name a second `entry` to ask which \
                         records carry both.",
                    ),
                ),
            ])
        };
        Ok(Naming {
            records,
            per_entry,
            intersection,
            considered,
            listing_nothing,
        })
    }

    fn deliveries(&mut self, args: &GovernanceArgs) -> Result<Py, OpError> {
        let entries = args.all("entry");
        if entries.is_empty() {
            return Ok(error("which items? name one or more `entry`", Vec::new()));
        }
        self.rec.load(&entries)?;
        let mut missing = Vec::new();
        for id in &entries {
            if self.rec.entry(id)?.is_none() {
                missing.push(id.clone());
            }
        }
        if !missing.is_empty() {
            return Ok(error(
                "name entries this record holds",
                vec![("not_held", strings(missing))],
            ));
        }
        let limit = match args.one("limit") {
            None => 50,
            Some(raw) => match python::int(raw) {
                python::PythonInt::Value(limit) => {
                    usize::try_from(limit.max(1)).unwrap_or(usize::MAX)
                }
                python::PythonInt::NotInt => {
                    return Ok(error("a limit is a number", vec![("limit", Py::str(raw))]));
                }
                python::PythonInt::Unsure => {
                    return Err(python_says("a number in another script"));
                }
            },
        };
        if limit > 1 << 40 {
            return Err(python_says("a limit past what is counted here"));
        }
        let mut asked: Vec<String> = Vec::new();
        for entry in entries {
            if !asked.contains(&entry) {
                asked.push(entry);
            }
        }
        let conversation = args.one("conversation");
        let naming = self.naming(&asked, conversation, limit)?;
        let mut returned = Vec::new();
        for record in naming.records.iter().take(limit) {
            let delivery = &record[0].2.delivery;
            let mut names = Vec::new();
            for (_, at, named) in record {
                let mut ways = Vec::new();
                for way in named.ways.iter() {
                    let (group, why) = how(way.word(&way.scope)?, way.word(&way.source_kind)?)?;
                    ways.push(dict([
                        ("source_kind", way.source_kind.clone()),
                        ("scope", way.scope.clone()),
                        ("how", Py::str(group)),
                        ("why", Py::Str(why)),
                    ]));
                }
                names.push((asked[*at].clone(), Py::List(ways)));
            }
            let carries: Vec<String> = asked
                .iter()
                .filter(|id| names.iter().any(|(held, _)| held == *id))
                .cloned()
                .collect();
            let all = names.len() == asked.len() && asked.len() > 1;
            returned.push(dict([
                ("delivery", Py::opt_str(delivery.id.as_deref())),
                ("execution", Py::opt_str(delivery.execution.as_deref())),
                ("participant", Py::opt_str(delivery.participant.as_deref())),
                ("runtime", Py::opt_str(delivery.runtime.as_deref())),
                (
                    "conversation",
                    Py::opt_str(delivery.conversation.as_deref()),
                ),
                ("mechanism", Py::opt_str(delivery.mechanism.as_deref())),
                ("at", delivery.at.clone()),
                ("names", Py::Dict(names)),
                ("carries", strings(carries)),
                ("carries_all", Py::Bool(all)),
                (
                    "rendered_payload",
                    self.observed(delivery.execution.as_deref())?
                        .into_iter()
                        .find(|(name, _)| *name == "rendered_payload")
                        .map_or_else(unknown_payload, |(_, payload)| payload),
                ),
                ("model", unknown_model()),
            ]));
        }
        let total = naming.records.len();
        let shown = returned.len();
        Ok(dict([
            ("question", Py::str("which deliveries name these items")),
            ("entries", strings(asked)),
            ("deliveries", Py::List(returned)),
            ("returned", Py::int(shown)),
            ("total", Py::int(total)),
            ("omitted", Py::int(total - shown)),
            ("limit", Py::int(limit)),
            (
                "per_entry",
                Py::List(naming.per_entry.iter().map(PerEntry::row).collect()),
            ),
            ("intersection", naming.intersection),
            ("records_considered", Py::int(naming.considered)),
            (
                "records_listing_no_behavioural_material",
                Py::int(naming.listing_nothing),
            ),
            (
                "filtered_by",
                dict([("conversation", Py::opt_str(conversation))]),
            ),
            (
                "counts_are",
                Py::str(
                    "counts of delivery records. They say how often something was named, never how \
                     good it is and never that anybody read it.",
                ),
            ),
            (
                "empty",
                if total == 0 {
                    Py::str("no delivery record names any of these items")
                } else {
                    Py::None
                },
            ),
        ]))
    }

    fn acts(
        &mut self,
        sql: &'static str,
        params: &[Param<'_>],
    ) -> Result<Vec<(Act, i64)>, OpError> {
        let mut out = Vec::new();
        self.rec.scope.query(sql, params, &mut |row| {
            let act = Act::read(row, 0)?;
            let seq = match row.value(crate::acts::COLUMNS)? {
                Value::Integer(seq) => seq,
                _ => 0,
            };
            out.push((act, seq));
            Ok(Flow::Continue)
        })?;
        Ok(out)
    }

    /// `what_changed`; `between` bounds by the record's own write order.
    fn what_changed(
        &mut self,
        conversation: Option<&str>,
        since: Option<f64>,
        until: Option<f64>,
        between: Option<(i64, i64)>,
    ) -> Result<Py, OpError> {
        let mut acts = Vec::new();
        for name in governance_acts() {
            acts.extend(match conversation {
                Some(conversation) => {
                    self.acts(ACTS_IN, &[Param::Text(conversation), Param::Text(name)])?
                }
                None => self.acts(ACTS_OF, &[Param::Text(name)])?,
            });
        }
        acts.retain(|(act, seq)| {
            since.is_none_or(|since| act.at >= since)
                && until.is_none_or(|until| act.at <= until)
                && between.is_none_or(|(low, high)| low < *seq && *seq < high)
        });
        acts.sort_by_key(|(_, seq)| *seq);
        acts.sort_by(|a, b| a.0.at.total_cmp(&b.0.at));
        let total = acts.len();
        let mut rows = Vec::new();
        for (act, _) in acts.iter().skip(total.saturating_sub(CHANGES_LIMIT)) {
            let held = |text: &str| {
                loads(text).ok_or_else(|| python_says("an act's JSON this can't hold"))
            };
            rows.push(dict([
                ("act", Py::str(&act.id)),
                ("at", Py::Float(act.at)),
                ("what", Py::opt_str(act.act.as_deref())),
                ("actor", Py::opt_str(act.actor.as_deref())),
                ("conversation", Py::opt_str(act.conversation.as_deref())),
                ("turn", Py::opt_str(act.turn.as_deref())),
                ("about", held(act.about()?.text())?),
                ("because", Py::opt_str(act.because.as_deref())),
                ("detail", held(act.detail()?.text())?),
            ]));
        }
        let moment = |at: Option<f64>| at.map_or(Py::None, Py::Float);
        Ok(dict([
            ("question", Py::str("what changed")),
            ("acts", Py::List(rows)),
            ("total", Py::int(total)),
            ("omitted", Py::int(total.saturating_sub(CHANGES_LIMIT))),
            (
                "window",
                dict([("since", moment(since)), ("until", moment(until))]),
            ),
            ("vocabulary", strings(governance_acts())),
            (
                "empty",
                if total == 0 {
                    Py::str("nothing here changed what governs")
                } else {
                    Py::None
                },
            ),
        ]))
    }

    fn received(
        &mut self,
        conversation: Option<&str>,
        participant: Option<&str>,
    ) -> Result<Py, OpError> {
        let every = self.window.delivered.records(self.rec.scope)?;
        let mut order: Vec<Option<&str>> = Vec::new();
        let mut by: HashMap<Option<&str>, Vec<&Arc<Delivery>>> = HashMap::new();
        for delivery in &every {
            if participant.is_some_and(|p| delivery.participant.as_deref() != Some(p))
                || conversation.is_some_and(|c| delivery.conversation.as_deref() != Some(c))
            {
                continue;
            }
            let key = delivery.execution.as_deref();
            by.entry(key)
                .or_insert_with(|| {
                    order.push(key);
                    Vec::new()
                })
                .push(delivery);
        }
        let last_at = |key: &Option<&str>| {
            by[key]
                .last()
                .map_or(0.0, |d| crate::window::reads::as_f64(&d.at))
        };
        order.sort_by(|a, b| last_at(a).total_cmp(&last_at(b)));
        let mut out = Vec::new();
        for key in &order {
            let records = &by[key];
            let sources: usize = records.iter().map(|d| d.sources).sum();
            let last = records[records.len() - 1];
            let persona = records.iter().find_map(|d| d.persona.clone());
            out.push(dict([
                ("execution", Py::opt_str(*key)),
                (
                    "answer",
                    Py::str(if sources == 0 { "empty" } else { "received" }),
                ),
                ("sources", Py::int(sources)),
                ("participant", Py::opt_str(last.participant.as_deref())),
                ("runtime", Py::opt_str(last.runtime.as_deref())),
                ("conversation", Py::opt_str(last.conversation.as_deref())),
                ("at", last.at.clone()),
                ("persona", persona_answer(true, persona)),
                (
                    "why",
                    if sources == 0 {
                        Py::str("the record lists no behavioural material")
                    } else {
                        Py::None
                    },
                ),
            ]));
        }
        let total = out.len();
        Ok(dict([
            ("question", Py::str("what executions received")),
            ("executions", Py::List(out)),
            ("total", Py::int(total)),
            (
                "filtered_by",
                dict([
                    ("conversation", Py::opt_str(conversation)),
                    ("participant", Py::opt_str(participant)),
                ]),
            ),
            (
                "empty",
                if total == 0 {
                    Py::str("no delivery record answers for this scope")
                } else {
                    Py::None
                },
            ),
        ]))
    }

    fn used(&mut self, conversation: Option<&str>) -> Result<Py, OpError> {
        let every = self.window.delivered.records(self.rec.scope)?;
        let rows: Vec<&Arc<Delivery>> = every
            .iter()
            .filter(|d| conversation.is_none_or(|c| d.conversation.as_deref() == Some(c)))
            .collect();
        let mut personas: HashMap<&str, u64> = HashMap::new();
        let mut named: HashMap<&str, u64> = HashMap::new();
        // The order each was first met, which is the order they are asked about.
        let (mut persona_order, mut named_order) = (Vec::new(), Vec::new());
        let mut without = 0u64;
        for delivery in &rows {
            let mut found = false;
            for (id, persona) in &delivery.chosen {
                let (counts, order) = if *persona {
                    found = true;
                    (&mut personas, &mut persona_order)
                } else {
                    (&mut named, &mut named_order)
                };
                *counts.entry(id).or_insert_with(|| {
                    order.push(id.as_ref());
                    0
                }) += 1;
            }
            if !found {
                without += 1;
            }
        }
        let mut asked: Vec<String> = persona_order.iter().map(|id| (*id).to_owned()).collect();
        for id in &named_order {
            if !personas.contains_key(id) {
                asked.push((*id).to_owned());
            }
        }
        let reach: HashMap<String, PerEntry> = if asked.is_empty() {
            HashMap::new()
        } else {
            self.naming(&asked, conversation, 1)?
                .per_entry
                .into_iter()
                .map(|one| (one.entry.clone(), one))
                .collect()
        };
        let ranked = |counts: &HashMap<&str, u64>| {
            let mut ranked: Vec<(&str, u64)> =
                counts.iter().map(|(id, count)| (*id, *count)).collect();
            ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            Py::List(
                ranked
                    .into_iter()
                    .map(|(id, count)| used_row(id, count, reach.get(id)))
                    .collect(),
            )
        };
        let (personas, named) = (ranked(&personas), ranked(&named));
        Ok(dict([
            ("question", Py::str("what was used")),
            ("personas", personas),
            ("named_material", named),
            ("records", Py::int(rows.len())),
            ("records_naming_no_persona", Py::int(without)),
            (
                "counts_are",
                Py::str("counts of delivery records, not scores"),
            ),
            (
                "participants_are",
                Py::str(
                    "the participants the records that named it name. Who received it, never who \
                     it applies to and never who followed it.",
                ),
            ),
            (
                "uncounted",
                Py::str(
                    "anything no delivery record names is not here at all. It is uncounted, which \
                     is not a count of zero.",
                ),
            ),
            (
                "empty",
                if rows.is_empty() {
                    Py::str("no delivery record answers for this scope")
                } else {
                    Py::None
                },
            ),
        ]))
    }

    fn ended(&mut self, conversation: Option<&str>) -> Result<Py, OpError> {
        let material = self.material()?;
        let every: Vec<String> = material.iter().map(|entry| entry.id.clone()).collect();
        self.rec.stand(&every)?;
        let brain_wide = self.whole_brain()?;
        let mut ended: Vec<(f64, Py)> = Vec::new();
        for entry in material {
            let id = entry.id.as_str();
            let standing = self.rec.stands(id)?;
            let state = standing_state(&standing);
            if state != "ended" && state != "replaced" {
                continue;
            }
            if let Some(conversation) = conversation {
                let at = self.rec.from_by(SCOPED_TO, id)?;
                if !at
                    .iter()
                    .any(|link| link.target() == conversation || brain_wide.contains(link.target()))
                {
                    continue;
                }
            }
            let mut acts = Vec::new();
            let mut latest: Option<f64> = None;
            for link in self.rec.links_to(id)?.iter() {
                if standing
                    .superseded_by
                    .iter()
                    .any(|by| by.0 == link.source())
                {
                    latest = Some(latest.map_or(link.recorded_at, |at| at.max(link.recorded_at)));
                    acts.push(facts::link_view(&mut self.rec, link)?);
                }
            }
            let chain = mentis_rules::history_of(self.rec.scope, &Id(id.to_owned()))?;
            ended.push((
                latest.unwrap_or(0.0),
                dict([
                    ("entry", Py::str(id)),
                    ("kind", Py::opt_str(entry.kind.as_deref())),
                    ("state", Py::str(state)),
                    ("never_held", Py::Bool(state == "replaced")),
                    (
                        "replaced_by",
                        strings(standing.superseded_by.iter().map(|id| id.0.clone())),
                    ),
                    ("acts", Py::List(acts)),
                    ("chain", strings(chain)),
                ]),
            ));
        }
        ended.sort_by(|a, b| a.0.total_cmp(&b.0));
        let total = ended.len();
        Ok(dict([
            ("question", Py::str("what ended")),
            (
                "ended",
                Py::List(ended.into_iter().map(|(_, row)| row).collect()),
            ),
            ("total", Py::int(total)),
            (
                "nothing_is_deleted",
                Py::str(
                    "an ended item is still in the record and every delivery record that named it \
                     still names it",
                ),
            ),
            (
                "empty",
                if total == 0 {
                    Py::str("nothing here has ended")
                } else {
                    Py::None
                },
            ),
        ]))
    }

    fn questions(&mut self, args: &GovernanceArgs) -> Result<Py, OpError> {
        let conversation = args.one("conversation");
        match args.one("question") {
            Some("changed") => {
                let (since, until) = (args.time("since")?, args.time("until")?);
                self.what_changed(conversation, since, until, None)
            }
            Some("received") => self.received(conversation, args.one("participant")),
            Some("used") => self.used(conversation),
            Some("ended") => self.ended(conversation),
            asked => {
                let shown = match asked {
                    Some(asked) => python::repr(asked)
                        .ok_or_else(|| python_says("a question Python has to show"))?,
                    None => "None".to_owned(),
                };
                Ok(error(
                    &format!("no such question {shown}"),
                    vec![(
                        "questions",
                        strings(["changed", "received", "used", "ended"]),
                    )],
                ))
            }
        }
    }

    fn since(&mut self, args: &GovernanceArgs) -> Result<Py, OpError> {
        let Some(who) = args.one("participant") else {
            return Ok(error(
                "since whose last look? name a participant",
                Vec::new(),
            ));
        };
        let conversation = args.one("conversation");
        let mut seen = self.acts(ARRIVALS, &[Param::Text(who)])?;
        seen.retain(|(act, _)| act.conversation.as_deref() == conversation);
        let scope = |arrivals: usize, bounded: bool| {
            vec![
                ("participant".to_owned(), Py::str(who)),
                ("conversation".to_owned(), Py::opt_str(conversation)),
                ("arrivals".to_owned(), Py::int(arrivals)),
                ("bounded".to_owned(), Py::Bool(bounded)),
            ]
        };
        let unbounded = |mut out: Vec<(String, Py)>| {
            out.push(("window".to_owned(), Py::None));
            out.push(("changed".to_owned(), Py::None));
            out
        };
        if seen.is_empty() {
            let mut out = unbounded(scope(0, false));
            out.push((
                "why".to_owned(),
                Py::str(
                    "this participant has never opened governance here, so there is no last look \
                     to be since. Absent, not zero.",
                ),
            ));
            return Ok(Py::Dict(out));
        }
        if seen.len() == 1 {
            let mut out = unbounded(scope(1, false));
            out.push(("first_arrival".to_owned(), Py::Float(seen[0].0.at)));
            out.push((
                "why".to_owned(),
                Py::str(
                    "one arrival bounds nothing: a catch-up is a pair of arrivals and the acts \
                     between them.",
                ),
            ));
            return Ok(Py::Dict(out));
        }
        let arrivals = seen.len();
        let (latest, latest_seq) = seen.pop().expect("two or more");
        let (previous, previous_seq) = seen.pop().expect("two or more");
        let changed = self.what_changed(
            conversation,
            Some(previous.at),
            None,
            Some((previous_seq, latest_seq)),
        )?;
        let mut out = scope(arrivals, true);
        out.push((
            "window".to_owned(),
            dict([
                ("from", Py::Float(previous.at)),
                ("to", Py::Float(latest.at)),
                ("from_arrival", Py::str(&previous.id)),
                ("to_arrival", Py::str(&latest.id)),
            ]),
        ));
        out.push(("changed".to_owned(), changed));
        out.push((
            "no_read_marker".to_owned(),
            Py::str(
                "there is no mark-as-read anywhere. The only last-looked fact is an arrival, and \
                 asking this question records nothing.",
            ),
        ));
        Ok(Py::Dict(out))
    }
}

/// `_persona_answer`.
fn persona_answer(recorded: bool, persona: Option<Py>) -> Py {
    if !recorded {
        return dict([
            ("answer", Py::str("no_record")),
            ("why", Py::str("there is no record to say")),
        ]);
    }
    match persona {
        Some(persona) => dict([("answer", Py::str("from_the_record")), ("persona", persona)]),
        None => dict([
            ("answer", Py::str("lists_none")),
            (
                "why",
                Py::str(
                    "the record lists no Persona. That says none was RECORDED, which is not the \
                     same as none was worn; nothing is counted from it.",
                ),
            ),
        ]),
    }
}

/// What `deliveries_naming` counted.
struct Naming {
    /// Each matched record's items as (first source naming it, place asked, the naming), the
    /// records newest first.
    records: Vec<Vec<(usize, usize, Named)>>,
    per_entry: Vec<PerEntry>,
    intersection: Py,
    considered: usize,
    listing_nothing: usize,
}

struct PerEntry {
    entry: String,
    records: usize,
    executions: usize,
    latest: Option<Arc<Delivery>>,
    participants: Vec<String>,
    naming_nobody: usize,
}

impl PerEntry {
    /// Of the records naming one item, newest first.
    fn new(entry: &str, mine: &[&Arc<Delivery>]) -> Result<PerEntry, OpError> {
        let mut participants: Vec<String> = mine
            .iter()
            .filter_map(|d| d.participant.clone())
            .filter(|p| !p.is_empty())
            .collect();
        participants.sort();
        participants.dedup();
        Ok(PerEntry {
            entry: entry.to_owned(),
            records: mine.len(),
            executions: mine
                .iter()
                .map(|d| d.execution.as_deref())
                .collect::<HashSet<_>>()
                .len(),
            latest: mine.first().map(|d| (*d).clone()),
            participants,
            naming_nobody: mine
                .iter()
                .filter(|d| d.participant.as_deref().is_none_or(str::is_empty))
                .count(),
        })
    }

    fn row(&self) -> Py {
        let latest = |of: &dyn Fn(&Delivery) -> Py| self.latest.as_deref().map_or(Py::None, of);
        let found = self.records > 0;
        dict([
            ("entry", Py::str(&self.entry)),
            ("answer", Py::str(if found { "named" } else { "absent" })),
            ("records", Py::int(self.records)),
            ("executions", Py::int(self.executions)),
            ("latest", latest(&|d| Py::opt_str(d.id.as_deref()))),
            (
                "latest_execution",
                latest(&|d| Py::opt_str(d.execution.as_deref())),
            ),
            ("latest_at", latest(&|d| d.at.clone())),
            (
                "latest_participant",
                latest(&|d| Py::opt_str(d.participant.as_deref())),
            ),
            ("participants", strings(self.participants.clone())),
            ("records_naming_no_participant", Py::int(self.naming_nobody)),
            ("uncounted", Py::Bool(!found)),
            (
                "why_uncounted",
                if found {
                    Py::None
                } else {
                    Py::str("no delivery record names it")
                },
            ),
        ])
    }
}

/// One `what_was_used` row.
fn used_row(entry: &str, records: u64, mine: Option<&PerEntry>) -> Py {
    let of = |get: &dyn Fn(&PerEntry) -> Py| mine.map_or(Py::None, get);
    let latest = match mine.and_then(|m| m.latest.as_deref()) {
        Some(latest) => dict([
            ("delivery", Py::opt_str(latest.id.as_deref())),
            ("execution", Py::opt_str(latest.execution.as_deref())),
            ("at", latest.at.clone()),
            ("participant", Py::opt_str(latest.participant.as_deref())),
        ]),
        None => Py::None,
    };
    dict([
        ("entry", Py::str(entry)),
        ("records", Py::int(records)),
        ("records_any_way", of(&|m| Py::int(m.records))),
        ("executions", of(&|m| Py::int(m.executions))),
        (
            "participants",
            mine.map_or_else(|| Py::List(Vec::new()), |m| strings(m.participants.clone())),
        ),
        (
            "records_naming_no_participant",
            of(&|m| Py::int(m.naming_nobody)),
        ),
        ("latest", latest),
    ])
}

/// The governance reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct GovernanceRead;

impl ReadOp for GovernanceRead {
    type Args = GovernanceArgs;
    type Row = PyRow;
    const NAME: &'static str = "governance";
    /// A read of all material asks a bounded set at a time, and then what each shown row names.
    const BUDGET: Budget = Budget {
        statements: 100_000,
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<GovernanceArgs>,
    ) -> Result<ReadAnswer<PyRow>, OpError> {
        let as_of = scope.position();
        let args = &request.args;
        let mut reads = Governance {
            rec: Records::new(scope),
            window: &args.window,
        };
        let value = match args.ask {
            Ask::History => reads.history(args)?,
            Ask::Standing => reads.standing(args)?,
            Ask::Disputes => reads.disputed(args)?,
            Ask::Applies => reads.applies(args)?,
            Ask::Conditions => reads.conditions(args)?,
            Ask::Execution => reads.execution(args)?,
            Ask::Deliveries => reads.deliveries(args)?,
            Ask::Questions => reads.questions(args)?,
            Ask::Since => reads.since(args)?,
        };
        Ok(answer(as_of, value))
    }
}
