//! The whole Brain, as something that can be drawn in space (`mentis/operational/space.py`):
//! `GET /api/space` and `GET /api/space/said`.
//!
//! Reads only; nothing is written. Reuses [`crate::vocabulary::Vocabulary`] for declared Kinds,
//! [`mentis_rules::now`] for current readings (`presented`, `ROOT_IDENTITY`), and
//! [`crate::erased_shape`] so attested erasures read as empty shapes and never re-materialise
//! erased content.

use std::collections::{HashMap, HashSet};

use mentis_record::pyjson::{self, Py, dict};
use mentis_record::{Flow, Param, ReadScope, Value};
use mentis_rules::now::{Entry as RulesEntry, Held, Lines, presented};

use crate::stored::python_says;
use crate::views::ViewRow;
use crate::vocabulary::Vocabulary;
use crate::window::reads::text;
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, python};

/// Heights, top first.
const LAYERS: [&str; 7] = ["how", "that", "other", "place", "who", "said", "material"];
/// Layers a reader is always offered, whether or not anything is in them.
const ALWAYS: [&str; 5] = ["how", "that", "place", "who", "said"];

const PLACE: [&str; 2] = ["conversation", "topic"];
const SAID: [&str; 4] = ["contribution", "anchor", "reaction", "observation"];
const NOT_DRAWN: [&str; 3] = ["deletion", "whole-brain", "runtime-default"];
const NOT_EDGES: [&str; 3] = ["establishes", "produced", "in-conversation"];
const ROOT_IDENTITY: [&str; 4] = ["contribution", "topic", "conversation", "participant"];

/// Enough words to recognise a thing by.
const SAID_AT_MOST: usize = 140;
/// How much of what a chosen thing says is given.
const SAID_WHEN_CHOSEN: usize = 600;
/// Maximum `cap` a caller may ask for.
pub const CAP_AT_MOST: usize = 20_000;

const ENTRIES_OF_KINDS: &str = "SELECT id, family, def_name, body, attributed_to, recorded_at, seq \
    FROM entry \
    WHERE def_name IN (SELECT value FROM json_each(?1)) AND +family = 'entry' \
      AND link_relation IS NULL \
    ORDER BY seq";

const ADMISSIONS: &str = "SELECT id, family, def_name, body, attributed_to, recorded_at, seq \
    FROM entry \
    WHERE family = 'admission' \
    ORDER BY seq";

/// All links in the Brain for the whole-Brain 3D graph. Skips all admission rows via
/// `idx_entry_family`.
pub const ALL_LINKS: &str = "SELECT id, def_name, link_from, link_to, link_relation \
    FROM entry \
    WHERE family = 'entry' AND link_relation IS NOT NULL \
    ORDER BY seq";

const ACT_CONVERSATIONS: &str = "SELECT id, conversation \
    FROM operational \
    WHERE id IN (SELECT value FROM json_each(?1))";

const ENTRY_BY_ID: &str = "SELECT id, family, def_name, body, attributed_to, recorded_at, \
      link_relation \
    FROM entry \
    WHERE id = ?1 \
    LIMIT 1";

/// Statements registered with the query-plan guard.
pub const STATEMENTS: &[&str] = &[
    ENTRIES_OF_KINDS,
    ADMISSIONS,
    ALL_LINKS,
    ACT_CONVERSATIONS,
    ENTRY_BY_ID,
];

#[derive(Clone, Debug)]
pub struct SpaceArgs {
    pub material: bool,
    pub cap: usize,
}

#[derive(Clone, Debug)]
pub struct SpaceSaidArgs {
    pub entry: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Space;

#[derive(Clone, Copy, Debug, Default)]
pub struct SpaceSaid;

#[derive(Clone, Debug)]
struct RawEntry {
    id: String,
    family: String,
    def_name: Option<String>,
    body_json: String,
    attributed_to: Option<String>,
    recorded_at: Option<f64>,
    seq: i64,
}

#[derive(Clone, Debug)]
struct RawLink {
    id: String,
    relation: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

fn layer_of(kind: &str, knowing: Option<&str>) -> Option<&'static str> {
    if NOT_DRAWN.contains(&kind) {
        return None;
    }
    if PLACE.contains(&kind) {
        return Some("place");
    }
    if kind == "participant" {
        return Some("who");
    }
    if SAID.contains(&kind) {
        return Some("said");
    }
    Some(match knowing {
        Some("how") => "how",
        Some("that") => "that",
        _ => "other",
    })
}

fn layer_rank(layer: &str) -> usize {
    LAYERS.iter().position(|l| *l == layer).unwrap_or(LAYERS.len())
}

fn parse_body(def_name: Option<&str>, raw: &str) -> Result<Py, OpError> {
    let body = pyjson::loads(raw).ok_or_else(|| python_says("an entry body this cannot read"))?;
    Ok(crate::erased_shape(def_name, raw, body))
}

fn read_f64(row: &dyn mentis_record::Row, col: usize) -> Result<Option<f64>, mentis_record::RecordError> {
    match row.value(col)? {
        Value::Null => Ok(None),
        Value::Real(v) => Ok(Some(v)),
        Value::Integer(v) => Ok(Some(v as f64)),
        _ => Ok(None),
    }
}

fn read_i64(row: &dyn mentis_record::Row, col: usize) -> Result<i64, mentis_record::RecordError> {
    match row.value(col)? {
        Value::Integer(v) => Ok(v),
        _ => Ok(0),
    }
}

/// `space._words`: everything this entry says, from its own body, before any cut.
pub(crate) fn words(family: &str, body: &Py) -> Result<Option<String>, OpError> {
    let empty_dict = Py::Dict(Vec::new());
    let body = if body.truthy() { body } else { &empty_dict };
    let Some(fields) = body.as_dict() else {
        return Err(python_says("an entry body that is not an object"));
    };
    let get = |k: &str| fields.iter().rev().find(|(key, _)| key == k).map(|(_, v)| v);
    let truthy = |v: Option<&Py>| v.filter(|val| val.truthy());

    let said: Option<Py> = if family == "admission" {
        truthy(get("locator")).or_else(|| truthy(get("source"))).cloned()
    } else {
        let from_parts = match get("parts") {
            Some(Py::List(parts)) => {
                let mut texts = Vec::new();
                for part in parts {
                    if let Some(pdict) = part.as_dict() {
                        let is_text = pdict
                            .iter()
                            .rev()
                            .find(|(k, _)| k == "type")
                            .is_some_and(|(_, v)| v.as_str() == Some("text"));
                        if is_text {
                            match pdict.iter().rev().find(|(k, _)| k == "text").map(|(_, v)| v) {
                                None => texts.push(""),
                                Some(Py::Str(s)) => texts.push(s.as_str()),
                                Some(_) => {
                                    return Err(python_says("a text part whose text is not text"));
                                }
                            }
                        }
                    }
                }
                let joined = texts.join(" ");
                if joined.is_empty() {
                    None
                } else {
                    Some(Py::Str(joined))
                }
            }
            _ => None,
        };
        from_parts
            .or_else(|| truthy(get("text")).cloned())
            .or_else(|| truthy(get("name")).cloned())
            .or_else(|| truthy(get("alias")).cloned())
            .or_else(|| truthy(get("behaviour")).cloned())
            .or_else(|| truthy(get("title")).cloned())
            .or_else(|| truthy(get("summary")).cloned())
            .or_else(|| {
                fields.iter().find_map(|(_, v)| match v {
                    Py::Str(s) if !python::strip(s).is_empty() => Some(Py::Str(s.clone())),
                    _ => None,
                })
            })
    };

    Ok(match said {
        Some(Py::Str(s)) if !python::strip(&s).is_empty() => Some(s),
        _ => None,
    })
}

/// `space._summary`: one short line, at most 140 characters.
pub(crate) fn summary(family: &str, body: &Py) -> Result<Option<String>, OpError> {
    let Some(said) = words(family, body)? else {
        return Ok(None);
    };
    let head: String = said.chars().take(SAID_AT_MOST * 2).collect();
    let norm = python::words(&head).collect::<Vec<_>>().join(" ");
    if norm.chars().count() > SAID_AT_MOST {
        let mut out: String = norm.chars().take(SAID_AT_MOST - 1).collect();
        out.push('\u{2026}');
        Ok(Some(out))
    } else {
        Ok(Some(norm))
    }
}

/// `space._cut`: at most `most` characters, cut at a sentence end >= 0.7*most if one exists,
/// else at a word boundary > 0.5*most, else hard cut, stripping trailing ` ,;:` before `…`.
pub(crate) fn cut(said: &str, most: usize) -> String {
    let head: String = said.chars().take(most * 2).collect();
    let norm = python::words(&head).collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = norm.chars().collect();
    if chars.len() <= most {
        return norm;
    }
    let window = &chars[..most];
    let last_end = (0..window.len().saturating_sub(1))
        .rev()
        .find(|&i| matches!(window[i], '.' | '!' | '?') && window[i + 1] == ' ');
    if let Some(end) = last_end
        && (end as f64) >= (most as f64) * 0.7
    {
        let mut out: String = window[..=end].iter().collect();
        out.push_str(" \u{2026}");
        return out;
    }
    let space_at = window.iter().rposition(|&c| c == ' ');
    let slice = match space_at {
        Some(at) if (at as f64) > (most as f64) * 0.5 => &window[..at],
        _ => window,
    };
    let trimmed: String = slice.iter().collect();
    let mut out = trimmed.trim_end_matches([' ', ',', ';', ':']).to_owned();
    out.push('\u{2026}');
    out
}

fn to_rules_entry(e: &RawEntry) -> RulesEntry {
    RulesEntry {
        id: e.id.clone(),
        family: e.family.clone(),
        kind: e.def_name.clone(),
        body_json: e.body_json.clone(),
        attributed_to: e.attributed_to.clone(),
        recorded_at: e.recorded_at.unwrap_or(0.0),
        is_link: false,
    }
}

impl ReadOp for SpaceSaid {
    type Args = SpaceSaidArgs;
    type Row = ViewRow;
    const NAME: &'static str = "space-said";
    const BUDGET: Budget = Budget { statements: 5 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        req: &ReadRequest<SpaceSaidArgs>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let entry_py = Py::opt_str(req.args.entry.as_deref());
        let not_found = || {
            dict([
                ("entry", entry_py.clone()),
                ("said", Py::None),
                ("deleted", Py::Bool(false)),
                ("edited", Py::Bool(false)),
                ("why_not", Py::str("this brain cannot read that entry")),
            ])
        };

        let Some(eid) = req.args.entry.as_deref() else {
            return Ok(ReadAnswer {
                rows: vec![ViewRow(not_found())],
                as_of: scope.position(),
                more: None,
                not_searched: Vec::new(),
            });
        };

        let mut found: Option<RulesEntry> = None;
        scope.query(ENTRY_BY_ID, &[Param::Text(eid)], &mut |row| {
            found = Some(RulesEntry {
                id: text(row, 0)?.unwrap_or_default(),
                family: text(row, 1)?.unwrap_or_default(),
                kind: text(row, 2)?,
                body_json: text(row, 3)?.unwrap_or_default(),
                attributed_to: text(row, 4)?,
                recorded_at: read_f64(row, 5)?.unwrap_or(0.0),
                is_link: !matches!(row.value(6)?, Value::Null),
            });
            Ok(Flow::Stop)
        })?;

        let Some(entry) = found else {
            return Ok(ReadAnswer {
                rows: vec![ViewRow(not_found())],
                as_of: scope.position(),
                more: None,
                not_searched: Vec::new(),
            });
        };

        let id_list = mentis_rules::id_list([entry.id.as_str()]);
        let lines = Lines::load(scope, &id_list)?;
        let mut held = Held::default();
        held.0.insert(entry.id.clone(), entry.clone());
        let missing = lines.named_entries(&held);
        if !missing.is_empty() {
            let miss_json = mentis_rules::id_list(missing);
            held.read(scope, &miss_json)?;
        }
        let reading = presented(&entry, &lines, &held);
        let deleted = reading.deleted.is_some();
        let edited = reading.revision.is_some() && !deleted;
        let said = if deleted {
            None
        } else {
            let body = parse_body(entry.kind.as_deref(), &reading.body_json)?;
            words(&entry.family, &body)?.map(|w| cut(&w, SAID_WHEN_CHOSEN))
        };

        let out = dict([
            ("entry", entry_py),
            ("said", Py::opt_str(said.as_deref())),
            ("deleted", Py::Bool(deleted)),
            ("edited", Py::Bool(edited)),
        ]);
        Ok(ReadAnswer {
            rows: vec![ViewRow(out)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

impl ReadOp for Space {
    type Args = SpaceArgs;
    type Row = ViewRow;
    const NAME: &'static str = "space";
    const BUDGET: Budget = Budget { statements: 20 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        req: &ReadRequest<SpaceArgs>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let cap = req.args.cap.min(CAP_AT_MOST);
        let material = req.args.material;

        let vocab = Vocabulary::read(scope)?;
        let kinds = vocab.kinds()?;
        let kind_order = vocab.declared_order()?;
        let sup = vocab.superseding_relation()?;

        let mut kind_knowing: HashMap<String, Option<String>> = HashMap::new();
        let mut drawn_kinds: Vec<String> = Vec::new();
        let mut kind_pos: HashMap<String, usize> = HashMap::new();
        for (pos, kind) in kind_order.iter().enumerate() {
            let knowing = kinds
                .get(kind)
                .and_then(|k| k.knowing.string().ok().flatten());
            if layer_of(kind, knowing.as_deref()).is_some() {
                drawn_kinds.push(kind.clone());
                kind_pos.insert(kind.clone(), pos);
            }
            kind_knowing.insert(kind.clone(), knowing);
        }

        let mut entries: Vec<RawEntry> = Vec::new();
        if !drawn_kinds.is_empty() {
            let list = mentis_rules::id_list(drawn_kinds.iter().map(String::as_str));
            scope.query(ENTRIES_OF_KINDS, &[Param::Text(&list)], &mut |row| {
                entries.push(RawEntry {
                    id: text(row, 0)?.unwrap_or_default(),
                    family: text(row, 1)?.unwrap_or_default(),
                    def_name: text(row, 2)?,
                    body_json: text(row, 3)?.unwrap_or_default(),
                    attributed_to: text(row, 4)?,
                    recorded_at: read_f64(row, 5)?,
                    seq: read_i64(row, 6)?,
                });
                Ok(Flow::Continue)
            })?;
            // Match Python's `for kind in kinds: entries.extend(corpus.entries_of_kind(kind))`
            // so ties on `(rank[layer], -at)` during `cap` truncation resolve identically.
            entries.sort_by_key(|e| {
                (
                    e.def_name
                        .as_deref()
                        .and_then(|k| kind_pos.get(k).copied())
                        .unwrap_or(usize::MAX),
                    e.seq,
                )
            });
        }

        if material {
            scope.query(ADMISSIONS, &[], &mut |row| {
                entries.push(RawEntry {
                    id: text(row, 0)?.unwrap_or_default(),
                    family: text(row, 1)?.unwrap_or_default(),
                    def_name: text(row, 2)?,
                    body_json: text(row, 3)?.unwrap_or_default(),
                    attributed_to: text(row, 4)?,
                    recorded_at: read_f64(row, 5)?,
                    seq: read_i64(row, 6)?,
                });
                Ok(Flow::Continue)
            })?;
        }

        let mut links: Vec<RawLink> = Vec::new();
        scope.query(ALL_LINKS, &[], &mut |row| {
            let def_name = text(row, 1)?.filter(|s| !s.is_empty());
            let link_rel = text(row, 4)?;
            links.push(RawLink {
                id: text(row, 0)?.unwrap_or_default(),
                relation: def_name.or(link_rel),
                from: text(row, 2)?,
                to: text(row, 3)?,
            });
            Ok(Flow::Continue)
        })?;

        // What has been superseded, and what is only a later version.
        let by_id: HashMap<&str, &RawEntry> = entries.iter().map(|e| (e.id.as_str(), e)).collect();
        let mut superseded: HashSet<&str> = HashSet::new();
        let mut later_version: HashSet<&str> = HashSet::new();
        for x in &links {
            if x.relation.as_deref() != Some(sup.as_str()) {
                continue;
            }
            let (frm, to) = (x.from.as_deref(), x.to.as_deref());
            if let Some(to) = to {
                superseded.insert(to);
            }
            if let (Some(frm), Some(to)) = (frm, to)
                && let (Some(old), Some(new)) = (by_id.get(to), by_id.get(frm))
                && let Some(old_kind) = old.def_name.as_deref()
                && ROOT_IDENTITY.contains(&old_kind)
                && new.def_name.as_deref() == Some(old_kind)
            {
                later_version.insert(frm);
            }
        }

        // Preserve insertion order (`drawn` dict in Python).
        let mut drawn_order: Vec<(&RawEntry, String, &'static str)> = Vec::new();
        let mut drawn_idx: HashMap<&str, usize> = HashMap::new();
        for e in &entries {
            if later_version.contains(e.id.as_str()) {
                continue;
            }
            let (kind, layer) = if e.family == "entry" {
                let Some(k) = e.def_name.as_deref() else {
                    continue;
                };
                let knowing = kind_knowing.get(k).and_then(Option::as_deref);
                let Some(l) = layer_of(k, knowing) else {
                    continue;
                };
                (k.to_owned(), l)
            } else {
                ("admission".to_owned(), "material")
            };
            if let Some(&idx) = drawn_idx.get(e.id.as_str()) {
                drawn_order[idx] = (e, kind, layer);
            } else {
                let idx = drawn_order.len();
                drawn_idx.insert(e.id.as_str(), idx);
                drawn_order.push((e, kind, layer));
            }
        }

        // Which Conversation each belongs to, from links that still stand.
        let standing: Vec<&RawLink> = links
            .iter()
            .filter(|x| !superseded.contains(x.id.as_str()))
            .collect();
        let mut out_of: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
        let mut produced_by: HashMap<&str, &str> = HashMap::new();
        for x in &standing {
            let (Some(rel), Some(frm), Some(to)) = (
                x.relation.as_deref(),
                x.from.as_deref(),
                x.to.as_deref(),
            ) else {
                continue;
            };
            if rel == "produced" {
                produced_by.entry(to).or_insert(frm);
            } else if rel != sup.as_str() {
                out_of.entry(rel).or_default().entry(frm).or_insert(to);
            }
        }

        let mut acts: Vec<&str> = produced_by
            .iter()
            .filter(|(eid, _)| drawn_idx.contains_key(*eid))
            .map(|(_, a)| *a)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        acts.sort_unstable();

        let mut act_conv: HashMap<String, Option<String>> = HashMap::new();
        if !acts.is_empty() {
            let list = mentis_rules::id_list(acts.iter().copied());
            scope.query(ACT_CONVERSATIONS, &[Param::Text(&list)], &mut |row| {
                let id = text(row, 0)?.unwrap_or_default();
                let conv = text(row, 1)?;
                act_conv.insert(id, conv);
                Ok(Flow::Continue)
            })?;
        }

        // Batch `presented` for drawn entries that were superseded.
        let touched_ids: Vec<&str> = drawn_order
            .iter()
            .filter(|(e, _, _)| superseded.contains(e.id.as_str()))
            .map(|(e, _, _)| e.id.as_str())
            .collect();
        let mut presented_map: HashMap<String, mentis_rules::Reading> = HashMap::new();
        if !touched_ids.is_empty() {
            let mut held = Held::default();
            for e in &entries {
                if superseded.contains(e.id.as_str()) || later_version.contains(e.id.as_str()) {
                    held.0.insert(e.id.clone(), to_rules_entry(e));
                }
            }
            let list = mentis_rules::id_list(touched_ids.iter().copied());
            let lines = Lines::load(scope, &list)?;
            let missing = lines.named_entries(&held);
            if !missing.is_empty() {
                let miss_json = mentis_rules::id_list(missing);
                held.read(scope, &miss_json)?;
            }
            for &id in &touched_ids {
                if let Some(entry) = held.0.get(id) {
                    presented_map.insert(id.to_owned(), presented(entry, &lines, &held));
                }
            }
        }

        struct PendingNode<'a> {
            entry: &'a str,
            family: &'a str,
            def_name: Option<&'a str>,
            kind: &'a str,
            layer: &'static str,
            conversation: Option<String>,
            at: Option<f64>,
            body_json: Option<String>,
            deleted: bool,
            edited: bool,
            replaced: bool,
        }

        let via = |rel: &str, eid: &str| -> Option<&str> {
            out_of.get(rel).and_then(|m| m.get(eid).copied())
        };

        fn region<'a>(
            eid: &'a str,
            kind: &str,
            depth: u8,
            via: &impl Fn(&str, &str) -> Option<&'a str>,
            drawn_idx: &HashMap<&str, usize>,
            drawn_order: &[(&RawEntry, String, &'static str)],
            produced_by: &HashMap<&str, &str>,
            act_conv: &HashMap<String, Option<String>>,
        ) -> Option<String> {
            if depth > 3 {
                return None;
            }
            if kind == "conversation" {
                return Some(eid.to_owned());
            }
            let hop = if kind == "topic" {
                via("topic-of", eid)
            } else if kind == "contribution" {
                via("in-conversation", eid)
            } else {
                None
            };
            if let Some(h) = hop {
                return Some(h.to_owned());
            }
            for rel in ["anchors-in", "reacts-to", "observes"] {
                if let Some(target) = via(rel, eid)
                    && let Some(&idx) = drawn_idx.get(target)
                {
                    return region(
                        target,
                        &drawn_order[idx].1,
                        depth + 1,
                        via,
                        drawn_idx,
                        drawn_order,
                        produced_by,
                        act_conv,
                    );
                }
            }
            if let Some(placed) = via("scoped-to", eid)
                && drawn_idx.contains_key(placed)
            {
                return Some(placed.to_owned());
            }
            let act = produced_by.get(eid).copied()?;
            act_conv.get(act).cloned().flatten()
        }

        let mut conv_names: Vec<(String, Py)> = Vec::new();
        let mut nodes: Vec<PendingNode<'_>> = Vec::with_capacity(drawn_order.len());
        for (e, kind, layer) in &drawn_order {
            let (deleted, edited, body_json) = if let Some(r) = presented_map.get(&e.id) {
                let del = r.deleted.is_some();
                let ed = r.revision.is_some() && !del;
                (del, ed, r.body_json.clone())
            } else {
                (false, false, e.body_json.clone())
            };

            if kind == "conversation" {
                let body = parse_body(e.def_name.as_deref(), &body_json)?;
                let name = body.get("name").cloned().unwrap_or(Py::None);
                conv_names.push((e.id.clone(), name));
            }

            let where_conv = if kind == "participant" {
                None
            } else {
                region(
                    &e.id,
                    kind,
                    0,
                    &via,
                    &drawn_idx,
                    &drawn_order,
                    &produced_by,
                    &act_conv,
                )
            };
            let conversation = where_conv.filter(|w| drawn_idx.contains_key(w.as_str()));
            let replaced = superseded.contains(e.id.as_str())
                && !deleted
                && !ROOT_IDENTITY.contains(&kind.as_str());

            nodes.push(PendingNode {
                entry: &e.id,
                family: &e.family,
                def_name: e.def_name.as_deref(),
                kind,
                layer: *layer,
                conversation,
                at: e.recorded_at,
                body_json: if deleted { None } else { Some(body_json) },
                deleted,
                edited,
                replaced,
            });
        }

        let total = nodes.len();
        if total > cap {
            nodes.sort_by(|a, b| {
                layer_rank(a.layer)
                    .cmp(&layer_rank(b.layer))
                    .then_with(|| {
                        let at_a = -(a.at.unwrap_or(0.0));
                        let at_b = -(b.at.unwrap_or(0.0));
                        at_a.total_cmp(&at_b)
                    })
            });
            nodes.truncate(cap);
        }

        let kept: HashSet<&str> = nodes.iter().map(|n| n.entry).collect();
        nodes.sort_by(|a, b| {
            let at_a = a.at.unwrap_or(0.0);
            let at_b = b.at.unwrap_or(0.0);
            at_a.total_cmp(&at_b).then_with(|| a.entry.cmp(b.entry))
        });

        let mut py_nodes: Vec<Py> = Vec::with_capacity(nodes.len());
        let mut present: HashSet<&str> = HashSet::new();
        for n in &nodes {
            present.insert(n.layer);
            let sum = match n.body_json.as_deref() {
                Some(raw) => {
                    let body = parse_body(n.def_name, raw)?;
                    summary(n.family, &body)?
                }
                None => None,
            };
            let at_py = match n.at {
                Some(v) => Py::Float(v),
                None => Py::None,
            };
            py_nodes.push(dict([
                ("entry", Py::str(n.entry)),
                ("kind", Py::str(n.kind)),
                ("layer", Py::str(n.layer)),
                ("conversation", Py::opt_str(n.conversation.as_deref())),
                ("at", at_py),
                ("summary", Py::opt_str(sum.as_deref())),
                ("deleted", Py::Bool(n.deleted)),
                ("edited", Py::Bool(n.edited)),
                ("replaced", Py::Bool(n.replaced)),
            ]));
        }

        let mut py_edges: Vec<Py> = Vec::new();
        for x in &standing {
            let (Some(rel), Some(frm), Some(to)) = (
                x.relation.as_deref(),
                x.from.as_deref(),
                x.to.as_deref(),
            ) else {
                continue;
            };
            if NOT_EDGES.contains(&rel) || frm == to || !kept.contains(frm) || !kept.contains(to) {
                continue;
            }
            py_edges.push(dict([
                ("link", Py::str(&x.id)),
                ("from", Py::str(frm)),
                ("to", Py::str(to)),
                ("relation", Py::str(rel)),
            ]));
        }

        let py_convs: Vec<(String, Py)> = conv_names
            .into_iter()
            .filter(|(k, _)| kept.contains(k.as_str()))
            .collect();

        let py_layers: Vec<Py> = LAYERS
            .iter()
            .filter(|&&name| {
                ALWAYS.contains(&name)
                    || present.contains(name)
                    || (name == "material" && material)
            })
            .map(|&name| Py::str(name))
            .collect();

        let omitted = total.saturating_sub(py_nodes.len());
        let out = dict([
            ("nodes", Py::List(py_nodes)),
            ("edges", Py::List(py_edges)),
            ("conversations", Py::Dict(py_convs)),
            ("layers", Py::List(py_layers)),
            ("total", Py::int(total)),
            ("omitted", Py::int(omitted)),
            ("cap", Py::int(cap)),
            ("material", Py::Bool(material)),
        ]);

        Ok(ReadAnswer {
            rows: vec![ViewRow(out)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_handles_sentence_word_and_hard_boundaries() {
        assert_eq!(cut("hello   world\nagain", 600), "hello world again");
        let sentence = format!("{} First done. {}", "a".repeat(450), "b".repeat(250));
        let c = cut(&sentence, 600);
        assert!(c.ends_with("First done. \u{2026}"), "got: {c}");

        let word = format!("{}, {}", "a".repeat(400), "b".repeat(300));
        let c2 = cut(&word, 600);
        assert!(c2.ends_with("aaa\u{2026}"), "trailing comma stripped: {c2}");

        let unbroken = "x".repeat(700);
        let c3 = cut(&unbroken, 600);
        assert_eq!(c3.chars().count(), 601);
        assert!(c3.ends_with('\u{2026}'));
    }

    #[test]
    fn summary_uses_python_char_limits() {
        let long = "é".repeat(150);
        let body = dict([("text", Py::str(long))]);
        let s = summary("entry", &body).unwrap().unwrap();
        assert_eq!(s.chars().count(), 140);
        assert!(s.ends_with('\u{2026}'));
    }
}
