//! A work's Workflow, for the drawer: `workflow_change.history` and `changeable`, and
//! `work._workflows` (the activity progress `trunk_status` computes). All read from the record.
//!
//! What this does not word forwards (`fwd`), so the drawer is then Python's.

use std::collections::HashSet;

use mentis_record::pyjson::{self, Py};
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, R, Rec, Stop, fwd, text_col};
use crate::change_workflow::{governed_named, workflows_of};
use crate::resumption::status::{alias, number};

/// `workflow_change.CHANGE`.
const CHANGE: &str = "workflow_change";
const ASSIGNED: &str = "expectation-assigned";

fn refused(e: impl ToString) -> Stop {
    Stop::Write(mentis_record::write::WriteError::Refused { detail: e.to_string() })
}

fn stands(rec: &mut Rec<'_, '_>, ids: &[String]) -> R<HashSet<String>> {
    Ok(crate::artifacts::standings(rec, ids)?
        .into_iter()
        .filter(|(_, (stands, _))| *stands)
        .map(|(id, _)| id)
        .collect())
}

/// `cv.corpus.read([ref])`'s `body.name or None`.
fn name_of(rec: &mut Rec<'_, '_>, r: &str) -> R<Py> {
    if r.is_empty() {
        return Ok(Py::None);
    }
    Ok(match rec.entry(r)? {
        Some(e) => match e.body.get("name") {
            Some(n) if n.truthy() => n.clone(),
            _ => Py::None,
        },
        None => Py::None,
    })
}

fn named(rec: &mut Rec<'_, '_>, refs: &[String]) -> R<Py> {
    let mut out = Vec::with_capacity(refs.len());
    for r in refs {
        out.push(pyjson::dict([("entry", Py::str(r)), ("name", name_of(rec, r)?)]));
    }
    Ok(Py::List(out))
}

fn strings(v: Option<&Py>) -> R<Vec<String>> {
    match v {
        None | Some(Py::None) => Ok(Vec::new()),
        Some(Py::List(items)) => items
            .iter()
            .map(|i| match i {
                Py::Str(s) => Ok(s.clone()),
                _ => fwd("a reference that isn't an id"),
            })
            .collect(),
        Some(v) if !v.truthy() => Ok(Vec::new()),
        Some(_) => fwd("references that aren't a list"),
    }
}

fn changes_of(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<Act>> {
    let mut changes: Vec<Act> = rec
        .children(expectation)?
        .into_iter()
        .filter(|a| a.is(ASSIGNED) && a.detail.get(CHANGE).is_some())
        .collect();
    if changes.iter().any(|a| a.at.is_nan()) {
        return fwd("an act whose `at` isn't a number");
    }
    changes.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(changes)
}

/// `_evidence_label(cv, ref)`.
fn evidence_label(rec: &mut Rec<'_, '_>, r: &str) -> R<Vec<(String, Py)>> {
    if r.starts_with("opr-") {
        let a = rec.act(Some(r))?;
        let turn = a.as_ref().and_then(|a| a.turn.clone());
        let n = match turn.as_deref().filter(|t| !t.is_empty()) {
            Some(t) => number(rec, Some(t))?,
            None => Py::None,
        };
        return Ok(vec![
            ("act".into(), Py::opt_str(a.as_ref().map(|a| a.act.as_str()))),
            ("turn".into(), Py::opt_str(turn.as_deref())),
            ("number".into(), n),
            (
                "conversation".into(),
                Py::opt_str(a.as_ref().and_then(|a| a.conversation.as_deref())),
            ),
        ]);
    }
    let n = number(rec, Some(r))?;
    let turn = if matches!(n, Py::None) { Py::None } else { Py::str(r) };
    Ok(vec![("turn".into(), turn), ("number".into(), n)])
}

/// `workflow_change.history(cv, expectation)`.
pub(crate) fn history(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Py> {
    let Some(act) = rec.act(Some(expectation))? else {
        return fwd("a request the record doesn't hold");
    };
    let detail = act.detail.clone();
    let asked = workflows_of(rec, &strings(detail.get("governed"))?)?;
    let by_alias = match act.actor.as_deref().filter(|a| !a.is_empty()) {
        Some(a) => alias(rec, Some(a))?,
        None => Py::None,
    };
    let from = match detail.get("governed_from") {
        Some(f) if f.truthy() => f.clone(),
        _ if !asked.is_empty() => Py::str("named"),
        _ => Py::None,
    };
    let mut events = vec![pyjson::dict([
        ("kind", Py::str("asked")),
        ("at", Py::Float(act.at)),
        ("by", Py::opt_str(act.actor.as_deref())),
        ("by_alias", by_alias),
        ("workflows", named(rec, &asked)?),
        ("from", from),
        ("continues", detail.get("governed_continues").cloned().unwrap_or(Py::None)),
    ])];
    let changes = changes_of(rec, expectation)?;
    for a in &changes {
        let c = a.detail.get(CHANGE).cloned().unwrap_or(Py::None);
        if !c.is_dict() {
            return fwd("a workflow change that isn't an object");
        }
        let mut evidence = Vec::new();
        for r in strings(c.get("evidence"))? {
            let mut row = vec![("ref".to_owned(), Py::str(&r))];
            row.extend(evidence_label(rec, &r)?);
            evidence.push(Py::Dict(row));
        }
        let by_alias = alias(rec, a.actor.as_deref())?;
        let (from, to) = (strings(c.get("from"))?, strings(c.get("to"))?);
        events.push(pyjson::dict([
            ("kind", Py::str("changed")),
            ("act", Py::str(&a.id)),
            ("at", Py::Float(a.at)),
            ("by", Py::opt_str(a.actor.as_deref())),
            ("by_alias", by_alias),
            ("role", c.get("role").cloned().unwrap_or(Py::None)),
            ("because", Py::opt_str(a.because.as_deref())),
            ("from", named(rec, &from)?),
            ("to", named(rec, &to)?),
            ("evidence", Py::List(evidence)),
            ("runtime", Py::opt_str(a.runtime.as_deref())),
            ("execution", Py::opt_str(a.execution.as_deref())),
        ]));
    }
    let governed = governed_named(rec, &act)?;
    let mut current = workflows_of(rec, &governed)?;
    let last_governed = match changes.last() {
        Some(a) => Some(workflows_of(rec, &strings(a.detail.get("governed"))?)?),
        None => None,
    };
    let origin;
    if !current.is_empty() && last_governed.as_ref().is_some_and(|l| *l == current) {
        origin = "changed";
    } else if !current.is_empty() {
        origin = if detail.get("governed_from").and_then(Py::as_str) == Some("continued") {
            "continued"
        } else {
            "named"
        };
    } else {
        let mut placed = Vec::new();
        for e in governing_now(rec, act.conversation.as_deref(), None)? {
            if !workflows_of(rec, std::slice::from_ref(&e))?.is_empty() {
                placed.push(e);
            }
        }
        placed.sort();
        if placed.is_empty() {
            origin = "none";
        } else {
            current = placed;
            origin = "placed";
        }
    }
    Ok(pyjson::dict([
        ("current", named(rec, &current)?),
        ("origin", Py::str(origin)),
        ("history", Py::List(events)),
    ]))
}

/// `Conversations.governing_now(conversation, (), persona)`, sorted.
pub(crate) fn governing_now(
    rec: &mut Rec<'_, '_>,
    conversation: Option<&str>,
    persona: Option<&str>,
) -> R<Vec<String>> {
    let mut scope = rec.scope();
    match mentis_ops::compose::governing_now(&mut scope, conversation, persona) {
        Ok(v) => Ok(v),
        Err(mentis_ops::OpError::Record(e)) => Err(refused(e)),
        Err(_) => fwd("governing material this does not word"),
    }
}

/// `workflow_change.changeable(cv, expectation)`, for work that is a trunk.
pub(crate) fn changeable(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    owner: Option<&str>,
    met: bool,
) -> R<Py> {
    let said = |owner: bool, why: Option<&str>| {
        pyjson::dict([("owner", Py::Bool(owner)), ("why", Py::opt_str(why))])
    };
    let Some(act) = rec.act(Some(expectation))?.filter(|a| a.is("expectation-recorded")) else {
        return Ok(said(false, Some("not a request")));
    };
    if owner.is_none_or(str::is_empty) {
        return Ok(said(false, Some("this record names no owner")));
    }
    // a delegated step opens as an Operations Work item, but its Workflow is still the work it was
    // asked under: only work in its own right changes Workflow (`work.is_trunk`, as Python's
    // `workflow_change.changeable` and the change route `change_workflow.rs`)
    if !crate::work_api::is_trunk(rec, &act)? {
        return Ok(said(
            false,
            Some(
                concat!(
                    "a decision, an input or a delegated step: its Workflow is the work it was ",
                    "asked under"
                ),
            ),
        ));
    }
    if met {
        return Ok(said(false, Some("the work is met")));
    }
    let governed = governed_named(rec, &act)?;
    let current: HashSet<String> = workflows_of(rec, &governed)?.into_iter().collect();
    let mut kind_ids = Vec::new();
    rec.tx.query(
        crate::mars::admission::ENTRIES_OF_KIND,
        &[Param::Text("workflow")],
        &mut |row| {
            if let Some(id) = text_col(row, 0)? {
                kind_ids.push(id);
            }
            Ok(Flow::Continue)
        },
    )?;
    let candidates: Vec<String> = kind_ids.into_iter().filter(|e| !current.contains(e)).collect();
    let standing = stands(rec, &candidates)?;
    // Governed by several, changing to one of them is a change too (`check`).
    if standing.is_empty() && current.len() < 2 {
        return Ok(said(false, Some("no other standing Workflow to change to")));
    }
    Ok(said(true, None))
}

fn truthy_or(v: Option<&Py>, default: Py) -> Py {
    match v {
        Some(v) if v.truthy() => v.clone(),
        _ => default,
    }
}

/// `_named(cv, ref)`: what a reference is called, for a reader; `None` when not held.
fn called(rec: &mut Rec<'_, '_>, r: &Py) -> R<Py> {
    let Some(r) = r.as_str().filter(|r| !r.is_empty()) else {
        return Ok(Py::None);
    };
    let Some(e) = rec.entry(r)? else {
        return Ok(Py::None);
    };
    if e.def_name.as_deref() == Some("participant") {
        return alias(rec, Some(r));
    }
    for key in ["alias", "name"] {
        if let Some(v) = e.body.get(key).filter(|v| v.truthy()) {
            return Ok(v.clone());
        }
    }
    Ok(Py::None)
}

/// `_discipline(cv, ref)`.
fn discipline(rec: &mut Rec<'_, '_>, r: &Py) -> R<Py> {
    let Some(pinned) = r.as_str() else {
        return fwd("a Discipline reference that isn't an id");
    };
    let (entry, stands, why) = crate::delegate::current_of(rec, pinned)?;
    let shown = entry.clone().unwrap_or_else(|| pinned.to_owned());
    let mut out = pyjson::dict([
        ("entry", Py::str(&shown)),
        ("name", called(rec, &Py::str(&shown))?),
        ("stands", Py::Bool(stands)),
        ("why", Py::opt_str(why)),
    ]);
    if entry.as_deref() != Some(pinned) {
        out.set("pinned", Py::str(pinned));
    }
    Ok(out)
}

/// `work._earlier_workflows(cv, expectation, exp)`.
fn earlier(rec: &mut Rec<'_, '_>, expectation: &str, exp: &Act, named_now: &[String]) -> R<Vec<String>> {
    let mut out = workflows_of(rec, &strings(exp.detail.get("governed"))?)?;
    for a in rec.children(expectation)? {
        if a.is(ASSIGNED)
            && let Some(c) = a.detail.get(CHANGE)
        {
            out.extend(strings(c.get("from"))?);
        }
    }
    let mut seen: Vec<String> = Vec::new();
    for w in out {
        if !named_now.contains(&w) && !seen.contains(&w) {
            seen.push(w);
        }
    }
    Ok(seen)
}

/// `work._workflows(cv, expectation, exp, persona, kids, decisions, order)`.
pub(crate) fn progress(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    exp: &Act,
    persona: &Py,
    kids: &[Py],
    decisions: &[(String, bool, Option<String>)],
) -> R<Py> {
    let persona = match persona {
        Py::Str(p) if !p.is_empty() => Some(p.as_str()),
        v if !v.truthy() => None,
        _ => return fwd("a Persona that isn't an id"),
    };
    let memo = governing_now(rec, exp.conversation.as_deref(), persona)?;
    let governed = governed_named(rec, exp)?;
    let standing = stands(rec, &governed)?;
    let mut named_now: Vec<String> = Vec::new();
    for e in &governed {
        if standing.contains(e) && rec.entry(e)?.is_some() {
            named_now.push(e.clone());
        }
    }
    let earlier = earlier(rec, expectation, exp, &governed)?;
    let mut ids: Vec<String> = Vec::new();
    for id in named_now.iter().chain(memo.iter()).chain(earlier.iter()) {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    // `corpus.read(ids)` answers in the record's own order, not the order asked
    let mut held: Vec<(String, crate::artifacts::Entry)> = Vec::new();
    for id in &ids {
        if let Some(e) = rec.entry(id)? {
            held.push((id.clone(), e));
        }
    }
    held.sort_by(|a, b| a.1.recorded_at.total_cmp(&b.1.recorded_at));
    let mut out = Vec::new();
    for (id, e) in &held {
        let Some(kind) = e.def_name.clone() else { continue };
        if crate::agent_post::fields_with_input(rec, &kind, "activities")?.is_empty() {
            continue;
        }
        let mut line: HashSet<String> = {
            let mut scope = rec.scope();
            mentis_ops::rules::history_of(&mut scope, &mentis_record::Id(id.clone()))
                .map_err(refused)?
                .into_iter()
                .collect()
        };
        line.insert(id.clone());
        let mut mine: Vec<&Py> = Vec::new();
        for k in kids {
            if let Some(activity) = k.get("activity").filter(|a| a.truthy()) {
                let Some(activity) = activity.as_str() else {
                    return fwd("an activity label that isn't text");
                };
                if line.contains(activity.split('#').next().unwrap_or("")) {
                    mine.push(k);
                }
            }
        }
        let former = earlier.contains(id) && !named_now.contains(id) && !memo.contains(id);
        if former && mine.is_empty() {
            continue;
        }
        let placed = !named_now.contains(id) && !former && memo.contains(id);
        let body = &e.body;
        let mut rows = Vec::new();
        for row in crate::delegate::activities_of(rec, id)? {
            let key = row.get("key").cloned().unwrap_or(Py::None);
            let Some(key_text) = key.as_str() else {
                return fwd("an activity key that isn't text");
            };
            let mut on = Vec::new();
            for k in &mine {
                let activity = k.get("activity").and_then(Py::as_str).unwrap_or("");
                if activity.split_once('#').map(|(_, r)| r) == Some(key_text) {
                    on.push(pyjson::dict([
                        ("expectation", k.get("expectation").cloned().unwrap_or(Py::None)),
                        ("carrier_alias", k.get("carrier_alias").cloned().unwrap_or(Py::None)),
                        ("state", k.get("state").cloned().unwrap_or(Py::None)),
                        ("source", k.get("source").cloned().unwrap_or(Py::None)),
                        ("number", k.get("number").cloned().unwrap_or(Py::None)),
                        ("turn", k.get("turn").cloned().unwrap_or(Py::None)),
                    ]));
                }
            }
            let who = match row.get("who") {
                Some(w) if w.truthy() => w.clone(),
                _ => Py::Dict(Vec::new()),
            };
            let Py::Dict(who_fields) = &who else {
                return fwd("an activity's `who` that isn't an object");
            };
            let mut who_out = who_fields.clone();
            if let Some(p) = who.get("persona").filter(|p| p.truthy()) {
                let n = called(rec, p)?;
                who_out.retain(|(k, _)| k != "persona_name");
                who_out.push(("persona_name".into(), n));
            }
            if let Some(p) = who.get("participant").filter(|p| p.truthy()) {
                let n = called(rec, p)?;
                who_out.retain(|(k, _)| k != "participant_alias");
                who_out.push(("participant_alias".into(), n));
            }
            let mut disciplines = Vec::new();
            match row.get("disciplines") {
                Some(Py::List(ds)) => {
                    for d in ds {
                        disciplines.push(discipline(rec, d)?);
                    }
                }
                Some(v) if v.truthy() => return fwd("disciplines that aren't a list"),
                _ => {}
            }
            let said = if on.is_empty() { Py::str("nothing delegated for it") } else { Py::None };
            rows.push(pyjson::dict([
                ("key", key.clone()),
                ("what", truthy_or(row.get("what"), Py::str(""))),
                ("who", Py::Dict(who_out)),
                ("disciplines", Py::List(disciplines)),
                ("done_when", truthy_or(row.get("done_when"), Py::str(""))),
                ("coordinates", Py::Bool(row.get("coordinates").is_some_and(Py::truthy))),
                ("default_tier", truthy_or(row.get("default_tier"), Py::None)),
                (
                    "authority_sensitive",
                    Py::Bool(row.get("authority_sensitive").is_some_and(Py::truthy)),
                ),
                ("children", Py::List(on)),
                ("said", said),
            ]));
        }
        let mut asked = Vec::new();
        for (d_id, answered, owed_by) in decisions {
            let a = rec.act(Some(d_id))?;
            let question = a
                .as_ref()
                .and_then(|a| a.detail.get("question").cloned())
                .filter(Py::truthy);
            let turn = match &a {
                Some(a) => crate::resumption::status::asked_on(rec, a)?,
                None => None,
            };
            let held_turn = match (&turn, &question) {
                (Some(t), None) if !t.is_empty() => rec.entry(t)?,
                _ => None,
            };
            let text = match (&question, &held_turn) {
                (Some(Py::Str(q)), _) => Py::Str(q.chars().take(200).collect()),
                (Some(_), _) => return fwd("a question that isn't text"),
                (None, Some(t)) => match mentis_ops::post_search::flow_text(&t.body) {
                    Ok(words) => Py::Str(words.chars().take(200).collect()),
                    Err(_) => return fwd("a Turn body this can't read"),
                },
                (None, None) => Py::str(""),
            };
            let n = match turn.as_deref().filter(|t| !t.is_empty()) {
                Some(t) => number(rec, Some(t))?,
                None => Py::None,
            };
            asked.push(pyjson::dict([
                ("expectation", Py::str(d_id)),
                ("answered", Py::Bool(*answered)),
                ("owed_by_alias", alias(rec, owed_by.as_deref())?),
                ("turn", Py::opt_str(turn.as_deref())),
                ("number", n),
                ("text", text),
            ]));
        }
        let decisions_named: Vec<Py> = match body.get("decisions") {
            Some(Py::List(xs)) => xs.iter().filter(|x| matches!(x, Py::Str(_))).cloned().collect(),
            Some(v) if v.truthy() => return fwd("decisions that aren't a list"),
            _ => Vec::new(),
        };
        let mut w = pyjson::dict([
            ("entry", Py::str(id)),
            ("name", truthy_or(body.get("name"), Py::str(""))),
            ("about", truthy_or(body.get("about"), Py::str(""))),
            ("activities", Py::List(rows)),
            ("decisions", Py::List(decisions_named)),
            ("asked", Py::List(asked)),
            ("done_when", truthy_or(body.get("done_when"), Py::str(""))),
            ("elsewhere", Py::int(kids.len() - mine.len())),
        ]);
        if former {
            w.set("former", Py::Bool(true));
        }
        if placed {
            w.set("placed", Py::Bool(true));
        }
        out.push(w);
    }
    Ok(Py::List(out))
}
