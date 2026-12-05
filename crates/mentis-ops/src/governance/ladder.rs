//! The Ladder's owner reads, `mentis/web/ladder.py`: one item, the Brain's records as one list,
//! the Learning and Adopted lists, the For adoption cards and what one exact reference is. Status
//! and provenance come from [`super::facts`]; this builds cards, filters and counts from them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use mentis_record::{Flow, ReadScope};

use crate::compose::reader::Reader;
use crate::needs_you::OwnerAsks;
use crate::pyjson::{Py, dict, loads};
use crate::stored::python_says;
use crate::window::Window;
use crate::window::collections::PyRow;
use crate::working_views::Registry;
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, python};

use super::answer;
use super::delivered::Named;
use super::facts::{self, DECLINES, PROPOSES};
use super::records::{Entry, Records, lowered, str_of};
use super::summaries::{self, Summaries};

/// How many delivery records and citing records one item's detail carries unless asked for more.
const DELIVERED_SHOWN: i128 = 25;
const CITED_SHOWN: usize = 100;
/// `record_summaries.MAX_BATCH`.
const MAX_BATCH: i128 = 500;
/// `BROWSE_VIEWS`.
const VIEWS: [&str; 4] = ["knowledge", "governing", "needs-you", "all"];

/// `sources.declarations`: collection declarations in append order.  Resolve reads this only for
/// an Admission whose source names a collection, so the file card can say the collection's name.
const SOURCE_DECLARATIONS: &str = "SELECT detail FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'source-collection-declared' ORDER BY seq";

pub const STATEMENTS: &[&str] = &[SOURCE_DECLARATIONS];

/// Which of the Ladder's reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// `/api/ladder/items/<id>`.
    Item(String),
    Browse,
    Adoption,
    Items {
        adopted: bool,
    },
    Resolve,
    /// `/api/ladder/summaries/missing`.
    Missing,
}

/// As sent.
#[derive(Clone)]
pub struct LadderArgs {
    pub ask: Ask,
    /// The query's first value of each name, as `parse_qs` reads them.
    pub query: Vec<(String, String)>,
    /// Where the delivery index and the Brain's directory are kept.
    pub window: Arc<Window>,
    /// Who carries each request, for what asks the owner.
    pub needs_you: Arc<Registry<OwnerAsks>>,
}

impl LadderArgs {
    fn one(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    }

    /// `int(one(name, default))`: `None` where it raises.
    fn int(&self, name: &str, default: i128) -> Result<Option<i128>, OpError> {
        match self.one(name) {
            None => Ok(Some(default)),
            Some(raw) => match python::int(raw) {
                python::PythonInt::Value(value) => Ok(Some(value)),
                python::PythonInt::NotInt => Ok(None),
                python::PythonInt::Unsure => Err(python_says("a number in another script")),
            },
        }
    }
}

/// `{"error": words, ...}`.
fn error(words: &str, more: Vec<(&str, Py)>) -> Py {
    let mut out = vec![("error".to_owned(), Py::str(words))];
    out.extend(more.into_iter().map(|(key, value)| (key.to_owned(), value)));
    Py::Dict(out)
}

/// What one request reads once and every item in it shares.
struct Ladder<'a, 'w> {
    rec: Records<'a>,
    window: &'w Window,
    /// How many delivery records name each item asked about.
    delivered: HashMap<String, usize>,
    summaries: Option<Rc<Summaries>>,
}

impl Ladder<'_, '_> {
    fn summaries(&mut self) -> Result<Rc<Summaries>, OpError> {
        if self.summaries.is_none() {
            self.summaries = Some(Rc::new(Summaries::read(&self.window.root)?));
        }
        Ok(self.summaries.clone().expect("just read"))
    }

    fn count_delivered(&mut self, ids: &[String]) -> Result<(), OpError> {
        let missing: Vec<String> = ids
            .iter()
            .filter(|id| !self.delivered.contains_key(*id))
            .cloned()
            .collect();
        if !missing.is_empty() {
            let found = self.window.delivered.counts(self.rec.scope, &missing)?;
            self.delivered.extend(found);
        }
        Ok(())
    }

    /// How many delivery records name this entry.
    fn delivered_count(&mut self, id: &str) -> Result<usize, OpError> {
        self.count_delivered(&[id.to_owned()])?;
        Ok(self.delivered.get(id).copied().unwrap_or(0))
    }

    /// The delivery records naming this entry, oldest first (`ladder.delivered_to`'s order).
    fn delivered(&mut self, id: &str) -> Result<Vec<Named>, OpError> {
        let mut named = self
            .window
            .delivered
            .naming(self.rec.scope, &[id.to_owned()])?
            .remove(id)
            .unwrap_or_default();
        named.sort_by(|a, b| {
            let at = |one: &Named| crate::window::reads::as_f64(&one.delivery.at);
            at(a).total_cmp(&at(b))
        });
        Ok(named)
    }

    /// One `delivered_to` row.
    fn delivered_row(&mut self, named: &Named) -> Result<Py, OpError> {
        if named.odd {
            return Err(python_says("a delivered tier that isn't text"));
        }
        let delivery = &named.delivery;
        let alias = self.rec.alias_or_none(delivery.participant.as_deref())?;
        Ok(dict([
            ("execution", Py::opt_str(delivery.execution.as_deref())),
            ("participant", Py::opt_str(delivery.participant.as_deref())),
            ("participant_alias", alias),
            ("runtime", Py::opt_str(delivery.runtime.as_deref())),
            (
                "conversation",
                Py::opt_str(delivery.conversation.as_deref()),
            ),
            ("at", delivery.at.clone()),
            ("tier", Py::opt_str(named.tier.as_deref())),
        ]))
    }

    /// `_adoptable`: its Kind's current definition says its material can be adopted.
    fn adoptable(&mut self, entry: &Entry) -> Result<bool, OpError> {
        let Some(kind) = entry.kind.as_deref() else {
            return Ok(false);
        };
        let kinds = self.rec.kinds()?;
        let Some(definition) = kinds.get(kind) else {
            return Ok(false);
        };
        Ok(matches!(
            definition.knowing.string()?.as_deref(),
            Some("that" | "how")
        ) && definition.standing_apt.is_true())
    }

    fn governs(&mut self, entry: &Entry) -> Result<bool, OpError> {
        Ok(self.rec.knowing(entry.kind.as_deref())?.as_deref() == Some("how"))
    }

    /// `_item`.
    fn item(&mut self, entry: &Entry) -> Result<Py, OpError> {
        let id = entry.id.as_str();
        entry.fields()?;
        let fields = if entry.body.truthy() {
            entry.body.clone()
        } else {
            Py::Dict(Vec::new())
        };
        let outcomes = facts::outcomes_of(&mut self.rec, id)?;
        let challenged = facts::open_count(&mut self.rec, id)?;
        let status = facts::adoption_status(&mut self.rec, id)?;
        let recorded_by = facts::recorded_by(&mut self.rec, id)?;
        let basis = facts::basis_of(&mut self.rec, self.window, id)?;
        let delivered = self.delivered_count(id)?;
        let cited = facts::citations(&mut self.rec, id)?.len();
        let governs = self.governs(entry)?;
        let adoptable = self.adoptable(entry)?;
        let count = outcomes.len();
        let latest: Vec<Py> = outcomes.into_iter().take(3).map(|o| o.row).collect();
        Ok(dict([
            ("id", Py::str(id)),
            ("kind", Py::opt_str(entry.kind.as_deref())),
            (
                "text",
                fields.get("text").cloned().unwrap_or_else(|| Py::str("")),
            ),
            ("said", Py::Str(facts::said(Some(entry))?)),
            ("limits", Py::None),
            ("status", Py::str(status)),
            ("challenged", Py::int(challenged)),
            ("recorded_by", recorded_by),
            ("recorded_at", entry.at.clone()),
            ("basis", Py::List(basis)),
            (
                "outcomes",
                dict([("count", Py::int(count)), ("latest", Py::List(latest))]),
            ),
            ("delivered_to", Py::int(delivered)),
            ("cited_by", Py::int(cited)),
            ("governs", Py::Bool(governs)),
            ("adoptable", Py::Bool(adoptable)),
        ]))
        .map(|item| with_fields(item, fields))
    }

    /// `_history`.
    fn history(&mut self, id: &str) -> Result<Vec<Py>, OpError> {
        let acts = self.rec.acts_naming(id, true, &[])?;
        let mut out = Vec::with_capacity(acts.len());
        for written in acts {
            let act = &written.act;
            let by_alias = self.rec.alias_or_none(act.actor.as_deref())?;
            out.push(dict([
                ("at", Py::Float(act.at)),
                ("act", Py::opt_str(act.act.as_deref())),
                ("by", Py::opt_str(act.actor.as_deref())),
                ("by_alias", by_alias),
                ("because", Py::opt_str(act.because.as_deref())),
            ]));
        }
        Ok(out)
    }

    /// `_adopted`: who adopted it, when and why, as `(by, at, because)`.
    fn adopted(&mut self, id: &str) -> Result<Option<(Py, Py, Py)>, OpError> {
        const ADOPTING: [&str; 4] = [
            "material-adopted",
            "material-established",
            "material-superseded",
            "material-revised",
        ];
        let acts = self.rec.acts_naming(id, true, &ADOPTING)?;
        if let Some(written) = acts.last() {
            let act = &written.act;
            return Ok(Some((
                Py::opt_str(act.actor.as_deref()),
                Py::Float(act.at),
                Py::opt_str(act.because.as_deref()),
            )));
        }
        let established: Vec<String> = self
            .rec
            .stands(id)?
            .established_by
            .into_iter()
            .map(|id| id.0)
            .collect();
        self.rec.load(&established)?;
        let mut latest: Option<Rc<Entry>> = None;
        for id in &established {
            let Some(link) = self.rec.entry(id)? else {
                continue;
            };
            match &latest {
                // Two at one time: which Python meets first is the order it read them in.
                Some(held) if held.recorded_at == link.recorded_at => {
                    return Err(python_says("two establishments at one time"));
                }
                Some(held) if held.recorded_at > link.recorded_at => {}
                _ => latest = Some(link),
            }
        }
        let Some(link) = latest else {
            return Ok(None);
        };
        let Some(reason) = link.get("reason")?.cloned() else {
            return Err(python_says("an establishment with no reason"));
        };
        Ok(Some((
            Py::opt_str(link.attributed_to.as_deref()),
            link.at.clone(),
            reason,
        )))
    }

    /// `_scope`: where adopted material is placed.
    fn scope(&mut self, id: &str) -> Result<Py, OpError> {
        let places = facts::placements_now(&mut self.rec, id)?;
        if places.is_empty() {
            return Ok(Py::None);
        }
        let list = Py::List(places.iter().map(Py::str).collect());
        self.rec.load(&places)?;
        for place in &places {
            if self
                .rec
                .entry(place)?
                .is_some_and(|entry| entry.is_node() && entry.is_kind("whole-brain"))
            {
                return Ok(dict([("whole_brain", Py::Bool(true)), ("places", list)]));
            }
        }
        let mut names = Vec::with_capacity(places.len());
        for place in &places {
            let name = self.rec.conversation_name(place)?;
            names.push(match name {
                Py::Str(name) if !name.is_empty() => name,
                name if !name.truthy() => place.clone(),
                _ => return Err(python_says("a place whose name isn't text")),
            });
        }
        Ok(dict([
            ("label", Py::Str(format!("Placed in {}", names.join(", ")))),
            ("places", list),
        ]))
    }

    /// `_where`: where a Turn is.
    fn place_of(&mut self, turn: Option<&str>) -> Result<Py, OpError> {
        let Some(turn) = turn.filter(|turn| turn.starts_with("ent-")) else {
            return Ok(Py::None);
        };
        let Some(conversation) = self.rec.conversation_of(turn)? else {
            return Ok(Py::None);
        };
        let name = self.rec.conversation_name(&conversation)?;
        let number = self.rec.turn_number(turn)?;
        Ok(dict([
            ("conversation", Py::Str(conversation)),
            ("conversation_name", name),
            ("turn", Py::str(turn)),
            ("number", number),
        ]))
    }

    /// `_migrated`: who carried an old proposal into a request, when somebody did.
    fn migrated(&mut self, link: &Entry) -> Result<Vec<(&'static str, Py)>, OpError> {
        let by = link.field("migrated_by")?;
        if !by.truthy() {
            return Ok(Vec::new());
        }
        let alias = match by.as_str() {
            Some(who) => Py::Str(self.rec.alias(who)?),
            None => return Err(python_says("a migration by what isn't an id")),
        };
        Ok(vec![("migrated_by", by), ("migrated_by_alias", alias)])
    }

    /// `body.get("text")` of the note a link comes from.
    fn note_text(&mut self, link: &Entry) -> Result<Py, OpError> {
        match self.rec.entry(link.source())? {
            Some(note) => note.field("text"),
            None => Ok(Py::None),
        }
    }

    /// `cv.alias(who)` of a value a link's body or row names.
    fn alias_of_value(&mut self, who: &Py) -> Result<Py, OpError> {
        match who {
            Py::None => Ok(Py::None),
            Py::Str(who) => Ok(Py::Str(self.rec.alias(who)?)),
            _ => Err(python_says("somebody named by what isn't an id")),
        }
    }

    /// `_said` of each entry a request replaces, as `{id, text, since}`.
    fn replaced(&mut self, request: &Entry) -> Result<Vec<Rc<Entry>>, OpError> {
        let replaces = request.field("replaces")?;
        if !replaces.truthy() {
            return Ok(Vec::new());
        }
        let Some(items) = replaces.as_list() else {
            return Err(python_says("a request replacing what isn't a list"));
        };
        let mut out = Vec::new();
        for item in items {
            let Some(id) = item.as_str() else {
                return Err(python_says("a request replacing what isn't an id"));
            };
            out.extend(self.rec.entry(id)?);
        }
        Ok(out)
    }

    fn replaced_rows(&mut self, replaced: &[Rc<Entry>]) -> Result<Py, OpError> {
        let mut rows = Vec::with_capacity(replaced.len());
        for entry in replaced {
            rows.push(dict([
                ("id", Py::str(&entry.id)),
                ("text", Py::Str(facts::said(Some(entry))?)),
                ("since", entry.at.clone()),
            ]));
        }
        Ok(Py::List(rows))
    }

    /// `cv.asks_about(entry, open_only=False)`, as `{adoption_request: expectation}`.
    fn asks_about(&mut self, id: &str) -> Result<Vec<(Py, String)>, OpError> {
        let mut out: Vec<(Py, String)> = Vec::new();
        for written in self.rec.acts_naming(id, false, &["expectation-recorded"])? {
            let detail = facts::detail_of(&written)?;
            let material = detail.get("material").cloned();
            let names = match &material {
                None => false,
                Some(Py::List(items)) => items.iter().any(|item| item.as_str() == Some(id)),
                Some(Py::Dict(items)) => items.iter().any(|(key, _)| key == id),
                Some(_) => return Err(python_says("material that isn't a list")),
            };
            if !names {
                continue;
            }
            let request = detail.get("adoption_request").cloned().unwrap_or(Py::None);
            match out.iter_mut().find(|(held, _)| *held == request) {
                Some(held) => held.1 = written.act.id.clone(),
                None => out.push((request, written.act.id.clone())),
            }
        }
        Ok(out)
    }

    /// `_adoption`: the requests and declines on one item.
    fn adoption_of(&mut self, id: &str) -> Result<Vec<(String, Py)>, OpError> {
        let (requests, declines) = facts::requests(&mut self.rec, id)?;
        let open: HashSet<String> = facts::open_requests(&requests, &declines)?
            .iter()
            .map(|request| request.id.clone())
            .collect();
        // Adoption answers every request.
        let answered = matches!(
            facts::adoption_status(&mut self.rec, id)?,
            "adopted" | "superseded" | "deleted"
        );
        let asks = self.asks_about(id)?;
        let mut asked = Vec::with_capacity(requests.len());
        for request in &requests {
            let named = request.field("requested_by")?;
            let by = if named.truthy() {
                named
            } else {
                Py::opt_str(request.attributed_to.as_deref())
            };
            let by_alias = self.alias_of_value(&by)?;
            let closed_by = if !open.contains(&request.id) {
                Py::str("declined")
            } else if answered {
                Py::str("adopted")
            } else {
                Py::None
            };
            let ask = asks
                .iter()
                .find(|(held, _)| held.as_str() == Some(request.id.as_str()))
                .map_or(Py::None, |(_, ask)| Py::str(ask));
            let mut row = vec![
                ("request", Py::str(&request.id)),
                ("ask", ask),
                ("by", by),
                ("by_alias", by_alias),
            ];
            row.extend(self.migrated(request)?);
            let replaced = self.replaced(request)?;
            row.extend([
                ("at", request.at.clone()),
                ("because", self.note_text(request)?),
                ("scope", request.field("scope")?),
                ("replaces", self.replaced_rows(&replaced)?),
                ("closed", Py::Bool(closed_by != Py::None)),
                ("closed_by", closed_by),
            ]);
            asked.push(ordered(row));
        }
        let mut declined = Vec::with_capacity(declines.len());
        for decline in &declines {
            let by_alias = self.rec.alias_or_none(decline.attributed_to.as_deref())?;
            let because = self.note_text(decline)?;
            declined.push(dict([
                ("by", Py::opt_str(decline.attributed_to.as_deref())),
                ("by_alias", by_alias),
                ("at", decline.at.clone()),
                (
                    "because",
                    if because.truthy() {
                        because
                    } else {
                        Py::str("")
                    },
                ),
                ("request", decline.field("request")?),
            ]));
        }
        Ok(vec![
            ("requests".to_owned(), Py::List(asked)),
            ("declines".to_owned(), Py::List(declined)),
        ])
    }

    /// `_successor`: what took this entry's place.
    fn successor(&mut self, id: &str) -> Result<Py, OpError> {
        if self
            .rec
            .entry(id)?
            .is_some_and(|entry| facts::is_deletion(&entry))
        {
            return Ok(dict([
                ("id", Py::str(id)),
                ("kind", Py::str("deletion")),
                ("label", Py::None),
                ("deleted", Py::Bool(true)),
            ]));
        }
        let (kind, words) = facts::label(&mut self.rec, id)?;
        Ok(dict([
            ("id", Py::str(id)),
            ("kind", kind),
            ("label", Py::Str(words)),
            ("deleted", Py::Bool(false)),
        ]))
    }

    /// `usage`: counts of records, not a score.
    fn usage(&mut self, id: &str, delivered: &[Named], cited: usize) -> Result<Py, OpError> {
        let mut executions: HashSet<Option<&str>> = HashSet::new();
        for named in delivered {
            executions.insert(named.delivery.execution.as_deref());
        }
        let mut after = Py::None;
        if let Some(first) = delivered.first() {
            let began = self.run_began(first)?;
            let (mut worked, mut failed, mut other, mut inconclusive) = (0u64, 0u64, 0u64, 0u64);
            for outcome in facts::outcomes_of(&mut self.rec, id)? {
                if outcome.at < began {
                    continue;
                }
                let words = if outcome.result.truthy() {
                    str_of(&outcome.result)
                } else {
                    String::new()
                };
                let result = lowered(python::strip(&words))?;
                match result.as_str() {
                    "worked" => worked += 1,
                    "failed" => failed += 1,
                    _ => other += 1,
                }
                if result == "inconclusive" {
                    inconclusive += 1;
                }
            }
            after = dict([
                ("worked", Py::int(worked)),
                ("failed", Py::int(failed)),
                ("other", Py::int(other)),
                ("inconclusive", Py::int(inconclusive)),
            ]);
        }
        Ok(dict([
            ("delivered", Py::int(delivered.len())),
            ("executions", Py::int(executions.len())),
            ("cited", Py::int(cited)),
            ("outcomes_after_delivery", after),
        ]))
    }

    /// `_run_began`.
    fn run_began(&mut self, named: &Named) -> Result<f64, OpError> {
        let delivery = &named.delivery;
        let at = crate::window::reads::as_f64(&delivery.at);
        if let Some(execution) = delivery.execution.as_deref().filter(|e| !e.is_empty()) {
            let times = self.rec.times_of_execution(execution)?;
            if !times.is_empty() {
                return Ok(times.into_iter().fold(at, f64::min));
            }
        }
        let Some(conversation) = delivery.conversation.as_deref().filter(|c| !c.is_empty()) else {
            return Ok(at);
        };
        let latest = self
            .rec
            .starts_in(conversation)?
            .into_iter()
            .filter(|(started, actor)| {
                (actor == &delivery.participant || actor.is_none()) && *started <= at
            })
            .map(|(started, _)| started)
            .reduce(f64::max);
        Ok(latest.unwrap_or(at))
    }

    // -- /api/ladder/items/<id> -------------------------------------------------------------------

    fn one_item(&mut self, args: &LadderArgs, id: &str) -> Result<Py, OpError> {
        let Some(entry) = self.rec.entry(id)? else {
            return Ok(error(
                "the record holds no such entry",
                vec![("entry", Py::str(id))],
            ));
        };
        let limit = match args.int("delivered_limit", DELIVERED_SHOWN)? {
            Some(limit) if (0..=500).contains(&limit) => limit as usize,
            _ => return Ok(error("delivered_limit must be 0..500", Vec::new())),
        };
        let mut out = self.item(&entry)?;
        let attribution = out.get("recorded_by").cloned().unwrap_or(Py::None);
        let delivered = self.delivered(id)?;
        let citing = facts::citations(&mut self.rec, id)?;
        let shown = &delivered[shown_from(delivered.len(), limit)..];
        let standing = self.rec.stands(id)?;
        let mut adopted = Py::None;
        if standing.stands
            && let Some((by, at, because)) = self.adopted(id)?
        {
            let scope = self.scope(id)?;
            let by_alias = match &by {
                by if by.truthy() => self.alias_of_value(by)?,
                _ => Py::None,
            };
            let scope_label = if !scope.truthy() {
                Py::None
            } else if scope.get("whole_brain").is_some_and(Py::truthy) {
                Py::str("whole Brain")
            } else {
                scope.get("label").cloned().unwrap_or(Py::None)
            };
            adopted = dict([
                ("by", by),
                ("at", at),
                ("because", because),
                ("by_alias", by_alias),
                ("scope", scope),
                ("scope_label", scope_label),
            ]);
        }
        let (mut up, mut down) = facts::lineage(&mut self.rec, id)?;
        for (id, node) in up.iter_mut().chain(down.iter_mut()) {
            if node.get("kind").and_then(Py::as_str) == Some("contribution") {
                let place = self.place_of(Some(id))?;
                node.set("where", place);
            }
        }
        let mut outcomes = Vec::new();
        for outcome in facts::outcomes_of(&mut self.rec, id)? {
            let place = self.place_of(outcome.context.as_deref())?;
            let mut row = outcome.row;
            row.set("where", place);
            outcomes.push(row);
        }
        let mut basis = Vec::new();
        for mut row in facts::basis_of(&mut self.rec, self.window, id)? {
            if row.get("kind").and_then(Py::as_str) == Some("contribution") {
                let reference = row.get("ref").and_then(Py::as_str).map(str::to_owned);
                let place = self.place_of(reference.as_deref())?;
                row.set("where", place);
            }
            basis.push(row);
        }
        let challenges = facts::challenges_of(&mut self.rec, id)?;
        let mut rows = Vec::with_capacity(shown.len());
        for named in shown.iter().rev() {
            rows.push(self.delivered_row(named)?);
        }
        let mut cited = Vec::new();
        for link in &citing[citing.len().saturating_sub(CITED_SHOWN)..] {
            let mut row = facts::citation(&mut self.rec, link)?;
            let words = facts::label(&mut self.rec, link.source())?.1;
            row.set("label", Py::Str(words));
            cited.push(row);
        }
        let mut superseded_by = Vec::new();
        for successor in &standing.superseded_by {
            superseded_by.push(self.successor(&successor.0)?);
        }
        let usage = self.usage(id, &delivered, citing.len())?;
        let history = self.history(id)?;
        let originating = Py::Dict(
            ["conversation", "conversation_name", "turn", "number"]
                .into_iter()
                .map(|key| {
                    (
                        key.to_owned(),
                        attribution.get(key).cloned().unwrap_or(Py::None),
                    )
                })
                .collect(),
        );
        let owner = crate::window::classify::owner_of(self.rec.scope)?;
        let summary = self.summary(&entry, true)?;
        let mut adoption = self.adoption_of(id)?;
        adoption.push(("adopted".to_owned(), adopted));
        out.set(
            "lineage",
            dict([
                (
                    "up",
                    Py::List(up.into_iter().map(|(_, node)| node).collect()),
                ),
                (
                    "down",
                    Py::List(down.into_iter().map(|(_, node)| node).collect()),
                ),
            ]),
        );
        out.set("outcomes", Py::List(outcomes));
        out.set("basis", Py::List(basis));
        out.set("challenges", Py::List(challenges));
        out.set("delivered", Py::List(rows));
        out.set("delivered_total", Py::int(delivered.len()));
        out.set("cited_by", Py::List(cited));
        out.set("cited_total", Py::int(citing.len()));
        out.set("superseded_by", Py::List(superseded_by));
        out.set("usage", usage);
        out.set("history", Py::List(history));
        out.set("originating", originating);
        out.set("owner", Py::opt_str(owner.as_deref()));
        out.set("summary", summary);
        out.set("adoption", Py::Dict(adoption));
        Ok(out)
    }

    /// `_summary`; `named` also says who wrote a kept one, by name.
    fn summary(&mut self, entry: &Entry, named: bool) -> Result<Py, OpError> {
        let kept = self.summaries()?;
        let words = facts::said(Some(entry))?;
        let name = match entry.get("name")? {
            Some(Py::Str(name)) if !python::strip(name).is_empty() => Some(name.clone()),
            _ => None,
        };
        let mut out = summaries::shown(&kept, &entry.id, &words, name.as_deref())?;
        if named
            && let Some(by) = out.get("by").and_then(Py::as_str)
            && by.starts_with("ent-")
        {
            let by = by.to_owned();
            let alias = self.rec.alias(&by)?;
            out.set("by_alias", Py::Str(alias));
        }
        Ok(out)
    }

    // -- /api/ladder/browse -----------------------------------------------------------------------

    fn browse(&mut self, args: &LadderArgs) -> Result<Py, OpError> {
        let view = args.one("view").unwrap_or("all");
        if !VIEWS.contains(&view) {
            return Ok(error(
                "view is one of knowledge, governing, needs-you, all",
                Vec::new(),
            ));
        }
        let limit = args.int("limit", 50)?;
        let offset = limit.is_some().then(|| args.int("offset", 0));
        let (limit, offset) = match (limit, offset.transpose()?.flatten()) {
            (Some(limit), Some(offset)) if (1..=200).contains(&limit) && offset >= 0 => (
                limit as usize,
                usize::try_from(offset).unwrap_or(usize::MAX),
            ),
            _ => {
                return Ok(error(
                    "limit must be 1..200, offset nonnegative",
                    Vec::new(),
                ));
            }
        };
        let (want_kind, want_status) = (args.one("kind"), args.one("status"));
        let words = words_of(args.one("q"))?;
        let past_wanted = |status: &str| matches!(status, "superseded" | "deleted");
        let with_past = args.one("past") == Some("1") || want_status.is_some_and(past_wanted);
        // What asks the owner, in the order the bell lists it.
        let asked = if view == "needs-you" {
            match self.asked_of_owner(args)? {
                Some(asked) => Some(asked),
                None => {
                    return Ok(dict([
                        ("items", Py::List(Vec::new())),
                        ("total", Py::int(0)),
                        ("kinds", Py::List(Vec::new())),
                        ("past", Py::int(0)),
                        ("unknown", Py::Bool(true)),
                        ("why", Py::str("the record names no owner")),
                    ]));
                }
            }
        } else {
            None
        };
        let place: HashMap<&str, usize> = asked
            .iter()
            .flatten()
            .enumerate()
            .map(|(at, (entry, _))| (entry.as_str(), at))
            .collect();
        let requested = self.targets(PROPOSES)?;
        let declined = self.targets(DECLINES)?;
        let kept = self.summaries()?;
        let kinds = self.rec.kinds()?;

        struct Row {
            at: f64,
            entry: Rc<Entry>,
            governs: bool,
            status: &'static str,
            apt: bool,
        }
        // The material of every Kind the view lists, read together.
        let mut listed: Vec<(bool, bool, bool, Vec<Rc<Entry>>)> = Vec::new();
        let mut every = Vec::new();
        for (name, definition) in kinds.iter() {
            let knowing = definition.knowing.string()?;
            let Some(knowing) = knowing.filter(|k| k == "that" || k == "how") else {
                continue;
            };
            let governs = knowing == "how";
            if (view == "knowledge" && governs) || (view == "governing" && !governs) {
                continue;
            }
            let mut entries = Vec::new();
            for entry in self.rec.of_kind(name)? {
                if asked.is_some() && !place.contains_key(entry.id.as_str()) {
                    continue;
                }
                if !words.is_empty() {
                    let said = facts::said(Some(&entry))?;
                    let shown = kept.kept_for(&entry.id, &said);
                    let summary = match shown.and_then(|row| row.get("summary")) {
                        Some(Py::Str(summary)) => summary.as_str(),
                        _ => "",
                    };
                    let hay = format!("{} {} {name} {summary}", values(&entry)?, entry.id);
                    let hay = lowered(&hay)?;
                    if !words.iter().all(|word| hay.contains(word.as_str())) {
                        continue;
                    }
                }
                let apt = definition.standing_apt.is_true();
                if !apt
                    && knowing != "that"
                    && !requested.contains(&entry.id)
                    && !declined.contains(&entry.id)
                {
                    continue;
                }
                every.push(entry.id.clone());
                entries.push(entry);
            }
            listed.push((
                governs,
                definition.standing_apt.is_true(),
                knowing == "that",
                entries,
            ));
        }
        facts::preload(&mut self.rec, &every)?;
        let mut rows: Vec<Row> = Vec::new();
        let mut counts: BTreeMap<String, (u64, bool)> = BTreeMap::new();
        let mut past = 0u64;
        for (governs, apt, _, entries) in listed {
            for entry in entries {
                let status = facts::adoption_status(&mut self.rec, &entry.id)?;
                if !apt && status == "adopted" {
                    continue;
                }
                if past_wanted(status) && !with_past && asked.is_none() {
                    past += 1;
                    continue;
                }
                let kind = entry.kind.clone().unwrap_or_default();
                counts.entry(kind.clone()).or_insert((0, governs)).0 += 1;
                if want_kind.is_some_and(|want| want != kind) {
                    continue;
                }
                if want_status.is_some_and(|want| want != status) {
                    continue;
                }
                rows.push(Row {
                    at: entry.recorded_at,
                    entry,
                    governs,
                    status,
                    apt,
                });
            }
        }
        if asked.is_some() {
            rows.sort_by_key(|row| place.get(row.entry.id.as_str()).copied());
        } else {
            rows.sort_by(|a, b| {
                b.at.total_cmp(&a.at)
                    .then_with(|| b.entry.id.cmp(&a.entry.id))
            });
        }
        if args.one("challenged") == Some("1") {
            let mut challenged = Vec::with_capacity(rows.len());
            for row in rows {
                if facts::open_count(&mut self.rec, &row.entry.id)? > 0 {
                    challenged.push(row);
                }
            }
            rows = challenged;
        }
        let total = rows.len();
        let page: Vec<Row> = rows.into_iter().skip(offset).take(limit).collect();
        let shown: Vec<String> = page.iter().map(|row| row.entry.id.clone()).collect();
        facts::preload_recorded(&mut self.rec, &shown)?;
        let mut items = Vec::with_capacity(page.len());
        for row in page {
            let id = row.entry.id.clone();
            let by = facts::recorded_by(&mut self.rec, &id)?;
            let summary = self.summary(&row.entry, false)?;
            let said = facts::said(Some(&row.entry))?;
            let text = if said.chars().count() <= 400 {
                said
            } else {
                let head = facts::first_chars(&said, 399);
                format!("{}\u{2026}", head.trim_end_matches(python::is_space))
            };
            let challenged = facts::open_count(&mut self.rec, &id)?;
            let recorded_at = if row.entry.at.truthy() {
                row.entry.at.clone()
            } else {
                Py::None
            };
            let recorded_by = Py::Dict(
                [
                    "participant",
                    "alias",
                    "conversation",
                    "conversation_name",
                    "turn",
                    "number",
                ]
                .into_iter()
                .map(|key| (key.to_owned(), by.get(key).cloned().unwrap_or(Py::None)))
                .collect(),
            );
            let mut item = dict([
                ("id", Py::str(&id)),
                ("kind", Py::opt_str(row.entry.kind.as_deref())),
                ("status", Py::str(row.status)),
                ("summary", summary.get("text").cloned().unwrap_or(Py::None)),
                (
                    "summary_source",
                    summary.get("source").cloned().unwrap_or(Py::None),
                ),
                ("text", Py::Str(text)),
                ("governs", Py::Bool(row.governs)),
                ("adoptable", Py::Bool(row.apt)),
                ("challenged", Py::int(challenged)),
                ("recorded_at", recorded_at),
                ("recorded_by", recorded_by),
            ]);
            if let Some(asked) = &asked {
                let ask = place.get(id.as_str()).map(|at| asked[*at].1.as_str());
                item.set("ask", Py::opt_str(ask));
            }
            items.push(item);
        }
        let kinds = counts
            .into_iter()
            .map(|(kind, (count, governs))| {
                dict([
                    ("kind", Py::Str(kind)),
                    ("count", Py::int(count)),
                    ("governs", Py::Bool(governs)),
                ])
            })
            .collect();
        Ok(dict([
            ("items", Py::List(items)),
            ("total", Py::int(total)),
            ("past", Py::int(past)),
            ("kinds", Py::List(kinds)),
        ]))
    }

    /// `_asked_of_owner`: the records the open asks of the owner name, each with the first ask that
    /// names it, in the asks' order. `None` where the record names no owner.
    fn asked_of_owner(
        &mut self,
        args: &LadderArgs,
    ) -> Result<Option<Vec<(String, String)>>, OpError> {
        let Some(owner) = crate::window::classify::owner_of(self.rec.scope)? else {
            return Ok(None);
        };
        let asks = crate::needs_you::asking_the_owner(self.rec.scope, &args.needs_you, &owner)?;
        let mut named: Vec<(String, String)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for ask in asks {
            let detail = loads(ask.detail()?.text())
                .ok_or_else(|| python_says("an ask's detail this can't hold"))?;
            if detail.truthy() && !detail.is_dict() {
                return Err(python_says("an ask's detail that isn't an object"));
            }
            let mut references: Vec<String> = Vec::new();
            match detail.get("material") {
                None => {}
                Some(Py::List(items)) => {
                    for item in items {
                        match item {
                            Py::Str(id) => references.push(id.clone()),
                            _ => return Err(python_says("material that isn't an id")),
                        }
                    }
                }
                Some(material) if !material.truthy() => {}
                Some(_) => return Err(python_says("material that isn't a list")),
            }
            if let Some(request) = detail.get("adoption_request").filter(|r| r.truthy()) {
                let Some(request) = request.as_str() else {
                    return Err(python_says("a request named by what isn't an id"));
                };
                if let Some(link) = self.rec.entry(request)?
                    && let Some(to) = link.to.as_deref().filter(|to| !to.is_empty())
                {
                    references.push(to.to_owned());
                }
            }
            for reference in references {
                if seen.insert(reference.clone()) {
                    named.push((reference, ask.id.clone()));
                }
            }
        }
        Ok(Some(named))
    }

    // -- /api/ladder/summaries/missing ------------------------------------------------------------

    /// `_summaries_missing`: the listed records with no kept summary, with their own words.
    fn missing(&mut self, args: &LadderArgs) -> Result<Py, OpError> {
        let limit = args.int("limit", 100)?;
        let offset = limit.is_some().then(|| args.int("offset", 0));
        let (limit, offset) = match (limit, offset.transpose()?.flatten()) {
            (Some(limit), Some(offset)) if (1..=MAX_BATCH).contains(&limit) && offset >= 0 => (
                limit as usize,
                usize::try_from(offset).unwrap_or(usize::MAX),
            ),
            _ => {
                return Ok(error(
                    "limit must be 1..500, offset nonnegative",
                    Vec::new(),
                ));
            }
        };
        let kept = self.summaries()?;
        let requested = self.targets(PROPOSES)?;
        let declined = self.targets(DECLINES)?;
        let kinds = self.rec.kinds()?;
        // `_listable`: what the browser lists now, without a kept summary of its words.
        let mut listed: Vec<(Rc<Entry>, bool, bool)> = Vec::new();
        for (name, definition) in kinds.iter() {
            let knowing = definition.knowing.string()?;
            let Some(knowing) = knowing.filter(|k| k == "that" || k == "how") else {
                continue;
            };
            let apt = definition.standing_apt.is_true();
            for entry in self.rec.of_kind(name)? {
                if !apt
                    && knowing != "that"
                    && !requested.contains(&entry.id)
                    && !declined.contains(&entry.id)
                {
                    continue;
                }
                listed.push((entry, apt, knowing == "how"));
            }
        }
        let every: Vec<String> = listed
            .iter()
            .map(|(entry, _, _)| entry.id.clone())
            .collect();
        facts::preload(&mut self.rec, &every)?;
        let mut rows: Vec<(Rc<Entry>, &'static str, bool)> = Vec::new();
        for (entry, apt, governs) in listed {
            let status = facts::adoption_status(&mut self.rec, &entry.id)?;
            if (!apt && status == "adopted") || matches!(status, "superseded" | "deleted") {
                continue;
            }
            if kept
                .kept_for(&entry.id, &facts::said(Some(&entry))?)
                .is_some()
            {
                continue;
            }
            rows.push((entry, status, governs));
        }
        rows.sort_by(|a, b| {
            b.0.recorded_at
                .total_cmp(&a.0.recorded_at)
                .then_with(|| b.0.id.cmp(&a.0.id))
        });
        let total = rows.len();
        let mut items = Vec::new();
        for (entry, status, governs) in rows.into_iter().skip(offset).take(limit) {
            let name = match entry.get("name")? {
                Some(Py::Str(name)) if !python::strip(name).is_empty() => Py::str(name),
                _ => Py::None,
            };
            let fields: Vec<(String, Py)> = entry
                .fields()?
                .iter()
                .filter(|(key, value)| {
                    key != "text"
                        && value
                            .as_str()
                            .is_some_and(|words| !python::strip(words).is_empty())
                })
                .cloned()
                .collect();
            items.push(dict([
                ("id", Py::str(&entry.id)),
                ("kind", Py::opt_str(entry.kind.as_deref())),
                ("status", Py::str(status)),
                ("governs", Py::Bool(governs)),
                ("name", name),
                ("words", Py::Str(facts::said(Some(&entry))?)),
                ("fields", Py::Dict(fields)),
            ]));
        }
        Ok(dict([
            ("total", Py::int(total)),
            ("items", Py::List(items)),
        ]))
    }

    /// What every link of `relation` points at.
    fn targets(&mut self, relation: &str) -> Result<HashSet<String>, OpError> {
        Ok(self
            .rec
            .of_relation(relation)?
            .iter()
            .map(|link| link.target().to_owned())
            .collect())
    }

    // -- /api/ladder/adoption ---------------------------------------------------------------------

    fn adoption_cards(&mut self) -> Result<Py, OpError> {
        let proposing = self.rec.of_relation(PROPOSES)?;
        let targets: Vec<String> = proposing
            .iter()
            .map(|link| link.target().to_owned())
            .collect();
        facts::preload(&mut self.rec, &targets)?;
        facts::preload_recorded(&mut self.rec, &targets)?;
        let mut cards = Vec::new();
        for link in proposing {
            let id = link.target().to_owned();
            if facts::adoption_status(&mut self.rec, &id)? != "adoption_requested" {
                continue;
            }
            // `ladder_writes.requests(open_only=True)`: those no decline names.
            let mut named = false;
            for decline in self.rec.to_by(DECLINES, &id)? {
                if !decline.body.is_dict() {
                    return Err(python_says("a decline's body that is not an object"));
                }
                named |= decline.body.get("request").and_then(Py::as_str) == Some(&link.id);
            }
            if named {
                continue;
            }
            cards.push(self.card(&link, &id)?);
        }
        Ok(dict([("requests", Py::List(cards))]))
    }

    fn card(&mut self, link: &Entry, id: &str) -> Result<Py, OpError> {
        let Some(entry) = self.rec.entry(id)? else {
            return Err(python_says("a request naming no entry"));
        };
        let item = self.item(&entry)?;
        if !link.body.is_dict() {
            return Err(python_says("a request's body that is not an object"));
        }
        let replaced = self.replaced(link)?;
        let origin = facts::recorded_by(&mut self.rec, id)?;
        let request_id = link.id.clone();
        // The acts that name this request in their detail, oldest first.
        let mut requested = Py::Dict(Vec::new());
        let mut requested_acts =
            self.rec
                .acts_naming(&request_id, false, &["adoption-requested"])?;
        requested_acts.sort_by(|a, b| a.act.at.total_cmp(&b.act.at));
        for written in &requested_acts {
            if facts::detail_of(written)?
                .get("request")
                .and_then(Py::as_str)
                == Some(&request_id)
            {
                let act = &written.act;
                requested = dict([
                    ("runtime", Py::opt_str(act.runtime.as_deref())),
                    ("conversation", Py::opt_str(act.conversation.as_deref())),
                    ("turn", Py::opt_str(act.turn.as_deref())),
                    ("execution", Py::opt_str(act.execution.as_deref())),
                ]);
            }
        }
        let named = link.field("requested_by")?;
        let asker = if named.truthy() {
            named
        } else {
            Py::opt_str(link.attributed_to.as_deref())
        };
        let either = |key: &str| -> Py {
            match requested.get(key) {
                Some(value) if value.truthy() => value.clone(),
                _ => origin.get(key).cloned().unwrap_or(Py::None),
            }
        };
        let (conversation, turn) = (either("conversation"), either("turn"));
        let conversation_name = match conversation.as_str().filter(|c| !c.is_empty()) {
            Some(conversation) => self.rec.conversation_name(conversation)?,
            None => Py::None,
        };
        let number = match turn.as_str().filter(|turn| !turn.is_empty()) {
            Some(turn) => self.rec.turn_number(turn)?,
            None => Py::None,
        };
        let mut asked_by = facts::recorded_by(&mut self.rec, link.source())?;
        asked_by.set("participant", asker.clone());
        let alias = self.alias_of_value(&asker)?;
        asked_by.set("alias", alias);
        asked_by.set(
            "runtime",
            requested.get("runtime").cloned().unwrap_or(Py::None),
        );
        asked_by.set("conversation", conversation);
        asked_by.set("conversation_name", conversation_name);
        asked_by.set("turn", turn);
        asked_by.set("number", number);
        asked_by.set(
            "execution",
            requested.get("execution").cloned().unwrap_or(Py::None),
        );
        for (key, value) in self.migrated(link)? {
            asked_by.set(key, value);
        }
        let mut asks = self
            .rec
            .acts_naming(&request_id, false, &["expectation-recorded"])?;
        asks.sort_by(|a, b| a.act.at.total_cmp(&b.act.at));
        let mut ask = Py::None;
        for written in &asks {
            if facts::detail_of(written)?
                .get("adoption_request")
                .and_then(Py::as_str)
                == Some(&request_id)
            {
                ask = Py::str(&written.act.id);
                break;
            }
        }
        let mut evidence = Vec::new();
        for basis in item.get("basis").and_then(Py::as_list).unwrap_or_default() {
            let field = |name: &str| basis.get(name).cloned().unwrap_or(Py::None);
            let reference = basis.get("ref").and_then(Py::as_str).unwrap_or_default();
            let text = match self.rec.entry(reference)? {
                Some(held) => match held.get("text")? {
                    Some(text) => text.clone(),
                    None => Py::str(""),
                },
                None => Py::str(""),
            };
            let mut row = dict([
                ("id", field("ref")),
                ("kind", field("kind")),
                ("relation", field("relation")),
                ("label", field("label")),
                ("text", text),
                ("cite", field("cite")),
            ]);
            for key in ["artifact", "range", "excerpt"] {
                if let Some(value) = basis.get(key) {
                    row.set(key, value.clone());
                }
            }
            evidence.push(row);
        }
        let kinds = self.rec.kinds()?;
        let expects_falsifier = match entry.kind.as_deref().and_then(|kind| kinds.get(kind)) {
            Some(definition) => definition
                .expects_falsifier
                .truthy()
                .ok_or_else(|| python_says("a declaration this can't read"))?,
            None => false,
        };
        let wording = link.field("wording")?;
        let proposed_body = if wording.truthy() {
            wording
        } else {
            entry.body.clone()
        };
        if proposed_body.truthy() && !proposed_body.is_dict() {
            return Err(python_says("proposed words that are not an object"));
        }
        let proposed = said_of_body(&proposed_body);
        let current = match replaced.first() {
            Some(first) => Py::Str(facts::said(Some(first))?),
            None => Py::None,
        };
        let current_body = replaced
            .first()
            .map_or(Py::None, |first| first.body.clone());
        let because = match self.rec.entry(link.source())? {
            Some(note) => note.field("text")?,
            None => Py::None,
        };
        let replaced_rows = self.replaced_rows(&replaced)?;
        let mut challenges = facts::challenges_of(&mut self.rec, id)?;
        for entry in &replaced {
            challenges.extend(facts::challenges_of(&mut self.rec, &entry.id)?);
        }
        let from_origin = |key: &str| origin.get(key).cloned().unwrap_or(Py::None);
        let item_field = |key: &str| item.get(key).cloned().unwrap_or(Py::None);
        Ok(dict([
            ("request", Py::str(&request_id)),
            ("ask", ask),
            ("entry", Py::str(id)),
            ("kind", item_field("kind")),
            ("governs", item_field("governs")),
            ("expects_falsifier", Py::Bool(expects_falsifier)),
            (
                "wording",
                dict([
                    ("proposed", Py::Str(proposed)),
                    ("current", current),
                    ("proposed_body", proposed_body),
                    ("current_body", current_body),
                ]),
            ),
            ("because", because),
            ("presentation", link.field("presentation")?),
            ("replaces", replaced_rows),
            ("scope", link.field("scope")?),
            ("limits", item_field("limits")),
            ("evidence", Py::List(evidence)),
            ("challenges", Py::List(challenges)),
            ("asked_by", asked_by),
            ("asked_at", link.at.clone()),
            ("conversation", from_origin("conversation")),
            ("turn", from_origin("turn")),
            ("number", from_origin("number")),
        ]))
    }

    // -- /api/ladder/items and /api/ladder/adopted ------------------------------------------------

    fn listing(&mut self, args: &LadderArgs, adopted_view: bool) -> Result<Py, OpError> {
        let refused = || {
            error(
                "limit must be 1..1000, offset nonnegative, since an epoch number",
                Vec::new(),
            )
        };
        let Some(limit) = args.int("limit", 50)? else {
            return Ok(refused());
        };
        let Some(offset) = args.int("offset", 0)? else {
            return Ok(refused());
        };
        let since = match args.one("since") {
            None => 0.0,
            Some(raw) => {
                plain_number(raw).ok_or_else(|| python_says("a time Python has to read"))?
            }
        };
        if !(1..=1000).contains(&limit) || offset < 0 {
            return Ok(refused());
        }
        let (limit, offset) = (
            limit as usize,
            usize::try_from(offset).unwrap_or(usize::MAX),
        );
        let wanted = |name: &str| args.one(name);
        let words = words_of(args.one("q"))?;
        let kinds = self.rec.kinds()?;
        // Kind by Kind as `kind_definitions` holds them, which is the order two records of one
        // time keep.
        let order = self.rec.vocabulary()?.declared_order()?;
        // What can be listed: for Learning, what states something and every target of a request or
        // a decline; for Adopted, what can be adopted.
        let mut named: HashSet<String> = HashSet::new();
        if !adopted_view {
            named = self.targets(PROPOSES)?;
            named.extend(self.targets(DECLINES)?);
        }
        let ids: Vec<String> = named.iter().cloned().collect();
        self.rec.load(&ids)?;
        let mut candidates: Vec<(Rc<Entry>, bool, bool)> = Vec::new();
        for name in &order {
            if wanted("kind").is_some_and(|want| want != name) {
                continue;
            }
            let Some(definition) = kinds.get(name) else {
                continue;
            };
            let knowing = definition.knowing.string()?;
            let states = knowing.as_deref() == Some("that");
            let adoptable = matches!(knowing.as_deref(), Some("that" | "how"))
                && definition.standing_apt.is_true();
            let entries: Vec<Rc<Entry>> =
                if (adopted_view && adoptable) || (!adopted_view && states) {
                    self.rec.of_kind(name)?
                } else if adopted_view {
                    Vec::new()
                } else {
                    let mut found = Vec::new();
                    for id in &ids {
                        if let Some(entry) = self.rec.entry(id)?
                            && entry.is_node()
                            && entry.kind.as_deref() == Some(name)
                        {
                            found.push(entry);
                        }
                    }
                    found.sort_by_key(|entry| entry.seq);
                    found
                };
            candidates.extend(entries.into_iter().map(|entry| (entry, states, adoptable)));
        }
        let every: Vec<String> = candidates
            .iter()
            .map(|(entry, _, _)| entry.id.clone())
            .collect();
        facts::preload(&mut self.rec, &every)?;
        self.count_delivered(&every)?;
        if ["conversation", "agent", "runtime"]
            .iter()
            .any(|name| wanted(name).is_some())
        {
            facts::preload_recorded(&mut self.rec, &every)?;
        }

        struct Listed {
            entry: Rc<Entry>,
            status: &'static str,
            challenged: bool,
            delivered: bool,
            basis: bool,
        }
        let mut all: Vec<Listed> = Vec::new();
        for (entry, states, adoptable) in candidates {
            let id = entry.id.clone();
            if entry.recorded_at < since {
                continue;
            }
            if !words.is_empty() {
                let hay = lowered(&values(&entry)?)?;
                if !words.iter().all(|word| hay.contains(word.as_str())) {
                    continue;
                }
            }
            let standing = self.rec.stands(&id)?.stands;
            let eligible = if adopted_view {
                standing && adoptable
            } else {
                (states && !standing)
                    || !self.rec.to_by(PROPOSES, &id)?.is_empty()
                    || !self.rec.to_by(DECLINES, &id)?.is_empty()
            };
            if !eligible {
                continue;
            }
            let (conversation, agent, runtime) =
                (wanted("conversation"), wanted("agent"), wanted("runtime"));
            if conversation.is_some() || agent.is_some() || runtime.is_some() {
                let by = facts::recorded_by(&mut self.rec, &id)?;
                let is = |key: &str, want: &str| by.get(key).and_then(Py::as_str) == Some(want);
                if let Some(want) = conversation
                    && !(is("conversation", want) || is("conversation_name", want))
                {
                    continue;
                }
                if let Some(want) = runtime
                    && !is("runtime", want)
                {
                    continue;
                }
                if let Some(want) = agent {
                    // A participant id, an alias with or without its `@`, the runtime or the
                    // Persona it was wearing.
                    let want = lowered(want.trim_start_matches('@'))?;
                    let mut matched = false;
                    for key in ["participant", "alias", "runtime", "persona", "persona_name"] {
                        let Some(value) = by.get(key).filter(|value| value.truthy()) else {
                            continue;
                        };
                        let value = str_of(value);
                        matched |= lowered(value.trim_start_matches('@'))? == want;
                    }
                    if !matched {
                        continue;
                    }
                }
            }
            let status = facts::adoption_status(&mut self.rec, &id)?;
            let challenged = facts::open_count(&mut self.rec, &id)? > 0;
            let delivered = self.delivered_count(&id)? > 0;
            let basis = !facts::grounds(&mut self.rec, &id)?.is_empty();
            all.push(Listed {
                entry,
                status,
                challenged,
                delivered,
                basis,
            });
        }
        all.sort_by(|a, b| b.entry.recorded_at.total_cmp(&a.entry.recorded_at));
        let count = |holds: &dyn Fn(&Listed) -> bool| {
            Py::int(all.iter().filter(|item| holds(item)).count())
        };
        let counts = dict([
            ("recorded", count(&|i| i.status == "recorded")),
            (
                "adoption_requested",
                count(&|i| i.status == "adoption_requested"),
            ),
            ("adopted", count(&|i| i.status == "adopted")),
            ("declined", count(&|i| i.status == "declined")),
            ("all", Py::int(all.len())),
            ("challenged", count(&|i| i.challenged)),
            ("delivered", count(&|i| i.delivered)),
            ("without_basis", count(&|i| !i.basis)),
        ]);
        match wanted("status") {
            Some("without_basis") => all.retain(|item| !item.basis),
            Some(status) => all.retain(|item| item.status == status),
            None => {}
        }
        if wanted("challenged") == Some("1") {
            all.retain(|item| item.challenged);
        }
        let total = all.len();
        let page: Vec<Listed> = all.into_iter().skip(offset).take(limit).collect();
        let shown: Vec<String> = page.iter().map(|listed| listed.entry.id.clone()).collect();
        facts::preload_recorded(&mut self.rec, &shown)?;
        let mut items = Vec::new();
        for listed in page {
            let mut item = self.item(&listed.entry)?;
            if adopted_view {
                let id = listed.entry.id.as_str();
                let (by, at, because) = self.adopted(id)?.unwrap_or((Py::None, Py::None, Py::None));
                let by_alias = if by.truthy() {
                    self.alias_of_value(&by)?
                } else {
                    Py::None
                };
                item.set("adopted_by", by);
                item.set("adopted_by_alias", by_alias);
                item.set("adopted_at", at);
                item.set("because", because);
                let scope = self.scope(id)?;
                item.set("scope", scope);
                let history = self.history(id)?;
                item.set("history", Py::List(history));
                let challenges = facts::challenges_of(&mut self.rec, id)?;
                item.set("challenges", Py::List(challenges));
            }
            items.push(item);
        }
        Ok(dict([
            ("items", Py::List(items)),
            ("total", Py::int(total)),
            ("counts", counts),
        ]))
    }

    // -- /api/ladder/resolve ----------------------------------------------------------------------

    fn resolve(&mut self, args: &LadderArgs) -> Result<Py, OpError> {
        let not_found = |reference: Py, why: &str| {
            dict([
                ("found", Py::Bool(false)),
                ("ref", reference),
                ("why", Py::str(why)),
            ])
        };
        let mut reference = python::strip(args.one("ref").unwrap_or_default()).to_owned();
        let conversation = python::strip(args.one("conversation").unwrap_or_default());
        if reference.is_empty() && !conversation.is_empty() {
            let number = match args.one("number") {
                None => None,
                Some(raw) => match python::int(raw) {
                    python::PythonInt::Value(number) => Some(number),
                    python::PythonInt::NotInt => None,
                    python::PythonInt::Unsure => {
                        return Err(python_says("a number in another script"));
                    }
                },
            };
            let Some(number) = number else {
                return Ok(not_found(
                    Py::None,
                    "a post is named by its conversation and its number",
                ));
            };
            let held = is_given_id(conversation, "ent-")
                && self
                    .rec
                    .entry(conversation)?
                    .is_some_and(|entry| entry.is_kind("conversation"));
            let relation = self.rec.vocabulary()?.superseding_relation()?;
            if !held || !self.rec.from_by(&relation, conversation)?.is_empty() {
                return Ok(not_found(Py::None, "this Brain holds no such conversation"));
            }
            let turns = crate::resolve::numbered_turns(self.rec.scope, conversation)?;
            let found = usize::try_from(number)
                .ok()
                .filter(|number| *number >= 1)
                .and_then(|number| turns.get(number - 1));
            let Some(found) = found else {
                return Ok(not_found(
                    Py::None,
                    &format!("that conversation has no post numbered {number}"),
                ));
            };
            reference = found.clone();
        }
        let sent = if reference.is_empty() {
            Py::None
        } else {
            Py::str(&reference)
        };
        if !is_reference(&reference) {
            return Ok(not_found(sent, "that is not an id this Brain gives out"));
        }
        let (base, passage) = match crate::window::objects::artifact_citation(&reference) {
            Some((base, range)) => (base.to_owned(), range),
            None => (reference.clone(), None),
        };
        let Some(entry) = self.rec.entry(&base)? else {
            return Ok(not_found(
                Py::Str(reference),
                "this Brain holds nothing with that id",
            ));
        };
        if entry.family == "admission" {
            // Python first asks `held`, which refuses an inert Admission without touching its
            // bytes, and builds the public file description with `verify=False`. Only a live
            // basis reaches the byte-verifying `basis_reference` check.
            let inert = Reader::new(self.rec.scope).inert(&base)?;
            let described = crate::window::objects::describe_artifact(
                self.window,
                self.rec.scope,
                &base,
                crate::window::objects::Verify::Exists,
            )?;
            let verified = if inert {
                None
            } else {
                Some(crate::window::objects::describe_artifact(
                    self.window,
                    self.rec.scope,
                    &base,
                    crate::window::objects::Verify::Full,
                )?)
            };
            let usable = if inert || verified.as_ref().is_none_or(|file| !file.is_held()) {
                false
            } else if let Some((digest, start, end)) = passage {
                let verified = verified.as_ref().expect("a live held artifact was verified");
                verified.matches_digest_prefix(digest)
                    && match (start.parse::<u64>(), end.parse::<u64>(), verified.byte_len) {
                        (Ok(start), Ok(end), Some(size)) => start < end && end <= size,
                        _ => false,
                    }
            } else {
                true
            };
            let why = if usable {
                Py::None
            } else if described.state != "held" {
                Py::str("its contents are not held in this Brain now")
            } else if passage.is_some() {
                Py::str("the passage it names is not in that file")
            } else {
                Py::str("it was deleted or cannot be cited")
            };
            let by = match entry.attributed_to.as_deref().filter(|by| !by.is_empty()) {
                Some(by) => Py::Str(self.rec.alias(by)?),
                None => Py::None,
            };
            let field = |name: &str| described.about.get(name).cloned().unwrap_or(Py::None);
            let source = field("source");
            let source_text = source.as_str().unwrap_or_default();
            let (origin, of) = source_text
                .split_once(':')
                .map_or((source_text, ""), |(origin, of)| (origin, of));
            let collection = if of.starts_with("col-") {
                self.collection_name(of)?
            } else {
                Py::None
            };
            return Ok(dict([
                ("found", Py::Bool(true)),
                ("ref", Py::str(&reference)),
                ("usable", Py::Bool(usable)),
                ("why", why),
                ("at", entry.at.clone()),
                ("by", by),
                ("where", Py::None),
                ("status", Py::None),
                ("file", dict([
                    ("name", field("name")),
                    ("size", field("size")),
                    ("media_type", field("claimed_media_type")),
                    ("state", field("state")),
                    ("origin", Py::str(if matches!(origin, "submission" | "execution") {
                        origin
                    } else if of.starts_with("col-") {
                        "source"
                    } else {
                        "other"
                    })),
                    ("collection", collection),
                ])),
                ("kind", Py::str("file")),
                ("label", match field("name") {
                    value if value.truthy() => value,
                    _ => Py::str("A file with no name"),
                }),
                ("passage", Py::Bool(passage.is_some())),
            ]));
        }
        if entry.relation.is_none() && entry.family != "entry" {
            return Err(python_says("a reference that is no entry"));
        }
        let usable = !Reader::new(self.rec.scope).inert(&reference)?;
        let by = match entry.attributed_to.as_deref().filter(|by| !by.is_empty()) {
            Some(by) => Py::Str(self.rec.alias(by)?),
            None => Py::None,
        };
        let mut out = dict([
            ("found", Py::Bool(true)),
            ("ref", Py::str(&reference)),
            ("usable", Py::Bool(usable)),
            (
                "why",
                if usable {
                    Py::None
                } else {
                    Py::str("it was deleted or cannot be cited")
                },
            ),
            ("at", entry.at.clone()),
            ("by", by),
            ("where", Py::None),
            ("status", Py::None),
            ("file", Py::None),
        ]);
        if entry.relation.is_some() {
            out.set("kind", Py::str("link"));
            out.set("label", Py::str("A link between two things in the Brain"));
            return Ok(out);
        }
        let words = facts::label(&mut self.rec, &reference)?.1;
        let label = if words.is_empty() {
            match entry.get("name")? {
                Some(Py::Str(name)) if !python::strip(name).is_empty() => name.clone(),
                _ => String::new(),
            }
        } else {
            words
        };
        out.set("kind", Py::opt_str(entry.kind.as_deref()));
        out.set("label", Py::Str(label));
        if entry.kind.as_deref() == Some("contribution") {
            let place = self.place_of(Some(&reference))?;
            out.set("where", place);
        } else if matches!(
            self.rec.knowing(entry.kind.as_deref())?.as_deref(),
            Some("that" | "how")
        ) {
            let by = facts::recorded_by(&mut self.rec, &reference)?;
            let status = facts::adoption_status(&mut self.rec, &reference)?;
            out.set("status", Py::str(status));
            if let Some(alias) = by.get("alias").filter(|alias| alias.truthy()) {
                out.set("by", alias.clone());
            }
            if by.get("conversation").is_some_and(Py::truthy) {
                let field = |key: &str| by.get(key).cloned().unwrap_or(Py::None);
                out.set(
                    "where",
                    dict([
                        ("conversation", field("conversation")),
                        ("conversation_name", field("conversation_name")),
                        ("turn", field("turn")),
                        ("number", field("number")),
                    ]),
                );
            }
            let summary = self.summary(&entry, false)?;
            if let Some(text) = summary.get("text").filter(|text| text.truthy()) {
                out.set("label", text.clone());
            }
        }
        Ok(out)
    }

    fn collection_name(&mut self, collection: &str) -> Result<Py, OpError> {
        let mut name = Py::None;
        self.rec.scope.query(SOURCE_DECLARATIONS, &[], &mut |row| {
            let Some(detail) = crate::window::reads::text(row, 0)?
                .as_deref()
                .and_then(loads)
            else {
                return Ok(Flow::Continue);
            };
            if detail.get("collection").and_then(Py::as_str) == Some(collection) {
                name = detail.get("name").cloned().unwrap_or(Py::None);
                return Ok(Flow::Stop);
            }
            Ok(Flow::Continue)
        })?;
        Ok(name)
    }
}

/// Where `delivered[len(delivered) - limit:] if limit else []` starts. Fewer records than the
/// limit make the start negative, which Python counts back from the end: 24 records under a limit
/// of 25 show one. Python's route does this, so this does too.
fn shown_from(len: usize, limit: usize) -> usize {
    match len.checked_sub(limit) {
        _ if limit == 0 => len,
        Some(start) => start,
        None => len.saturating_sub(limit - len),
    }
}

/// `dict([...])` whose keys are chosen at run time.
fn ordered(fields: Vec<(&str, Py)>) -> Py {
    Py::Dict(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

/// An item with its `fields` and `limits`, which sit between what was said and the status.
fn with_fields(item: Py, fields: Py) -> Py {
    let limits = fields.get("limits").cloned().unwrap_or(Py::None);
    let Py::Dict(items) = item else {
        return item;
    };
    let mut out = Vec::with_capacity(items.len() + 1);
    for (key, value) in items {
        if key == "limits" {
            out.push(("fields".to_owned(), fields.clone()));
            out.push((key, limits.clone()));
        } else {
            out.push((key, value));
        }
    }
    Py::Dict(out)
}

/// `(q or "").lower().split()`.
fn words_of(q: Option<&str>) -> Result<Vec<String>, OpError> {
    let q = lowered(q.unwrap_or_default())?;
    Ok(python::words(&q).map(str::to_owned).collect())
}

/// `" ".join(str(v) for v in body.values())`.
fn values(entry: &Entry) -> Result<String, OpError> {
    let out: Vec<String> = entry
        .fields()?
        .iter()
        .map(|(_, value)| str_of(value))
        .collect();
    Ok(out.join(" "))
}

/// `_said({"body": body})`.
pub(super) fn said_of_body(body: &Py) -> String {
    let fields: &[(String, Py)] = match body {
        Py::Dict(fields) => fields,
        _ => &[],
    };
    if let Some(words) = body.get("text").and_then(Py::as_str)
        && !python::strip(words).is_empty()
    {
        return words.to_owned();
    }
    facts::said_of(fields).unwrap_or_default()
}

/// A time as plainly written: digits, with at most one point. Anything else `float` reads some way
/// of its own.
fn plain_number(raw: &str) -> Option<f64> {
    let plain = raw.bytes().any(|b| b.is_ascii_digit())
        && raw.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && raw.bytes().filter(|b| *b == b'.').count() <= 1;
    plain.then(|| raw.parse().ok()).flatten()
}

fn is_hex(text: &str, lengths: std::ops::RangeInclusive<usize>) -> bool {
    lengths.contains(&text.len()) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_given_id(text: &str, prefix: &str) -> bool {
    text.strip_prefix(prefix)
        .is_some_and(|hex| is_hex(hex, 12..=12))
}

/// `_REFERENCE`: an entry, a held file, or bytes of one.
fn is_reference(text: &str) -> bool {
    if is_given_id(text, "ent-") {
        return true;
    }
    let Some((id, cite)) = text.split_once('@') else {
        return is_given_id(text, "adm-");
    };
    let Some((digest, range)) = cite.split_once('[') else {
        return false;
    };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    is_given_id(id, "adm-")
        && is_hex(digest, 12..=64)
        && range
            .strip_suffix(']')
            .and_then(|range| range.split_once(':'))
            .is_some_and(|(start, end)| digits(start) && digits(end))
}

/// The Ladder's reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct LadderRead;

impl ReadOp for LadderRead {
    const READS_ERASED: bool = true;
    type Args = LadderArgs;
    type Row = PyRow;
    const NAME: &'static str = "ladder";
    /// A list reads every record it can list, a set at a time, and then what each shown row names.
    const BUDGET: Budget = Budget {
        statements: 100_000,
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<LadderArgs>,
    ) -> Result<ReadAnswer<PyRow>, OpError> {
        read_ladder(scope, request)
    }
}

/// `GET /api/ladder/resolve` alone. What a reference names may since have been erased, and Python
/// says what it is all the same (`usable: false`, with the record's attested shapes), so this read
/// presents erased content itself where the Ladder's lists leave it.
#[derive(Clone, Copy, Debug, Default)]
pub struct LadderResolve;

impl ReadOp for LadderResolve {
    type Args = LadderArgs;
    type Row = PyRow;
    const NAME: &'static str = "ladder-resolve";
    const BUDGET: Budget = LadderRead::BUDGET;
    const READS_ERASED: bool = true;

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<LadderArgs>,
    ) -> Result<ReadAnswer<PyRow>, OpError> {
        read_ladder(scope, request)
    }
}

fn read_ladder(
    scope: &mut dyn ReadScope,
    request: &ReadRequest<LadderArgs>,
) -> Result<ReadAnswer<PyRow>, OpError> {
    let as_of = scope.position();
    let args = &request.args;
    let mut ladder = Ladder {
        rec: Records::new(scope),
        window: &args.window,
        delivered: HashMap::new(),
        summaries: None,
    };
    let value = match &args.ask {
        Ask::Item(id) => ladder.one_item(args, id)?,
        Ask::Browse => ladder.browse(args)?,
        Ask::Adoption => ladder.adoption_cards()?,
        Ask::Items { adopted } => ladder.listing(args, *adopted)?,
        Ask::Resolve => ladder.resolve(args)?,
        Ask::Missing => ladder.missing(args)?,
    };
    Ok(answer(as_of, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_deliveries_shown_are_cut_as_python_slices_them() {
        assert_eq!(shown_from(24, 25), 23);
        assert_eq!(shown_from(13, 25), 1);
        assert_eq!(shown_from(12, 25), 0);
        assert_eq!(shown_from(0, 25), 0);
        assert_eq!(shown_from(30, 25), 5);
        assert_eq!(shown_from(25, 25), 0);
        assert_eq!(shown_from(7, 0), 7);
    }
}
