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
const FAILED: &str = "delivery-failed";
/// On the end of an abandoned run, and (`stopped_at`) on a question about stopped work: when the
/// server that found it began, or when the work stopped.
pub(crate) const STOPPED_BEFORE: &str = "stopped_before";
pub(crate) const STOPPED_AT: &str = "stopped_at";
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
    /// Nobody continued it, or nothing that was continued concerns it.
    None,
    /// Continued to the Participant who carries it, who handed it back or met it; or continued by
    /// name and met.
    TakenOver(String),
    /// Continued to the Participant who carries it, and running there now.
    Running(String),
    /// A continuation that may be doing this work has not ended.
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

/// Whether whoever made a request stated that it continues `id` (`requirements.relation`). One
/// nobody stated is filled in from the post replied to or an earlier hand-off for the same step
/// (`source: inherited`): it says where the work came from, not that it is the same work.
fn says_it_continues(a: &Act, id: &str) -> R<bool> {
    let routed = a.detail_get("routing")?.and_then(|r| r.get("requirements")).filter(|r| r.is_dict());
    let Some(relation) = (match routed {
        Some(requirements) => requirements.get("relation"),
        None => a.detail_get("requirements")?.and_then(|r| r.get("relation")),
    }) else {
        return Ok(false);
    };
    Ok(relation.get("source").and_then(Py::as_str) == Some("stated")
        && relation.get("value").and_then(Py::as_str) == Some("continues")
        && relation
            .get("ref")
            .and_then(Py::as_list)
            .is_some_and(|refs| refs.iter().any(|r| r.as_str() == Some(id))))
}

/// The requests recorded as continuing `id`, each with whether it says so by name
/// (`says_it_continues`) rather than by what it replied to, by one of `authors` or whoever asked
/// for `id`: somebody else's reply about the work decides nothing about it.
fn continuing(rec: &mut Rec<'_, '_>, id: &str, authors: &[String]) -> R<Vec<(Act, bool)>> {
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
        if !is_work(&a)?
            || !(a.actor == of.actor || a.actor.as_ref().is_some_and(|by| authors.contains(by)))
        {
            continue;
        }
        let named = says_it_continues(&a, id)?;
        if named
            || lineage::edge_of(rec, &a)?.is_some_and(|e| e.via == Via::Continued && e.to == id)
        {
            out.push((a, named));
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

/// How one request's newest run left it: handed back, failed in a way the pass recovers by
/// itself, or neither (never run, or failed for a reason somebody has to look at).
enum Left {
    Returned,
    Recoverable,
    Stuck,
}

fn left(rec: &mut Rec<'_, '_>, id: &str) -> R<Left> {
    let Some(start) = rec
        .children(id)?
        .into_iter()
        .filter(|a| a.is(STARTED))
        .max_by_key(|a| a.seq)
    else {
        return Ok(Left::Stuck);
    };
    let end = rec
        .children(&start.id)?
        .into_iter()
        .filter(|a| a.is(FAILED) || RETURNED.iter().any(|r| a.is(r)))
        .max_by_key(|a| a.seq);
    Ok(match end {
        Some(end) if !end.is(FAILED) => Left::Returned,
        Some(end) if crate::supervision::continuable(&end) => Left::Recoverable,
        _ => Left::Stuck,
    })
}

/// What became of `work`, which stopped at `stopped` (a time), by what was recorded from then on.
///
/// - Continued itself (or by a reply to the system's question about it) to the Participant who
///   carries it: it goes on there, and is taken over once handed back or met. One that never ran,
///   or failed for good, took nothing over.
/// - Continued by name (`requirements.relation`, "continues") by anybody responsible for it: taken
///   over once met, whoever carries it.
/// - Put to another Participant by reply: that may be the work or a question about it, so once it
///   ended the record does not say.
/// - The work it was handed out under continued: while that goes on it may hand this part out
///   again. Ended, with work there for this part's carrier, the record does not say which part it
///   was; with none, it did not concern this part.
pub(crate) fn succession(
    rec: &mut Rec<'_, '_>,
    work: &Act,
    stopped: f64,
    now: f64,
) -> R<Succession> {
    let carrier = carrier_of(rec, work)?;
    let mut authors: Vec<String> = crate::turns::owner(rec)?
        .filter(|o| !o.is_empty())
        .into_iter()
        .collect();
    // The work itself, the system's questions about it, then what it was handed out under.
    let mut line: Vec<(String, bool)> = vec![(work.id.clone(), true)];
    for a in rec.children(&work.id)? {
        if asked_by_system(&a)? {
            line.push((a.id, true));
        }
    }
    if let Some(above) = lineage::lineage(rec, &work.id)? {
        for node in above.nodes {
            match &node.edge {
                Some(edge) if edge.via.assigns() => line.push((edge.to.clone(), false)),
                _ => break,
            }
            if let Some(up) = rec.expectation(line.last().map(|(id, _)| id.as_str()))? {
                authors.extend(carrier_of(rec, &up)?);
            }
        }
    }
    let (mut taken, mut running, mut going, mut unclear) = (None, None, None, None);
    for (id, direct) in line {
        for (c, named) in continuing(rec, &id, &authors)? {
            if c.at < stopped || c.id == work.id {
                continue;
            }
            let standing = crate::resumption::standing_of_work(rec, &c.id)?;
            if standing.withdrawn {
                continue;
            }
            let same = carrier.is_some() && carrier_of(rec, &c)? == carrier;
            if direct && (same || named) && standing.met {
                taken = Some(c.id);
                continue;
            }
            if direct && same && standing.live {
                running = Some(c.id);
                continue;
            }
            let parts = tree(rec, &c)?;
            let mut any = false;
            for part in &parts {
                if moving(rec, part, now)? {
                    any = true;
                    break;
                }
            }
            if any {
                going = Some(c.id);
                continue;
            }
            if direct && same {
                match left(rec, &c.id)? {
                    Left::Returned => taken = Some(c.id),
                    Left::Recoverable => going = Some(c.id),
                    Left::Stuck => unclear = Some(c.id),
                }
                continue;
            }
            let mut concerns = direct;
            for part in &parts {
                concerns = concerns || (carrier.is_some() && carrier_of(rec, part)? == carrier);
            }
            if concerns {
                unclear = Some(c.id);
            }
        }
    }
    Ok(taken
        .map(Succession::TakenOver)
        .or(running.map(Succession::Running))
        .or(going.map(Succession::Moving))
        .or(unclear.map(Succession::Unclear))
        .unwrap_or(Succession::None))
}

/// When work stopped, read from the act its stall is read from: an end, when it was recorded --
/// but a run the pass found abandoned had ended before this server began (`stopped_before`), which
/// is as far back as anybody could have continued it. A start says nothing of when it stopped.
pub(crate) fn stopped_at(basis: &Act) -> Option<f64> {
    if basis.is(STARTED) {
        return None;
    }
    match basis.detail_get(STOPPED_BEFORE).ok().flatten() {
        Some(Py::Float(at)) => Some(*at),
        _ => Some(basis.at),
    }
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
        question.at
    } else {
        // Stopped work: over when it ran again, or handed back what it was doing, since. A run
        // that then fails is reported as any failed run is.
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
        // Since the work stopped: a continuation may be earlier than the question about it.
        match question.detail_get(STOPPED_AT)? {
            Some(Py::Float(at)) => *at,
            _ => {
                let basis = question.detail_get("basis")?.and_then(Py::as_str).map(str::to_owned);
                rec.act(basis.as_deref())?
                    .and_then(|a| stopped_at(&a))
                    .unwrap_or(question.at)
            }
        }
    };
    Ok(match succession(rec, work, since, now)? {
        Succession::TakenOver(by) | Succession::Running(by) => {
            Some((format!("the work it asked about was continued at {by}"), Some(by)))
        }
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
    // A line this cannot read leaves its questions open; it never undoes what else the end did.
    let line = match lineage::lineage(rec, ended) {
        Ok(Some(line)) => line,
        Ok(None) | Err(Stop::Forward(_)) => return Ok(0),
        Err(stop) => return Err(stop),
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
