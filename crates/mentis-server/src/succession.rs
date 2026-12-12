//! Whether later work took over a piece of work that stopped, and whether a question the system
//! put about stopped work is still worth asking (roadmap E13; findings U2 and U3 of 2026-12-10).
//!
//! Two readers: the liveness pass, before it continues interrupted work by itself, and
//! [`settle`], which closes the system's own questions (`dependency::ask_about`: work that stopped
//! moving, a continuation contract that ended, a suspension put to a coordinator) once what they
//! asked about is no longer so. Everything is read from recorded facts -- who continued what, who
//! carries it, what was claimed met -- never from what a post says.
//!
//! Nothing here closes Work. A request whose work was taken over stays open, readable, and may
//! still be continued by anybody who could continue it before; only the automatic continuation is
//! left out, and only the system's own question lapses. A question an agent or the owner asked is
//! never touched.

use std::collections::{HashSet, VecDeque};

use mentis_record::pyjson::{self, Py};
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, R, Rec, Stop, text_col};
use crate::lineage::{self, Via};
use crate::turns::act_at;

const EXPECTATION: &str = "expectation-recorded";
const STARTED: &str = "execution-started";
const MET: &str = "expectation-met";
const RETURNED: [&str; 2] = ["result-returned", "result-recovered"];
const SYSTEM: &str = "mentis";

/// The requests whose detail names another, by the reference index: a continuation of a result
/// names what it continues there (`continues_request`), not as its cause.
const NAMING: &str =
    "SELECT src FROM ref_index WHERE target = ?1 AND kind = 'detail:expectation-recorded'";
/// How far into the acts the reference index has read.
const REF_MARK: &str = "SELECT op_seq FROM ref_index_mark WHERE one = 1";
/// The requests written after the index's mark (a writer that did not keep it), by `seq`.
const NAMING_AFTER: &str =
    "SELECT id FROM operational WHERE seq > ?1 AND act = 'expectation-recorded' ORDER BY seq";
/// The newest acts of one kind, by the act index: where the system said it asked.
const ASKED: &str = "SELECT caused_by FROM operational WHERE act = ?1 ORDER BY seq DESC LIMIT 200";

pub const STATEMENTS: [&str; 4] = [NAMING, REF_MARK, NAMING_AFTER, ASKED];

/// The most requests of one continuation's own tree that are read.
const TREE_MOST: usize = 200;

/// What a later continuation says of work that stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Succession {
    /// Nobody continued it, or the work it is part of, since.
    None,
    /// The continuation carries this work, or its carrier met its part of it there.
    TakenOver(String),
    /// A continuation that may be doing this work is still going.
    Moving(String),
    /// A continuation ended, and the record does not say whether it did this work.
    Unclear(String),
}

/// A question the system raised about a request (`dependency::ask_about`), by what it recorded.
fn asked_by_system(a: &Act) -> R<bool> {
    Ok(a.is(EXPECTATION)
        && (a.detail_get("stalled")?.is_some_and(Py::truthy)
            || a.detail_get("suspended")?.is_some_and(Py::truthy)
            || (a.detail_get("contract")?.is_some_and(Py::truthy)
                && a.detail_get("reason")?.is_some_and(Py::truthy))))
}

fn is_work(a: &Act) -> R<bool> {
    Ok(a.is(EXPECTATION)
        && !matches!(
            a.detail_get("expects")?.and_then(Py::as_str),
            Some("decision" | "input")
        )
        && !asked_by_system(a)?)
}

/// The requests recorded as continuing `id` (`lineage`'s continuation edge), by the owner or by
/// the one who asked for `id`: somebody else's reply about the work decides nothing about it.
fn continuing(rec: &mut Rec<'_, '_>, id: &str, owner: Option<&str>) -> R<Vec<Act>> {
    let Some(of) = rec.expectation(Some(id))? else {
        return Ok(Vec::new());
    };
    let mut ids: Vec<String> = rec
        .children(id)?
        .into_iter()
        .filter(|a| a.is(EXPECTATION))
        .map(|a| a.id)
        .collect();
    rec.tx.query(NAMING, &[Param::Text(id)], &mut |row| {
        ids.extend(text_col(row, 0)?);
        Ok(Flow::Continue)
    })?;
    let mut mark: i64 = 0;
    rec.tx.query(REF_MARK, &[], &mut |row| {
        mark = row.value(0)?.integer().unwrap_or(0);
        Ok(Flow::Stop)
    })?;
    rec.tx.query(NAMING_AFTER, &[Param::Integer(mark)], &mut |row| {
        ids.extend(text_col(row, 0)?);
        Ok(Flow::Continue)
    })?;
    let mut seen: HashSet<String> = HashSet::from([id.to_owned()]);
    let mut out = Vec::new();
    for c in ids {
        if !seen.insert(c.clone()) {
            continue;
        }
        let Some(a) = rec.expectation(Some(&c))? else {
            continue;
        };
        if !is_work(&a)? || !(a.actor.as_deref() == owner && owner.is_some() || a.actor == of.actor) {
            continue;
        }
        if lineage::edge_of(rec, &a)?.is_some_and(|e| e.via == Via::Continued && e.to == id) {
            out.push(a);
        }
    }
    Ok(out)
}

fn carrier_of(rec: &mut Rec<'_, '_>, a: &Act) -> R<Option<String>> {
    Ok(crate::session_work::assigned_carrier(rec, a)?
        .0
        .filter(|c| !c.is_empty()))
}

/// `root` and the work raised under it.
fn tree(rec: &mut Rec<'_, '_>, root: &Act) -> R<Vec<Act>> {
    let mut seen: HashSet<String> = HashSet::from([root.id.clone()]);
    let mut queue = VecDeque::from([root.clone()]);
    let mut out = Vec::new();
    while let Some(at) = queue.pop_front() {
        if out.len() >= TREE_MOST {
            break;
        }
        for a in rec.children(&at.id)? {
            if is_work(&a)? && seen.insert(a.id.clone()) {
                queue.push_back(a);
            }
        }
        out.push(at);
    }
    Ok(out)
}

/// Claimed met, and not by withdrawing or lapsing it.
fn met(rec: &mut Rec<'_, '_>, id: &str) -> R<bool> {
    for a in rec.children(id)? {
        if a.is(MET)
            && !a.detail_get("withdrawn")?.is_some_and(Py::truthy)
            && !a.detail_get("lapsed")?.is_some_and(Py::truthy)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether one request is going, waits by design, or moved within the pass's quiet time.
fn moving(rec: &mut Rec<'_, '_>, a: &Act, now: f64) -> R<bool> {
    let standing = crate::resumption::standing_of_work(rec, &a.id)?;
    if standing.live {
        return Ok(true);
    }
    if standing.met
        || standing.withdrawn
        || crate::session_work::parked_over(rec, &a.id)?.is_some()
    {
        return Ok(false);
    }
    if !crate::resumption::outstanding(rec, &a.id)?.is_empty() {
        return Ok(true);
    }
    let (decisions, inputs) = crate::resumption::open_asks(rec, &a.id)?;
    if !decisions.is_empty() || !inputs.is_empty() {
        return Ok(true);
    }
    let latest = crate::outcomes::own_acts(rec, &a.id)?
        .iter()
        .map(|o| o.at)
        .fold(a.at, f64::max);
    Ok(now - latest < crate::supervision::QUIET_S)
}

/// Whether work recorded after `since` (an act's `seq`) took over `work`, which stopped there.
///
/// - A continuation of `work` itself (or of the system's question about it) to the same carrier
///   IS that work going on, whatever state it is in: the pass looks after it as its own request.
/// - One to another carrier took it over once it is claimed met.
/// - A continuation of the work `work` was handed out under took it over once the Participant that
///   carries `work` has met a piece of it there: the same part, handed to the same carrier again.
pub(crate) fn succession(
    rec: &mut Rec<'_, '_>,
    work: &Act,
    since: i64,
    now: f64,
) -> R<Succession> {
    let owner = crate::turns::owner(rec)?.filter(|o| !o.is_empty());
    let carrier = carrier_of(rec, work)?;
    // The work itself, the system's questions about it, then what it was handed out under.
    let mut line: Vec<(String, bool)> = vec![(work.id.clone(), true)];
    for a in rec.children(&work.id)? {
        if asked_by_system(&a)? {
            line.push((a.id, true));
        }
    }
    if let Some(above) = lineage::lineage(rec, &work.id)? {
        for node in &above.nodes {
            match &node.edge {
                Some(edge) if edge.via.assigns() => line.push((edge.to.clone(), false)),
                _ => break,
            }
        }
    }
    let (mut going, mut unclear) = (None, None);
    for (id, direct) in line {
        for c in continuing(rec, &id, owner.as_deref())? {
            if c.seq <= since || c.id == work.id {
                continue;
            }
            if crate::resumption::standing_of_work(rec, &c.id)?.withdrawn {
                continue;
            }
            if direct && carrier.is_some() && carrier_of(rec, &c)? == carrier {
                return Ok(Succession::TakenOver(c.id));
            }
            let parts = tree(rec, &c)?;
            if direct {
                if met(rec, &c.id)? {
                    return Ok(Succession::TakenOver(c.id));
                }
            } else {
                for part in &parts {
                    if carrier.is_some()
                        && carrier_of(rec, part)? == carrier
                        && met(rec, &part.id)?
                    {
                        return Ok(Succession::TakenOver(c.id));
                    }
                }
            }
            let mut any = false;
            for part in &parts {
                if moving(rec, part, now)? {
                    any = true;
                    break;
                }
            }
            let held = if any { &mut going } else { &mut unclear };
            *held = Some(c.id);
        }
    }
    Ok(match (going, unclear) {
        (Some(c), _) => Succession::Moving(c),
        (None, Some(c)) => Succession::Unclear(c),
        (None, None) => Succession::None,
    })
}

/// Why a question of the system's about `work` is no longer worth asking, with the act that says
/// so; `None` while it is.
fn premise_ended(
    rec: &mut Rec<'_, '_>,
    work: &Act,
    question: &Act,
    now: f64,
) -> R<Option<(String, Option<String>)>> {
    let own = rec.children(&work.id)?;
    let standing = crate::resumption::standing_of_work(rec, &work.id)?;
    if standing.met || standing.withdrawn {
        let by = own.iter().filter(|a| a.is(MET)).max_by_key(|a| a.seq).map(|a| a.id.clone());
        let how = if standing.withdrawn { "withdrawn" } else { "claimed met" };
        return Ok(Some((format!("the work it asked about was {how}"), by)));
    }
    if crate::session_work::parked_over(rec, &work.id)?.is_some() {
        return Ok(Some(("the owner stopped the work it asked about".into(), None)));
    }
    let since = if let Some(deps) = question.detail_get("dependencies")?.and_then(Py::as_list) {
        // A suspension: over when none of what it named is waited on any more.
        let waits = crate::resumption::outstanding(rec, &work.id)?;
        if !deps.iter().filter_map(Py::as_str).any(|d| waits.iter().any(|w| w == d)) {
            return Ok(Some(("the work no longer waits on what it named".into(), None)));
        }
        question.seq
    } else {
        // Stopped work: over when it ran again, or handed back what it was doing, since.
        for start in own.iter().filter(|a| a.is(STARTED)) {
            if start.seq > question.seq {
                return Ok(Some(("the work it asked about is running again, or ran since".into(), Some(start.id.clone()))));
            }
            if let Some(end) = rec
                .children(&start.id)?
                .into_iter()
                .find(|a| a.seq > question.seq && RETURNED.iter().any(|r| a.is(r)))
            {
                return Ok(Some(("the work it asked about returned a result since".into(), Some(end.id))));
            }
        }
        // The stall it was read from: a continuation may be earlier than the question about it.
        let basis = question.detail_get("basis")?.and_then(Py::as_str).map(str::to_owned);
        rec.act(basis.as_deref())?.map_or(question.seq, |a| a.seq)
    };
    Ok(match succession(rec, work, since, now)? {
        Succession::TakenOver(by) => Some((format!("the work it asked about was continued at {by}"), Some(by))),
        _ => None,
    })
}

/// Lapse every open question of the system's about `work` whose premise has ended. What is
/// written is an `expectation-met` by the system carrying `lapsed`, as a permission question
/// nobody waits for is closed: no answer is recorded for anybody, and the question stays.
pub(crate) fn settle(
    rec: &mut Rec<'_, '_>,
    work: &str,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<usize> {
    let Some(work) = rec.expectation(Some(work))? else {
        return Ok(0);
    };
    let mut settled = 0;
    for question in rec.children(&work.id)? {
        if !asked_by_system(&question)? || !crate::resumption::still_asked(rec, &question.id)? {
            continue;
        }
        let Some((why, evidence)) = premise_ended(rec, &work, &question, now)? else {
            continue;
        };
        act_at(
            rec,
            now,
            new_id,
            SYSTEM,
            MET,
            question.conversation.as_deref(),
            question.turn.as_deref(),
            None,
            Py::str(format!("no longer asked: {why}")),
            Some(&question.id),
            Vec::new(),
            pyjson::dict([(
                "lapsed",
                pyjson::dict([
                    ("reason", Py::str("premise-ended")),
                    ("work", Py::str(&work.id)),
                    ("evidence", Py::opt_str(evidence.as_deref())),
                ]),
            )]),
        )?;
        settled += 1;
    }
    Ok(settled)
}

/// [`settle`] for the work above a request whose run ended, itself included: what its end can
/// have changed without reading anything unrelated. The pass reads the rest.
pub(crate) fn settle_line(
    rec: &mut Rec<'_, '_>,
    ended: &str,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<usize> {
    let Some(line) = lineage::lineage(rec, ended)? else {
        return Ok(0);
    };
    let mut settled = 0;
    for node in line.nodes {
        settled += settle_readable(rec, &node.act.id, now, new_id)?;
    }
    Ok(settled)
}

/// [`settle`], passing over work whose record this cannot read: its question stays open.
pub(crate) fn settle_readable(
    rec: &mut Rec<'_, '_>,
    work: &str,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<usize> {
    match settle(rec, work, now, new_id) {
        Err(Stop::Forward(_)) => Ok(0),
        other => other,
    }
}

/// The work the system most recently asked somebody about, newest first: at most 200 of each kind
/// of question.
pub(crate) fn asked_about(
    tx: &mut mentis_record::write::Txn<'_>,
) -> Result<Vec<String>, mentis_record::write::WriteError> {
    let mut out: Vec<String> = Vec::new();
    for act in [crate::supervision::SUPERVISED, crate::dependency::ROUTED, crate::dependency::BOUND_ENDED] {
        tx.query(ASKED, &[Param::Text(act)], &mut |row| {
            if let Some(work) = row.value(0)?.text()
                && !out.iter().any(|w| w == work)
            {
                out.push(work.to_owned());
            }
            Ok(Flow::Continue)
        })?;
    }
    Ok(out)
}
