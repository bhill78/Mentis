//! A WORK'S RESULTS, AS RECORDED (`result_destinations.structural`): complete result groups, the
//! Turns that updated the work, and what they were read from -- from the record only, no file is
//! read. Each item carries it as `_result_index` (the owner's routes page and enrich it; the worker
//! op leaves it out) and `update_turns`.
//!
//! The work is walked along its explicit edges -- delegations whose child was not picked up
//! elsewhere, pick-ups under it, follow-ups attached to it, completions carried under it -- and a
//! request caused by it without such an edge is a boundary. Pick-ups and carried completions come
//! from the kept [`Relations`] (Python reads them Brain-wide per projection; the record has no index
//! on those detail fields).

use std::collections::{BTreeSet, HashMap, HashSet};

use mentis_ops::current_work::relations::Relations;
use mentis_record::pyjson::{self, Py};

use super::Ctx;
use crate::artifacts::{Act, R, Rec, fwd};

const EXPECTATION: &str = "expectation-recorded";
const RETURNED: &str = "result-returned";
const RECOVERED: &str = "result-recovered";
const CLAIMED: &str = "outcome-claimed";
const UNVERIFIED: &str = "Referenced here; not verified as produced by this work.";

/// `prefix-` and twelve lowercase hex digits, whole.
fn shaped(s: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| {
        s.strip_prefix(p)
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|hex| {
                hex.len() == 12 && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
    })
}

/// `ADMISSION.fullmatch`.
fn admission(s: &str) -> bool {
    shaped(s, &["adm"])
}

/// `REFERENCE.fullmatch`.
fn reference(s: &str) -> bool {
    shaped(s, &["adm", "ent", "opr"])
}

fn returns(a: &Act) -> bool {
    a.is(RETURNED) || a.is(RECOVERED)
}

/// `d.get("reply_turn") or a.get("turn")`.
fn turn_of(a: &Act) -> R<Option<String>> {
    match a.detail_get("reply_turn")? {
        Some(Py::Str(t)) if !t.is_empty() => Ok(Some(t.clone())),
        Some(v) if v.truthy() => fwd("a reply Turn that isn't an id"),
        _ => Ok(a.turn.clone()),
    }
}

fn truthy(s: Option<&str>) -> Option<&str> {
    s.filter(|s| !s.is_empty())
}

/// `_work_acts(ctx, root)`: every act of the work, the request each belongs to, and the ids read.
fn work_acts(
    rec: &mut Rec<'_, '_>,
    rel: &Relations,
    root: &Act,
    deps: &mut BTreeSet<String>,
) -> R<(HashMap<String, Act>, HashMap<String, String>)> {
    let mut acts: HashMap<String, Act> = HashMap::new();
    let mut owners: HashMap<String, String> = HashMap::new();
    let mut requests: HashSet<String> = HashSet::new();
    let mut frontier: Vec<Act> = vec![root.clone()];
    let add = |deps: &mut BTreeSet<String>, id: Option<&str>| {
        if let Some(id) = truthy(id) {
            deps.insert(id.to_owned());
        }
    };
    while let Some(request) = frontier.pop() {
        let rid = request.id.clone();
        if !requests.insert(rid.clone()) {
            continue;
        }
        add(deps, Some(&rid));
        add(deps, request.turn.as_deref());
        owners.insert(rid.clone(), rid.clone());
        acts.insert(rid.clone(), request);
        let rows = crate::outcomes::own_acts(rec, &rid)?;
        for a in &rows {
            if a.is(EXPECTATION) {
                continue;
            }
            add(deps, Some(&a.id));
            add(deps, a.turn.as_deref());
            add(deps, a.execution.as_deref());
            owners.insert(a.id.clone(), rid.clone());
            acts.insert(a.id.clone(), a.clone());
        }
        // `attach(ref, edge)`: a request across an explicit edge is part of the work
        let attach = |rec: &mut Rec<'_, '_>,
                          deps: &mut BTreeSet<String>,
                          frontier: &mut Vec<Act>,
                          r: Option<&str>,
                          edge: &str|
         -> R<()> {
            let Some(r) = truthy(r) else {
                return Ok(());
            };
            if let Some(req) = rec.act(Some(r))?
                && req.is(EXPECTATION)
            {
                deps.insert(edge.to_owned());
                frontier.push(req);
            }
            Ok(())
        };
        for a in rec.children(&rid)? {
            if !a.is("work-delegated") {
                continue;
            }
            let child = match a.about_first()? {
                None => continue,
                Some(Py::Str(c)) => c.clone(),
                Some(_) => return fwd("a delegation of something that isn't an id"),
            };
            let parent = match rel.picked_under(&child) {
                Some((under, _)) => Some(under.clone()),
                None => rec.act(Some(&child))?.and_then(|req| req.caused_by),
            };
            if parent.as_deref() == Some(rid.as_str()) {
                attach(rec, deps, &mut frontier, Some(&child), &a.id)?;
            }
        }
        for e in rel.pickups_under(&rid) {
            attach(rec, deps, &mut frontier, e.request.as_deref(), &e.act)?;
        }
        for a in rows.iter().filter(|a| a.is("follow-up-attached")) {
            let r = match a.detail_get("request")? {
                Some(Py::Str(r)) => Some(r.clone()),
                Some(v) if v.truthy() => return fwd("a follow-up request that isn't an id"),
                _ => None,
            };
            attach(rec, deps, &mut frontier, r.as_deref(), &a.id)?;
        }
        for e in rel.carried_under(&rid) {
            attach(rec, deps, &mut frontier, e.request.as_deref(), &e.act)?;
        }
    }
    Ok((acts, owners))
}

struct Group {
    id: String,
    source: Py,
    unplaced: bool,
    items: Vec<Item>,
    seq: i64,
}

struct Item {
    r: String,
    kind: &'static str,
    source: Py,
    actionable: bool,
    basis: Vec<Py>,
    association: &'static str,
    reason: Option<&'static str>,
}

/// What a Turn shows now: a TurnLink when it is live, and its presented body.
type Source = (Option<Py>, Option<Py>);

struct Build<'c> {
    ctx: &'c mut Ctx,
    deps: BTreeSet<String>,
    sources: HashMap<Option<String>, Source>,
    groups: Vec<Group>,
}

impl Build<'_> {
    /// `source(turn)`.
    fn source(&mut self, rec: &mut Rec<'_, '_>, turn: Option<&str>) -> R<Source> {
        let key = turn.map(str::to_owned);
        if let Some(got) = self.sources.get(&key) {
            return Ok(got.clone());
        }
        if let Some(t) = truthy(turn) {
            self.deps.insert(t.to_owned());
        }
        let now = match truthy(turn) {
            Some(t) => rec.presented(t)?,
            None => None,
        };
        let live = now.as_ref().is_some_and(|n| {
            !n.deleted && !n.body.get("erased").is_some_and(Py::truthy)
        });
        let link = if live {
            self.ctx.link(rec, turn, None)?
        } else {
            None
        };
        let got = (link, now.map(|n| n.body));
        self.sources.insert(key, got.clone());
        Ok(got)
    }

    /// `group(a, turn)`: the group this act's results go in, by the Turn they were said on.
    fn group(&mut self, rec: &mut Rec<'_, '_>, a: &Act, turn: Option<&str>) -> R<usize> {
        let gid = truthy(turn).map_or_else(|| a.id.clone(), str::to_owned);
        if let Some(i) = self.groups.iter().position(|g| g.id == gid) {
            return Ok(i);
        }
        let (link, _) = self.source(rec, turn)?;
        let seq = match truthy(turn) {
            Some(t) => rec.entry_seq(t)?,
            None => None,
        };
        self.groups.push(Group {
            id: gid,
            source: link.unwrap_or(Py::None),
            unplaced: turn.is_none(),
            items: Vec::new(),
            seq: seq.unwrap_or(a.seq),
        });
        Ok(self.groups.len() - 1)
    }

    /// `add(g, ref, basis, verified=, src=, kind=)`.
    fn add(&mut self, g: usize, r: &str, basis: Py, verified: bool, src: Py, kind: &'static str) {
        self.deps.insert(r.to_owned());
        let items = &mut self.groups[g].items;
        let i = match items.iter().position(|i| i.r == r) {
            Some(i) => i,
            None => {
                items.push(Item {
                    r: r.to_owned(),
                    kind,
                    source: src.clone(),
                    actionable: verified,
                    basis: Vec::new(),
                    association: if verified { "verified" } else { "unverified" },
                    reason: if verified { None } else { Some(UNVERIFIED) },
                });
                items.len() - 1
            }
        };
        let item = &mut items[i];
        if !item.basis.contains(&basis) {
            item.basis.push(basis);
        }
        if verified {
            item.actionable = true;
            item.association = "verified";
            item.reason = None;
            item.source = src;
        }
    }
}

/// `structural(ctx, root)`: `{"groups", "update_turns", "deps"}`, and the ids it read.
pub(crate) fn structural(
    ctx: &mut Ctx,
    rec: &mut Rec<'_, '_>,
    rel: &Relations,
    root: &Act,
) -> R<(Py, BTreeSet<String>)> {
    let mut deps = BTreeSet::new();
    let (acts, owners) = work_acts(rec, rel, root, &mut deps)?;
    let mut rows: Vec<&Act> = acts.values().collect();
    rows.sort_by(|a, b| (a.seq, a.at).partial_cmp(&(b.seq, b.at)).unwrap_or(std::cmp::Ordering::Equal));
    let mut b = Build {
        ctx,
        deps,
        sources: HashMap::new(),
        groups: Vec::new(),
    };
    let mut updates: Vec<(String, Py)> = Vec::new();
    let owner = |a: &Act| owners.get(&a.id).cloned();
    // a raw array is complete: each Admission a run returned, verified when that run's own
    // `artifact-returned` produced it
    for a in &rows {
        if !(returns(a) || a.is(CLAIMED)) {
            continue;
        }
        let Some(work) = owner(a) else {
            continue;
        };
        let turn = turn_of(a)?;
        if let Some(t) = truthy(turn.as_deref())
            && work == root.id
        {
            let (link, _) = b.source(rec, Some(t))?;
            if let Some(link) = link {
                match updates.iter_mut().find(|(k, _)| k == t) {
                    Some(row) => row.1 = link,
                    None => updates.push((t.to_owned(), link)),
                }
            }
        }
        if !returns(a) {
            continue;
        }
        let refs = match a.detail_get("returned_artifacts")? {
            None => Vec::new(),
            Some(Py::List(items)) => items.clone(),
            Some(v) if !v.truthy() => Vec::new(),
            Some(_) => return fwd("returned artifacts that aren't a list"),
        };
        for r in refs {
            let Py::Str(r) = r else {
                continue;
            };
            if !admission(&r) {
                continue;
            }
            let g = b.group(rec, a, turn.as_deref())?;
            let mut verified = false;
            for (link, from) in rec.links_to(&r, "produced")? {
                if !link.is_empty() {
                    b.deps.insert(link);
                }
                if let Some(f) = truthy(from.as_deref()) {
                    b.deps.insert(f.to_owned());
                }
                let made = from.as_deref().and_then(|f| acts.get(f));
                if let Some(made) = made
                    && made.is("artifact-returned")
                    && truthy(a.execution.as_deref()).is_some()
                    && made.execution == a.execution
                    && owner(made).as_deref() == Some(work.as_str())
                {
                    verified = true;
                }
            }
            let src = if verified {
                b.groups[g].source.clone()
            } else {
                Py::None
            };
            let basis = pyjson::dict([
                ("kind", Py::str("returned-by-run")),
                ("act", Py::str(&a.id)),
                ("work", Py::str(&work)),
                ("turn", Py::opt_str(turn.as_deref())),
                ("observation", Py::str(&a.act)),
            ]);
            b.add(g, &r, basis, verified, src, "artifact");
        }
    }
    // only real parts of the result and claim Turns, with their submission
    for a in &rows {
        if !(returns(a) || a.is(CLAIMED)) {
            continue;
        }
        let turn = turn_of(a)?;
        let (link, body) = b.source(rec, turn.as_deref())?;
        let Some(link) = link else {
            continue;
        };
        let parts = match body.as_ref().and_then(|body| body.get("parts")) {
            None | Some(Py::None) => Vec::new(),
            Some(Py::List(parts)) => parts.clone(),
            Some(v) if !v.truthy() => Vec::new(),
            Some(_) => return fwd("Turn parts that aren't a list"),
        };
        for part in parts {
            let Py::Dict(_) = part else {
                continue;
            };
            let Some(Py::Str(kind)) = part.get("type") else {
                continue;
            };
            if kind != "file" && kind != "image" {
                continue;
            }
            let Some(Py::Str(r)) = part.get("ref").cloned() else {
                continue;
            };
            if !admission(&r) {
                continue;
            }
            b.deps.insert(r.clone());
            for (link_id, from) in rec.links_to(&r, "produced")? {
                let made = rec.act(from.as_deref())?;
                if !link_id.is_empty() {
                    b.deps.insert(link_id);
                }
                if let Some(f) = truthy(from.as_deref()) {
                    b.deps.insert(f.to_owned());
                }
                if let Some(made) = made
                    && made.is("artifact-submitted")
                    && made.turn == turn
                {
                    let g = b.group(rec, a, turn.as_deref())?;
                    let basis = pyjson::dict([
                        ("kind", Py::str("attached-to-turn")),
                        ("act", Py::str(&made.id)),
                        ("work", Py::opt_str(owner(a).as_deref())),
                        ("turn", Py::opt_str(turn.as_deref())),
                    ]);
                    b.add(g, &r, basis, true, link.clone(), "artifact");
                }
            }
        }
    }
    // claims are kept as facts, merged into the real producer's group
    for a in &rows {
        if !a.is(CLAIMED) {
            continue;
        }
        let turn = turn_of(a)?;
        let refs = match a.detail_get("results")? {
            None => Vec::new(),
            Some(Py::List(items)) => items.clone(),
            Some(v) if !v.truthy() => Vec::new(),
            Some(_) => return fwd("claimed results that aren't a list"),
        };
        for r in refs {
            let Py::Str(r) = r else {
                continue;
            };
            if !reference(&r) {
                continue;
            }
            b.deps.insert(r.clone());
            let basis = pyjson::dict([
                ("kind", Py::str("authored-result-ref")),
                ("act", Py::str(&a.id)),
                ("work", Py::opt_str(owner(a).as_deref())),
                ("turn", Py::opt_str(turn.as_deref())),
            ]);
            let proven: Vec<usize> = (0..b.groups.len())
                .filter(|g| b.groups[*g].items.iter().any(|i| i.r == r && i.actionable))
                .collect();
            if proven.is_empty() {
                let kind = if admission(&r) { "artifact" } else { "record" };
                let g = b.group(rec, a, turn.as_deref())?;
                b.add(g, &r, basis, false, Py::None, kind);
            } else {
                for g in proven {
                    b.add(g, &r, basis.clone(), false, Py::None, "artifact");
                }
            }
        }
    }
    let Build {
        mut groups, deps, ..
    } = b;
    groups.sort_by(|x, y| (-x.seq, &x.id).cmp(&(-y.seq, &y.id)));
    let groups: Vec<Py> = groups
        .into_iter()
        .map(|g| {
            pyjson::dict([
                ("id", Py::Str(g.id)),
                ("source", g.source),
                ("unplaced", Py::Bool(g.unplaced)),
                (
                    "items",
                    Py::List(
                        g.items
                            .into_iter()
                            .map(|i| {
                                pyjson::dict([
                                    ("ref", Py::Str(i.r)),
                                    ("kind", Py::str(i.kind)),
                                    ("source", i.source),
                                    ("actionable", Py::Bool(i.actionable)),
                                    ("basis", Py::List(i.basis)),
                                    ("association", Py::str(i.association)),
                                    ("reason", Py::opt_str(i.reason)),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ])
        })
        .collect();
    let index = pyjson::dict([
        ("groups", Py::List(groups)),
        (
            "update_turns",
            Py::List(updates.into_iter().map(|(_, l)| l).collect()),
        ),
        (
            "deps",
            Py::List(deps.iter().map(|d| Py::str(d)).collect()),
        ),
    ]);
    Ok((index, deps))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_are_whole_ids_of_their_kinds() {
        assert!(admission("adm-0123456789ab"));
        assert!(!admission("adm-0123456789AB"));
        assert!(!admission("adm-0123456789abc"));
        assert!(!admission("ent-0123456789ab"));
        assert!(reference("ent-0123456789ab") && reference("opr-0123456789ab"));
        assert!(!reference("xyz-0123456789ab"));
    }
}
