//! What `_turn_view` and `_turn_detail` (`mentis/web/__init__.py`) show of a Turn beyond its own
//! row and acts: its line's versions, its filings and links, the Turn it was discovered under, the
//! reply a recovery stands for, the thread it is in, and what its parts name.
//!
//! Every read here is keyed by the Turn, an entry its own record names, or the reply chain it
//! stands in, so none grows with unrelated history. What can't be said exactly is
//! [`python_says`], and the whole read forwards.

use std::collections::{HashMap, HashSet};

use mentis_record::{Flow, Id, Param, ReadScope};
use mentis_rules::{Line, id_list, now_reads, standing_many};

use crate::acts::Act;
use crate::pyjson::{Py, dict};
use crate::stored::python_says;
use crate::views::{aliases, py_body};
use crate::window::{Window, objects, reads};
use crate::{OpError, act_columns};

const WRITERS: &str =
    "SELECT id, written_by FROM entry WHERE id IN (SELECT value FROM json_each(?1))";

/// `corpus.links(relation=sup, frm=newer, to=older)`'s first, for why a version was written.
const REASON: &str = "SELECT body FROM entry WHERE link_from = ?1 AND link_to = ?2 \
     AND link_relation = (SELECT json_extract(body, '$.relation') FROM entry \
       WHERE family = 'definition' AND json_extract(body, '$.substrate_role') = 'supersedes' \
       ORDER BY seq LIMIT 1) ORDER BY seq LIMIT 1";

const BY_ID: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE id = ?1 ORDER BY seq LIMIT 1"
);

/// The statements, for the door-wide plan guard.
pub const STATEMENTS: [&str; 4] = [WRITERS, REASON, BY_ID, ROW];

fn alias_in<'a>(names: &'a HashMap<String, String>, id: &'a str) -> &'a str {
    names.get(id).map_or(id, String::as_str)
}

fn shown_alias(names: &HashMap<String, String>, id: Option<&str>) -> Py {
    id.map_or(Py::None, |id| Py::str(alias_in(names, id)))
}

fn act_by_id(scope: &mut dyn ReadScope, id: &str) -> Result<Option<Act>, OpError> {
    let mut found = None;
    scope.query(BY_ID, &[Param::Text(id)], &mut |row| {
        found = Some(Act::read(row, 0)?);
        Ok(Flow::Stop)
    })?;
    Ok(found)
}

fn parts_in(body_json: &str) -> Result<Vec<Py>, OpError> {
    // `(v.pop("body") or {}).get("parts", [])`.
    let body = py_body(body_json)?;
    if !body.truthy() {
        return Ok(Vec::new());
    }
    if !body.is_dict() {
        return Err(python_says("a version's body that is not an object"));
    }
    match body.get("parts") {
        None => Ok(Vec::new()),
        Some(Py::List(parts)) => Ok(parts.clone()),
        Some(_) => Err(python_says("a version's parts that are not a list")),
    }
}

/// `line_deletion`: the earliest deletion ending any line that leads on from `root`.
#[allow(clippy::type_complexity)]
fn branch_deletion(
    scope: &mut dyn ReadScope,
    root: &str,
) -> Result<Option<(String, f64, Option<String>, String)>, OpError> {
    let mut seen: HashSet<String> = HashSet::from([root.to_owned()]);
    let mut todo = vec![root.to_owned()];
    let mut found: Option<(String, f64, Option<String>, String)> = None;
    while let Some(current) = todo.pop() {
        let id = Id(current);
        let later: Vec<String> = standing_many(scope, std::slice::from_ref(&id), None)?
            .remove(&id)
            .map(|state| state.superseded_by.into_iter().map(|id| id.0).collect())
            .unwrap_or_default();
        for next in later {
            if !seen.insert(next.clone()) {
                continue;
            }
            let Some(held) = entry_row(scope, &next)? else {
                continue;
            };
            if held.is_deletion {
                if found.as_ref().is_none_or(|earlier| held.at < earlier.1) {
                    found = Some((next, held.at, held.by, held.body));
                }
            } else {
                todo.push(next);
            }
        }
        if seen.len() > 512 {
            return Err(python_says("a line with more than 512 versions"));
        }
    }
    Ok(found)
}

const ROW: &str = "SELECT family, def_name, link_relation, attributed_to, recorded_at, body \
     FROM entry WHERE id = ?1 LIMIT 1";

struct Row {
    is_deletion: bool,
    at: f64,
    by: Option<String>,
    body: String,
}

fn entry_row(scope: &mut dyn ReadScope, id: &str) -> Result<Option<Row>, OpError> {
    let mut found = None;
    scope.query(ROW, &[Param::Text(id)], &mut |row| {
        let node =
            reads::text(row, 0)?.as_deref() == Some("entry") && reads::text(row, 2)?.is_none();
        found = Some(Row {
            is_deletion: node && reads::text(row, 1)?.as_deref() == Some("deletion"),
            at: reads::as_f64(&reads::number(row, 4)?),
            by: reads::text(row, 3)?,
            body: reads::text(row, 5)?.unwrap_or_default(),
        });
        Ok(Flow::Stop)
    })?;
    Ok(found)
}

/// `(d["body"] or {}).get("reason") or None`.
fn reason_of(body_json: &str) -> Result<Py, OpError> {
    let body = py_body(body_json)?;
    if !body.truthy() {
        return Ok(Py::None);
    }
    if !body.is_dict() {
        return Err(python_says("a deletion's body that is not an object"));
    }
    Ok(body
        .get("reason")
        .filter(|reason| reason.truthy())
        .cloned()
        .unwrap_or(Py::None))
}

/// `history_view` of the line `turn` is the root of, its versions' parts still as stored.
pub(crate) fn history(scope: &mut dyn ReadScope, turn: &str, line: &Line) -> Result<Py, OpError> {
    let mut deletion = line.deletion.as_ref().map(|d| {
        (
            d.id.clone(),
            d.recorded_at,
            d.attributed_to.clone(),
            d.body_json.clone(),
        )
    });
    if deletion.is_none() && !line.versions.is_empty() {
        deletion = branch_deletion(scope, turn)?;
    }
    let ids = id_list(line.versions.iter().map(|v| v.id.as_str()));
    let mut written: HashMap<String, Option<String>> = HashMap::new();
    scope.query(WRITERS, &[Param::Text(&ids)], &mut |row| {
        written.insert(
            reads::text(row, 0)?.unwrap_or_default(),
            reads::text(row, 1)?,
        );
        Ok(Flow::Continue)
    })?;
    let mut who: Vec<String> = line
        .versions
        .iter()
        .filter_map(|v| v.attributed_to.clone())
        .chain(deletion.iter().filter_map(|d| d.2.clone()))
        .collect();
    who.sort();
    who.dedup();
    let names = aliases(scope, &who)?;
    let mut rows = Vec::with_capacity(line.versions.len());
    for (i, version) in line.versions.iter().enumerate() {
        let mut because = Py::None;
        if i > 0 {
            let older = line.versions[i - 1].id.as_str();
            let mut link = None;
            scope.query(
                REASON,
                &[Param::Text(&version.id), Param::Text(older)],
                &mut |row| {
                    link = reads::text(row, 0)?;
                    Ok(Flow::Stop)
                },
            )?;
            if let Some(body) = link {
                let body = py_body(&body)?;
                if body.truthy() && !body.is_dict() {
                    return Err(python_says("a link's body that is not an object"));
                }
                because = body.get("reason").cloned().unwrap_or(Py::None);
            }
        }
        rows.push(dict([
            ("entry", Py::str(&version.id)),
            ("version", Py::int(i + 1)),
            ("at", Py::Float(version.recorded_at)),
            ("by", Py::opt_str(version.attributed_to.as_deref())),
            (
                "by_alias",
                shown_alias(&names, version.attributed_to.as_deref()),
            ),
            (
                "written_by",
                Py::opt_str(written.get(&version.id).and_then(Option::as_deref)),
            ),
            ("because", because),
            (
                "current",
                Py::Bool(i + 1 == line.versions.len() && deletion.is_none()),
            ),
            ("parts", Py::List(parts_in(&version.body_json)?)),
        ]));
    }
    let deleted = match &deletion {
        None => Py::None,
        Some((record, at, by, body)) => dict([
            ("record", Py::str(record)),
            ("at", Py::Float(*at)),
            ("by", Py::opt_str(by.as_deref())),
            ("by_alias", shown_alias(&names, by.as_deref())),
            ("because", reason_of(body)?),
        ]),
    };
    Ok(dict([
        ("entry", Py::str(turn)),
        ("versions", Py::List(rows)),
        (
            "current",
            Py::opt_str(line.versions.last().map(|v| v.id.as_str())),
        ),
        ("deleted", deleted),
    ]))
}

/// A filing or link made from a Turn, in the record's order.
#[derive(Clone)]
pub(crate) struct Filing {
    pub(crate) link: String,
    pub(crate) relation: String,
    pub(crate) to: String,
    pub(crate) by: Option<String>,
    pub(crate) at: f64,
}

/// What a Turn is filed under and shown in.
#[derive(Default)]
pub(crate) struct Filed {
    /// `topics_of(turn, shown_in)`.
    pub(crate) topics: Vec<Py>,
    /// `linked_into(turn)`.
    pub(crate) linked_into: Vec<Py>,
    /// `_filing_view` of each of `filings_of(turn)`; empty unless asked for.
    pub(crate) filings: Vec<Py>,
}

/// What [`filed`] reads of filings: each link's standing, and each Topic's home. For many Turns'
/// filings at once, or one Turn's.
#[derive(Default)]
pub(crate) struct FiledReads {
    standing: HashMap<Id, mentis_rules::Standing>,
    /// The links whose standing was asked, and the Topics whose home was.
    links: HashSet<String>,
    topics: HashSet<String>,
    homes: HashMap<String, String>,
}

impl FiledReads {
    pub(crate) fn read(scope: &mut dyn ReadScope, filings: &[&Filing]) -> Result<Self, OpError> {
        let mut out = FiledReads::default();
        if filings.is_empty() {
            return Ok(out);
        }
        let links: Vec<Id> = filings.iter().map(|f| Id(f.link.clone())).collect();
        out.standing = standing_many(scope, &links, None)?;
        out.links = filings.iter().map(|f| f.link.clone()).collect();
        let topics: Vec<&str> = filings
            .iter()
            .filter(|f| f.relation == reads::ABOUT_TOPIC && out.ended_by(&f.link).is_empty())
            .map(|f| f.to.as_str())
            .collect();
        // `conversation_of_topic`: the first `topic-of` link from each.
        out.homes = reads::first_to(&reads::links_from(scope, reads::TOPIC_OF, &topics)?);
        out.topics = topics.into_iter().map(str::to_owned).collect();
        Ok(out)
    }

    fn ended_by(&self, link: &str) -> &[Id] {
        self.standing
            .get(&Id(link.to_owned()))
            .map_or(&[][..], |state| state.superseded_by.as_slice())
    }

    /// Whether these reads hold all that `filings` asks.
    fn cover(&self, filings: &[Filing]) -> bool {
        filings.iter().all(|f| {
            self.links.contains(&f.link)
                && (f.relation != reads::ABOUT_TOPIC
                    || !self.ended_by(&f.link).is_empty()
                    || self.topics.contains(&f.to))
        })
    }
}

/// `topics_of`, `linked_into` and, where `history` is asked, `filings_of`. `ahead` is what was read
/// for many Turns at once; what it doesn't hold is read here.
pub(crate) fn filed(
    scope: &mut dyn ReadScope,
    filings: &[Filing],
    shown_in: &str,
    history: bool,
    ahead: Option<&FiledReads>,
) -> Result<Filed, OpError> {
    let mut out = Filed::default();
    if filings.is_empty() {
        return Ok(out);
    }
    let read_here;
    let held = match ahead.filter(|ahead| ahead.cover(filings)) {
        Some(ahead) => ahead,
        None => {
            read_here = FiledReads::read(scope, &filings.iter().collect::<Vec<_>>())?;
            &read_here
        }
    };
    let ended_by = |link: &str| held.ended_by(link);
    let homes = &held.homes;
    let topics: Vec<&str> = filings
        .iter()
        .filter(|f| f.relation == reads::ABOUT_TOPIC && ended_by(&f.link).is_empty())
        .map(|f| f.to.as_str())
        .collect();
    out.topics = topics
        .iter()
        .filter(|topic| homes.get(**topic).map(String::as_str) == Some(shown_in))
        .map(|topic| Py::str(*topic))
        .collect();
    out.linked_into = filings
        .iter()
        .filter(|f| f.relation == reads::LINKED_INTO && ended_by(&f.link).is_empty())
        .map(|f| Py::str(&f.to))
        .collect();
    if !history {
        return Ok(out);
    }
    let targets: Vec<Id> = filings.iter().map(|f| Id(f.to.clone())).collect();
    let named = now_reads(scope, &targets)?;
    // The first of each link's superseding entries that is a deletion.
    let mut endings: Vec<Option<(String, Row)>> = Vec::with_capacity(filings.len());
    for filing in filings {
        let mut ending = None;
        for by in ended_by(&filing.link) {
            if let Some(held) = entry_row(scope, &by.0)?
                && held.is_deletion
            {
                ending = Some((by.0.clone(), held));
                break;
            }
        }
        endings.push(ending);
    }
    let mut who: Vec<String> = filings
        .iter()
        .filter_map(|f| f.by.clone())
        .chain(endings.iter().flatten().filter_map(|(_, e)| e.by.clone()))
        .collect();
    who.sort();
    who.dedup();
    let names = aliases(scope, &who)?;
    for (filing, ending) in filings.iter().zip(endings) {
        let name = match named.get(&Id(filing.to.clone())) {
            None => Py::None,
            Some(reading) if reading.python_says => {
                return Err(python_says("a filing's destination this can't read"));
            }
            Some(reading) => {
                let body = py_body(&reading.body_json)?;
                if body.truthy() && !body.is_dict() {
                    return Err(python_says("a destination's body that is not an object"));
                }
                body.get("name").cloned().unwrap_or(Py::None)
            }
        };
        let ended = match ending {
            None => Py::None,
            Some((record, held)) => {
                let body = py_body(&held.body)?;
                if body.truthy() && !body.is_dict() {
                    return Err(python_says("a deletion's body that is not an object"));
                }
                dict([
                    ("record", Py::str(record)),
                    ("at", Py::Float(held.at)),
                    ("by", Py::opt_str(held.by.as_deref())),
                    ("because", body.get("reason").cloned().unwrap_or(Py::None)),
                    ("by_alias", shown_alias(&names, held.by.as_deref())),
                ])
            }
        };
        out.filings.push(dict([
            ("link", Py::str(&filing.link)),
            ("relation", Py::str(&filing.relation)),
            ("to", Py::str(&filing.to)),
            ("at", Py::Float(filing.at)),
            ("by", Py::opt_str(filing.by.as_deref())),
            ("ended", ended),
            ("by_alias", shown_alias(&names, filing.by.as_deref())),
            ("name", name),
        ]));
    }
    Ok(out)
}

/// The request a `work-discovered` act names first in its `about`.
fn discovered_named(act: &Act) -> Result<Option<String>, OpError> {
    let about = act.about_items()?;
    Ok(match about.first() {
        None => None,
        Some(first) => first.string()?,
    })
}

/// An act by its id, from what was read ahead where it was asked there.
fn looked_up(
    scope: &mut dyn ReadScope,
    ahead: Option<&DiscoveredReads>,
    id: &str,
) -> Result<Option<Act>, OpError> {
    match ahead.and_then(|ahead| ahead.acts.get(id)) {
        Some(found) => Ok(found.clone()),
        None => act_by_id(scope, id),
    }
}

/// What [`discovered_under`] reads, for many Turns' findings at once: the requests their acts name
/// and the requests those were caused by (`None` where the record holds no such act), and where
/// each of those requests' Turns lives and its number there.
#[derive(Default)]
pub(crate) struct DiscoveredReads {
    acts: HashMap<String, Option<Act>>,
    /// The Turns whose homes and numbers were read.
    placed: HashSet<String>,
    homes: HashMap<String, String>,
    numbers: HashMap<String, i64>,
}

impl DiscoveredReads {
    /// Of these Turns' acts, each Turn's all, in order.
    pub(crate) fn read<'a>(
        scope: &mut dyn ReadScope,
        turns: impl Iterator<Item = &'a [Act]>,
    ) -> Result<Self, OpError> {
        let mut out = DiscoveredReads::default();
        let found: Vec<&Act> = turns
            .filter_map(|acts| acts.iter().find(|a| a.is("work-discovered")))
            .collect();
        if found.is_empty() {
            return Ok(out);
        }
        // A finding whose `about` this can't read is read alone, and says so there.
        let named: Vec<String> = found
            .iter()
            .filter_map(|act| discovered_named(act).ok().flatten())
            .filter(|id| !id.is_empty())
            .collect();
        out.look_up(scope, &named)?;
        let parents: Vec<String> = found
            .iter()
            .filter_map(|act| {
                let named = discovered_named(act).ok()?;
                let expectation = named
                    .filter(|id| !id.is_empty())
                    .and_then(|id| out.acts.get(&id).cloned().flatten());
                expectation
                    .and_then(|e| e.caused_by)
                    .filter(|id| !id.is_empty())
                    .or_else(|| act.caused_by.clone())
                    .filter(|id| !id.is_empty())
            })
            .collect();
        out.look_up(scope, &parents)?;
        let turns: Vec<String> = crate::views::once(
            parents
                .iter()
                .filter_map(|id| out.acts.get(id).cloned().flatten())
                .filter_map(|parent| parent.turn.filter(|turn| !turn.is_empty())),
        );
        if turns.is_empty() {
            return Ok(out);
        }
        let asked: Vec<&str> = turns.iter().map(String::as_str).collect();
        out.homes = reads::homes_of(scope, &asked)?;
        out.numbers = reads::numbers_of(scope, &out.homes)?;
        out.placed = turns.into_iter().collect();
        Ok(out)
    }

    /// Each of `ids` not read yet: the act, or `None`, as [`act_by_id`] answers it.
    fn look_up(&mut self, scope: &mut dyn ReadScope, ids: &[String]) -> Result<(), OpError> {
        let wanted = crate::views::once(
            ids.iter()
                .filter(|id| !self.acts.contains_key(*id))
                .cloned(),
        );
        if wanted.is_empty() {
            return Ok(());
        }
        let asked = id_list(wanted.iter().map(String::as_str));
        for act in crate::forms::read_acts(scope, crate::forms::BY_ID, &asked)? {
            // `ORDER BY seq LIMIT 1`: the first.
            self.acts.entry(act.id.clone()).or_insert(Some(act));
        }
        for id in wanted {
            self.acts.entry(id).or_insert(None);
        }
        Ok(())
    }
}

/// `_discovered_under`: which request's Turn a finding was discovered under.
/// `known` is a whole Conversation's numbers that the caller has ranked (its home, then each Turn's
/// number): a Turn at home there is not ranked again.
pub(crate) fn discovered_under(
    scope: &mut dyn ReadScope,
    acts: &[Act],
    known: Option<(&str, &HashMap<String, i64>)>,
    ahead: Option<&DiscoveredReads>,
) -> Result<Py, OpError> {
    let Some(act) = acts.iter().find(|a| a.is("work-discovered")) else {
        return Ok(Py::None);
    };
    let named = discovered_named(act)?;
    let expectation = match named.as_deref() {
        Some(id) if !id.is_empty() => looked_up(scope, ahead, id)?,
        _ => None,
    };
    let parent_id = expectation
        .and_then(|e| e.caused_by)
        .filter(|id| !id.is_empty())
        .or_else(|| act.caused_by.clone());
    let parent = match parent_id.as_deref() {
        Some(id) if !id.is_empty() => looked_up(scope, ahead, id)?,
        _ => None,
    };
    let held = parent.is_some();
    let Some((turn, conversation)) = parent.and_then(|p| {
        p.turn
            .filter(|turn| !turn.is_empty())
            .map(|turn| (turn, p.conversation))
    }) else {
        return Ok(dict([
            ("turn", Py::None),
            ("number", Py::None),
            ("conversation", Py::None),
            ("expectation", Py::opt_str(parent_id.as_deref())),
            ("source", Py::str("unknown")),
            (
                "why",
                Py::str(if held {
                    "the request it was discovered under has no Turn"
                } else {
                    "the request it was discovered under is not in this record"
                }),
            ),
        ]));
    };
    let ahead = ahead.filter(|ahead| ahead.placed.contains(&turn));
    let homes = match ahead {
        Some(ahead) => ahead
            .homes
            .get(&turn)
            .map(|home| HashMap::from([(turn.clone(), home.clone())]))
            .unwrap_or_default(),
        None => reads::homes_of(scope, &[turn.as_str()])?,
    };
    let ranked = known.and_then(|(home, numbers)| {
        (homes.get(&turn).map(String::as_str) == Some(home))
            .then(|| numbers.get(&turn).copied())
            .flatten()
    });
    let number = match (ranked, ahead) {
        (Some(number), _) => Some(number),
        (None, Some(ahead)) => ahead.numbers.get(&turn).copied(),
        (None, None) => reads::numbers_of(scope, &homes)?.get(&turn).copied(),
    };
    Ok(dict([
        ("turn", Py::str(&turn)),
        ("number", number.map_or(Py::None, Py::int)),
        ("conversation", Py::opt_str(conversation.as_deref())),
        ("expectation", Py::opt_str(parent_id.as_deref())),
        ("source", Py::str("computed")),
        (
            "why",
            Py::str("the work-discovered act is caused by the request whose Turn this is"),
        ),
    ]))
}

/// `recovered`: the recovery that stands for a reply nothing in Mentis saw arrive.
pub(crate) fn recovered(scope: &mut dyn ReadScope, acts: &[Act]) -> Result<Py, OpError> {
    for act in acts.iter().filter(|a| a.is("result-recovered")) {
        let detail = py_body(act.detail()?.text())?;
        if detail.truthy() && !detail.is_dict() {
            return Err(python_says("a recovery's detail that is not an object"));
        }
        if detail.get("response_owner").and_then(Py::as_str) == Some("respond") {
            continue;
        }
        let evidence = detail.get("evidence").filter(|e| e.truthy());
        if evidence.is_some_and(|e| !e.is_dict()) {
            return Err(python_says("a recovery's evidence that is not an object"));
        }
        let Some(by) = act.actor.as_deref() else {
            return Err(python_says("a recovery by nobody"));
        };
        let names = aliases(scope, &[by.to_owned()])?;
        return Ok(dict([
            ("act", Py::str(&act.id)),
            ("by", Py::str(by)),
            ("by_alias", Py::str(alias_in(&names, by))),
            ("at", Py::Float(act.at)),
            ("because", Py::opt_str(act.because.as_deref())),
            (
                "source",
                evidence
                    .and_then(|e| e.get("source"))
                    .cloned()
                    .unwrap_or(Py::None),
            ),
        ]));
    }
    Ok(Py::None)
}

/// The most replies climbed to find a thread's root.
const MOST_DEPTH: usize = 512;

/// `_root_of_turn`: the thread `turn` is in, climbing only Turns of `home`; of a cycle, the oldest.
pub(crate) fn thread_root_of(
    scope: &mut dyn ReadScope,
    turn: &str,
    home: &str,
) -> Result<String, OpError> {
    let mut walked = vec![turn.to_owned()];
    let mut up = turn.to_owned();
    loop {
        let next = reads::links_from(scope, reads::REPLIES_TO, &[up.as_str()])?
            .into_iter()
            .next()
            .map(|link| link.to);
        let Some(next) = next else {
            return Ok(up);
        };
        let here = reads::homes_of(scope, &[next.as_str()])?;
        if here.get(&next).map(String::as_str) != Some(home)
            || !reads::heads(scope, &[next.as_str()])?
                .get(&next)
                .is_some_and(reads::Head::is_post)
        {
            return Ok(up);
        }
        if walked.contains(&next) {
            // A cycle: `climb`'s ring is everything walked, and the oldest of it is the root.
            let ring: Vec<&str> = walked.iter().map(String::as_str).collect();
            let homes = reads::homes_of(scope, &ring)?;
            let numbers = reads::numbers_of(scope, &homes)?;
            return walked
                .iter()
                .min_by_key(|id| (numbers.get(*id).copied().unwrap_or(0), (*id).clone()))
                .cloned()
                .ok_or_else(|| python_says("a reply cycle with nothing in it"));
        }
        if walked.len() >= MOST_DEPTH {
            return Err(python_says("a reply chain deeper than 512 Turns"));
        }
        walked.push(next.clone());
        up = next;
    }
}

/// What `_turn_view` makes of a Turn's parts: an anchor part resolved now, any other part that
/// names an artifact described.
pub(crate) fn annotated_parts(
    scope: &mut dyn ReadScope,
    window: Option<&Window>,
    parts: &[Py],
    ahead: Option<PartsAhead<'_>>,
) -> Result<Vec<Py>, OpError> {
    let mut anchors = Vec::new();
    for part in parts {
        if !part.is_dict() {
            return Err(python_says("a Turn's part that is not an object"));
        }
        if part.get("type").and_then(Py::as_str) == Some("anchor") {
            let named = part
                .get("ref")
                .and_then(Py::as_str)
                .ok_or_else(|| python_says("an anchor part naming nothing"))?;
            anchors.push(named);
        }
    }
    // Views read ahead are used where every anchor here was viewed; a refusal among them is read
    // again here, so that it is what is said.
    let viewed = ahead.and_then(|ahead| {
        anchors
            .iter()
            .map(|aid| match ahead.anchor_views.get(*aid) {
                Some(Ok(keys)) => Some(((*aid).to_owned(), Ok(keys.clone()))),
                _ => None,
            })
            .collect::<Option<HashMap<_, _>>>()
    });
    let mut views = match viewed {
        Some(views) => views,
        None => crate::annotations::anchor_views(scope, &anchors)?,
    };
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        if part.get("type").and_then(Py::as_str) != Some("anchor") {
            out.push(artifact_part(
                scope,
                window,
                part,
                ahead.map(|ahead| ahead.described),
            )?);
            continue;
        }
        let named = part.get("ref").and_then(Py::as_str).unwrap_or_default();
        let keys = match views.get(named) {
            Some(Ok(keys)) => keys.clone(),
            _ => {
                // Taken out so the refusal itself is what is said.
                return Err(match views.remove(named) {
                    Some(Err(error)) => error,
                    _ => python_says("an anchor this can't resolve"),
                });
            }
        };
        let mut annotated = part.clone();
        for (key, value) in keys {
            annotated.set(&key, value);
        }
        out.push(annotated);
    }
    Ok(out)
}

/// What a flow read ahead for its Turns' parts.
#[derive(Clone, Copy)]
pub(crate) struct PartsAhead<'a> {
    pub(crate) anchor_views: &'a HashMap<String, crate::annotations::AnchorKeys>,
    pub(crate) described: &'a objects::Described,
}

/// The reference `artifacts.annotate_part` describes for this part, if it describes one: a part
/// that is an object, not text, acquired or an object part, whose `ref` is non-empty text (any other
/// `ref` names nothing the record holds, and the part is left as it is).
pub(crate) fn artifact_ref(part: &Py) -> Option<&str> {
    if !part.is_dict()
        || matches!(
            part.get("type").and_then(Py::as_str),
            Some("text" | "acquired" | "object")
        )
    {
        return None;
    }
    part.get("ref").and_then(Py::as_str).filter(|r| !r.is_empty())
}

/// `artifacts.annotate_part`. `ahead` is what a flow read of the references its parts name.
pub(crate) fn artifact_part(
    scope: &mut dyn ReadScope,
    window: Option<&Window>,
    part: &Py,
    ahead: Option<&objects::Described>,
) -> Result<Py, OpError> {
    let Some(named) = artifact_ref(part) else {
        return Ok(part.clone());
    };
    let Some(window) = window else {
        return Err(python_says("an artifact part, with no Brain to look in"));
    };
    let read_here;
    let described = match ahead.filter(|ahead| ahead.covers(named)) {
        Some(ahead) => ahead,
        None => {
            read_here = objects::read_described(scope, &[named.to_owned()])?;
            &read_here
        }
    };
    let mut out = part.clone();
    if let Some(about) = objects::annotated_artifact(window, described, named)? {
        out.set("artifact", about);
    }
    Ok(out)
}
