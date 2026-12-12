//! `work_overview` at the agent door (`Surface.work_overview`, `worker.py:1286`): current work,
//! bounded to outstanding items, from the kept read model (`mentis_ops::current_work` with
//! `work_items::KeptItems`), never rebuilt from history.
//!
//! Answered here from the kept model caught up with the record as it stood when asked. If its
//! keeper misses the ordinary wait, this read completes one pass through that same model before
//! answering. Where the kept items are projected with no run observation
//! (a model nothing observes for), an item with a run in its tree that no end names forwards the
//! answer: Python words it by what its server observes of runs. The server's own model observes
//! what the front holding MARS holds (`work_items::kept_front_observed`), so it answers them.
//!
//! `owner_replied` is read for each item shown, as Python reads it (`threads.owner_replied_later`).

use std::collections::HashSet;
use std::path::Path;

use mentis_ops::current_work::{CurrentWork, Model, NotCurrent, WAIT};
use mentis_ops::python;
use mentis_record::pyjson::{self, Py};
use mentis_record::{ReadClass, RecordReader};
use serde_json::{Map, Value};

use crate::artifacts::{Act, R, Rec, Stop};
use crate::work_items::project::GROUPS;
use crate::worker_reads::Read;

/// `wo.STAGES`.
const STAGES: [&str; 10] = [
    "blocked",
    "awaiting_owner",
    "building",
    "awaiting_review",
    "parked",
    "ready_to_deploy",
    "deployed",
    "ended",
    "not_started",
    "unknown",
];
/// `wo.NO_VIEWER`.
const NO_VIEWER: &str = "nobody said who is looking and the record names no owner, so what \
     anybody owes cannot be said";
/// The fields an item is shown with.
const KEYS: [&str; 12] = [
    "expectation",
    "title",
    "group",
    "state",
    "stage",
    "status_words",
    "origin",
    "agents",
    "last_activity_at",
    "objective_met",
    "follow_up",
    "generation",
];
const PROPOSED: [&str; 5] = [
    "proposed_work",
    "addressed_to",
    "addressed_to_alias",
    "proposed_by",
    "proposed_by_alias",
];
/// `threads.MOST_DEPTH`.
const MOST_DEPTH: usize = 12;
const KIND: &str = "SELECT family, def_name FROM entry WHERE id = ?1 LIMIT 1";

/// The direct statement this op adds to the kept current-work readers. The model's build and
/// indexed tail-update statements are registered by `current_work` itself.
pub const STATEMENTS: &[&str] = &[KIND];

fn refused(why: String) -> Read {
    Read::Body(
        pyjson::dict([
            ("refused", Py::Bool(true)),
            ("asked", Py::str("work_overview")),
            ("why_not", Py::Str(why)),
        ])
        .dumps()
        .into_bytes(),
    )
}

fn is_conversation(record: &dyn RecordReader, id: &str) -> Option<bool> {
    let mut scope = record.read_scope(ReadClass::Agent).ok()?;
    let mut got = false;
    scope
        .query(KIND, &[mentis_record::Param::Text(id)], &mut |row| {
            got = mentis_ops::acts::text(row, 0)?.as_deref() == Some("entry")
                && mentis_ops::acts::text(row, 1)?.as_deref() == Some("conversation");
            Ok(mentis_record::Flow::Stop)
        })
        .ok()?;
    Some(got)
}

/// `Surface.work_lineage(work)`: `{work, lineage}`, or refused for an id that is not a request.
fn work_lineage(record: &dyn RecordReader, work: &str) -> Read {
    let Ok(mut scope) = record.read_scope(ReadClass::Agent) else {
        return Read::Unavailable;
    };
    match mentis_ops::lineage::lineage(scope.as_mut(), work) {
        Ok(Some(lineage)) => Read::Body(
            pyjson::dict([("work", Py::str(work)), ("lineage", lineage)])
                .dumps()
                .into_bytes(),
        ),
        Ok(None) => match python::repr(work) {
            Some(shown) => refused(format!("{shown} is not a request in this record")),
            None => Read::NotOwned,
        },
        Err(_) => Read::Unavailable,
    }
}

fn kept_items(model: &Model, cid: Option<&str>, observes: bool) -> Option<Vec<(usize, Py)>> {
    let mut items: Vec<(usize, Py)> = Vec::new();
    for (pos, act) in model.trunks.in_order().enumerate() {
        // WORK IN ITS OWN RIGHT ONLY (`work.is_trunk`), as the brief lists it: agents act on this
        // as their outstanding work, so a delegated request is its parent's to carry here;
        // Operations (`/api/work`, the board) lists it as a Work item (ops-delegated review R2-B1)
        if cid.is_some_and(|c| act.conversation.as_deref() != Some(c))
            || !model.trunks.in_own_right(&act.id)
        {
            continue;
        }
        match model.items.get(&act.id) {
            Some(p) if observes || !p.moves => match &p.item {
                Ok(item) => items.push((pos, item.clone())),
                Err(_) => return None,
            },
            _ => return None,
        }
    }
    Some(items)
}

/// `Surface.work_overview(conversation, limit)` from the kept model.
pub fn read(
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    kept: &CurrentWork,
    root: &Path,
) -> Read {
    // -- `work`: what one piece of work took over its lineage (`Surface.work_lineage`) ------------
    match args.get("work") {
        None | Some(Value::Null) => {}
        Some(Value::String(given)) if given.is_empty() => {}
        Some(Value::String(given)) => return work_lineage(record, python::strip(given)),
        Some(_) => return Read::NotOwned,
    }
    // -- the Conversation, as `_conversation_or_refusal` takes it --------------------------------
    let cid: Option<String> = match args.get("conversation") {
        None | Some(Value::Null) => None,
        Some(Value::String(given)) if given.is_empty() => None,
        Some(Value::String(given)) => {
            let stripped = python::strip(given);
            if stripped.is_empty() {
                return refused(
                    "work_overview needs `conversation`, a Conversation's ent-... id (`orient` \
                     lists them)"
                        .into(),
                );
            }
            match is_conversation(record, stripped) {
                None => return Read::Unavailable,
                Some(false) => {
                    let Some(shown) = python::repr(given) else {
                        return Read::NotOwned;
                    };
                    return refused(format!("{shown} is not a Conversation in this record"));
                }
                Some(true) => Some(stripped.to_owned()),
            }
        }
        Some(_) => return Read::NotOwned,
    };
    // -- the limit: `int(limit)`, at least 1, at most 100 -----------------------------------------
    let cap: i64 = match args.get("limit") {
        None | Some(Value::Null) => 20,
        Some(Value::String(s)) if s.is_empty() => 20,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64().unwrap_or(20),
        Some(_) => return Read::NotOwned,
    };
    if cap < 1 {
        return refused("`limit` is at least 1".into());
    }
    let cap = cap.min(100) as usize;
    // -- the page start: `_page_offset`, a whole number at least 0 -------------------------------
    let skip: usize = match args.get("offset") {
        None | Some(Value::Null) => 0,
        Some(Value::String(s)) if s.is_empty() => 0,
        Some(Value::Number(n)) if n.is_i64() => match n.as_i64() {
            Some(n) if n >= 0 => n as usize,
            Some(n) => return refused(format!("`offset` is at least 0, not {n}")),
            None => return Read::NotOwned,
        },
        Some(_) => return Read::NotOwned,
    };

    // -- the kept items in scope, as the overview orders them -------------------------------------
    let observes = kept.observes();
    kept.prioritize_conversation(cid.as_deref());
    let mut got = kept.current(record, WAIT, |model| {
        kept_items(model, cid.as_deref(), observes)
    });
    // A busy first build or tail pass used to turn this read into a Python forward. Finish one
    // pass through the same kept model and its indexed tail updater; this neither creates a
    // second model nor scans history in the ordinary caught-up case.
    if !matches!(got, Ok(Some(_))) && kept.is_kept() && kept.refresh_bounded(record).is_ok() {
        got = kept.current(record, std::time::Duration::ZERO, |model| {
            kept_items(model, cid.as_deref(), observes)
        });
    }
    let items = match got {
        Ok(Some(items)) => items,
        // A saturated reader pool or a keeper that has not caught up is transient native
        // pressure. Forwarding it makes Python repeat the expensive projection on the same
        // request and can occupy another lane; keep the retry at the native door instead.
        Err(NotCurrent::NotReady | NotCurrent::Behind { .. } | NotCurrent::Unchecked(_)) => {
            return Read::Busy;
        }
        // A failed model or record-position read is availability, not Python serialization.
        Err(NotCurrent::Failed(_)) => return Read::Unavailable,
        // An item whose server-only run observation cannot be projected remains compatibility.
        Ok(None) => return Read::NotOwned,
    };
    let mut counts: Vec<(String, Py)> = GROUPS.iter().map(|g| (g.to_string(), Py::int(0))).collect();
    let mut stage_counts: Vec<(String, i64)> = STAGES.iter().map(|s| (s.to_string(), 0)).collect();
    let mut group_n = [0i64; 5];
    for (_, item) in &items {
        let group = item.get("group").and_then(Py::as_str).unwrap_or("unknown");
        let Some(at) = GROUPS.iter().position(|g| *g == group) else {
            return Read::NotOwned;
        };
        group_n[at] += 1;
        let stage = match item.get("stage") {
            Some(Py::Str(s)) if !s.is_empty() => s.as_str(),
            _ => "unknown",
        };
        let Some(s) = stage_counts.iter_mut().find(|(k, _)| k == stage) else {
            return Read::NotOwned;
        };
        s.1 += 1;
    }
    for (i, (_, v)) in counts.iter_mut().enumerate() {
        *v = Py::int(group_n[i]);
    }
    counts.push(("all".into(), Py::int(items.len())));
    let mut items = items;
    ordered(&mut items);
    let outstanding: Vec<&(usize, Py)> = items
        .iter()
        .filter(|(_, i)| !matches!(i.get("objective_met"), Some(Py::Bool(true))))
        .collect();

    // -- each item shown, and whether the owner has since replied past it --------------------------
    let Ok(mut scope) = record.read_scope(ReadClass::Agent) else {
        return Read::Unavailable;
    };
    let viewer = match mentis_ops::window::classify::owner_of(scope.as_mut()) {
        Ok(v) => v,
        Err(_) => return Read::Unavailable,
    };
    let mut rec = Rec::reading(scope.as_mut(), root);
    let mut shown = Vec::new();
    for (_, item) in outstanding.iter().skip(skip).take(cap) {
        let mut row = Py::Dict(Vec::new());
        for k in KEYS {
            row.set(k, item.get(k).cloned().unwrap_or(Py::None));
        }
        for k in PROPOSED {
            if let Some(v) = item.get(k) {
                row.set(k, v.clone());
            }
        }
        let expectation = item.get("expectation").and_then(Py::as_str).unwrap_or("");
        match owner_replied_later(&mut rec, expectation, viewer.as_deref()) {
            Ok(Some(mut replied)) => {
                let words = format!(
                    "owner replied: {} \u{2192} {} (the owner has since replied to a later round \
                     of this work; it is not a fresh pending choice)",
                    replied.get("turn").and_then(Py::as_str).unwrap_or(""),
                    replied.get("request").and_then(Py::as_str).unwrap_or("")
                );
                replied.set("words", Py::Str(words));
                row.set("owner_replied", replied);
            }
            Ok(None) => {}
            Err(_) => return Read::NotOwned,
        }
        // WHO COORDINATES IT, where the record names somebody (`coordination::current`).
        match crate::coordination::current(&mut rec, expectation) {
            Ok(Some(coordinator)) => row.set("coordinator", coordinator.py()),
            Ok(None) => {}
            Err(_) => return Read::NotOwned,
        }
        shown.push(row);
    }
    let shown_n = shown.len();
    let mut body = pyjson::dict([
        ("conversation", Py::opt_str(cid.as_deref())),
        ("counts", Py::Dict(counts)),
        (
            "stage_counts",
            Py::Dict(
                stage_counts
                    .into_iter()
                    .map(|(k, n)| (k, Py::int(n)))
                    .collect(),
            ),
        ),
        ("outstanding_count", Py::int(outstanding.len())),
        ("items", Py::List(shown)),
        (
            "omitted",
            Py::int(outstanding.len().saturating_sub(skip + shown_n)),
        ),
        ("limit", Py::int(cap)),
        ("needs_owner_unknown", Py::Bool(viewer.is_none())),
        (
            "needs_owner_why",
            if viewer.is_none() {
                Py::str(NO_VIEWER)
            } else {
                Py::None
            },
        ),
    ]);
    // PAGED BY `offset`: where the next page starts, while outstanding work lies past this one.
    if skip > 0 {
        body.set("offset", Py::int(skip));
    }
    if skip + shown_n < outstanding.len() {
        body.set("next_offset", Py::int(skip + shown_n));
    }
    Read::Body(body.dumps().into_bytes())
}

/// `wo._newest`: when an item last moved, as the overview orders it.
fn newest(item: &Py) -> &str {
    let said = |field: &str| item.get(field).filter(|at| at.truthy()).and_then(Py::as_str);
    let met = if item.get("group").and_then(Py::as_str) == Some("completed") {
        said("met_at")
    } else {
        None
    };
    met.or_else(|| said("last_activity_at")).unwrap_or("")
}

/// `CurrentWork.order`: by group, newest first, then trunk order. Each item with its trunk's
/// position.
pub(crate) fn ordered(items: &mut [(usize, Py)]) {
    items.sort_by_key(|(position, _)| *position);
    items.sort_by(|a, b| newest(&b.1).cmp(newest(&a.1)));
    items.sort_by_key(|(_, item)| {
        let group = item.get("group").and_then(Py::as_str).unwrap_or("");
        GROUPS.iter().position(|x| *x == group).unwrap_or(GROUPS.len())
    });
}

/// `threads._subtree(cv, exp_id, budget)`: the request and those delegated under it, breadth
/// first.
fn subtree(rec: &mut Rec<'_, '_>, exp: &str, budget: usize) -> R<Vec<String>> {
    let mut out = vec![exp.to_owned()];
    let mut frontier = vec![exp.to_owned()];
    while !frontier.is_empty() && out.len() < budget {
        let mut next = Vec::new();
        for e in &frontier {
            for a in rec.children(e)? {
                if !a.is("work-delegated") {
                    continue;
                }
                if let Py::List(items) = &a.about {
                    for child in items {
                        let Some(child) = child.as_str() else {
                            return Err(Stop::Forward("a delegation naming something odd"));
                        };
                        if !out.iter().any(|o| o == child) {
                            out.push(child.to_owned());
                            next.push(child.to_owned());
                        }
                    }
                }
            }
        }
        frontier = next;
    }
    out.truncate(budget);
    Ok(out)
}

/// `threads._answers_to(cv, exp_id)`: the posts that answered one request, and the posts recorded
/// for it.
fn answers_to(rec: &mut Rec<'_, '_>, exp: &str) -> R<Vec<String>> {
    let mut out = Vec::new();
    for a in rec.children(exp)? {
        let Some(turn) = a.turn.clone().filter(|t| !t.is_empty()) else {
            continue;
        };
        let counts = if a.is("turn-said") {
            a.detail_get("answers_request")?.and_then(Py::as_str) == Some(exp)
        } else {
            matches!(
                a.act.as_str(),
                "outcome-claimed"
                    | "manual-session-outcome-recorded"
                    | "detached-armed"
                    | "detached-reported"
            )
        };
        if counts {
            out.push(turn);
        }
    }
    Ok(out)
}

/// `threads.owner_replied_later(cv, expectation, owner)`: the owner's latest reply in the line of
/// work this request started, carried as a request -- `{turn, request, at, via}` -- or `None`.
pub(crate) fn owner_replied_later(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    owner: Option<&str>,
) -> R<Option<Py>> {
    let Some(owner) = owner.filter(|o| !o.is_empty()) else {
        return Ok(None);
    };
    if expectation.is_empty() {
        return Ok(None);
    }
    let mut latest: Option<(f64, Py)> = None;
    let mut frontier = vec![expectation.to_owned()];
    let mut seen: HashSet<String> = HashSet::from([expectation.to_owned()]);
    let mut steps = 0;
    while !frontier.is_empty() && steps < MOST_DEPTH {
        steps += 1;
        let mut found: Vec<(f64, Py, String)> = Vec::new();
        for e in &frontier {
            for req in subtree(rec, e, 24)? {
                for post in answers_to(rec, &req)? {
                    for (_, reply) in rec.links_to(&post, "replies-to")? {
                        let Some(reply) = reply.filter(|r| !r.is_empty()) else {
                            continue;
                        };
                        let by = rec.entry(&reply)?.and_then(|e| e.attributed_to);
                        if by.as_deref() != Some(owner) {
                            continue;
                        }
                        let on: Vec<Act> = rec.on_turn(&reply)?;
                        for a in on {
                            let expects = a.detail_get("expects")?;
                            let work = matches!(expects, None | Some(Py::None))
                                || expects.and_then(Py::as_str) == Some("result");
                            if a.is("expectation-recorded")
                                && a.actor.as_deref() == Some(owner)
                                && work
                                && seen.insert(a.id.clone())
                            {
                                let at = if a.at.is_nan() || a.at == 0.0 { 0.0 } else { a.at };
                                let at_py = if a.at == 0.0 || a.at.is_nan() {
                                    Py::int(0)
                                } else {
                                    Py::Float(a.at)
                                };
                                found.push((
                                    at,
                                    pyjson::dict([
                                        ("turn", Py::str(&reply)),
                                        ("request", Py::str(&a.id)),
                                        ("at", at_py),
                                        ("via", Py::str(&post)),
                                    ]),
                                    a.id.clone(),
                                ));
                            }
                        }
                    }
                }
            }
        }
        if found.is_empty() {
            break;
        }
        let newest = found
            .iter()
            .fold(None::<&(f64, Py, String)>, |best, f| match best {
                Some(b) if b.0 >= f.0 => Some(b),
                _ => Some(f),
            })
            .expect("found is not empty");
        if latest.as_ref().is_none_or(|(at, _)| newest.0 >= *at) {
            latest = Some((newest.0, newest.1.clone()));
        }
        frontier = found.into_iter().map(|(_, _, request)| request).collect();
    }
    Ok(latest.map(|(_, py)| py))
}
