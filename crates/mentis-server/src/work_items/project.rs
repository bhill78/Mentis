//! `work_overview.project(ctx, act, viewer=viewer, runtime=runtime)`: one trunk as a WorkItem
//! (contract v1), with `_seen` and `_awaits` beside it for a scoped read's placing.
//!
//! Not yet here (each forwarding or left out, as said): `_result_index`/`update_turns`
//! (`result_destinations.structural`), and a stage that reads git.

use std::collections::{HashMap, HashSet};

use mentis_record::pyjson::{self, Py};

use super::{Ctx, Exec, counts, iso};
use crate::artifacts::{Act, R, Rec, fwd};
use crate::resumption::status::{
    Observed, alias_text, claim_view, continuations_of, descendants, full_states,
    trunk_status,
};
use crate::work_stage::{StageInputs, StageRead, stage_of};

/// `GROUPS`, in the order items are returned.
pub(crate) const GROUPS: [&str; 5] = ["needs_you", "in_flight", "completed", "returned", "unknown"];
const AWAITED_MOVING: [&str; 5] = [
    "running",
    "waiting-on-child",
    "waiting-on-decision",
    "continuing",
    "waiting-on-you",
];
const AWAIT_DEPTH: usize = 12;
pub(super) const ENDED: [&str; 7] = [
    "returned",
    "recovered",
    "replied",
    "failed",
    "claim-pending",
    "claimed-partly",
    "claimed-not-met",
];
const MET: [&str; 2] = ["claimed-met", "verified"];
pub(super) const STALLED: [&str; 4] = [
    "handoff-failed",
    "not-resumed",
    "resumable-not-resumed",
    "consent-stopped",
];
pub(super) const NOT_STARTED: [&str; 3] = ["owed", "unassigned", "resumed-no-run"];
/// `_RUN_LIVE` (`work_items::RUN_LIVE`): "running" is `working::run_state`'s live word.
const RUN_LIVE: [&str; 6] = [
    "running",
    "tool-running",
    "model-outstanding",
    "helper-outstanding",
    "not-launched",
    "no-event",
];
const CONTINUATION_DEPTH: usize = 3;
const FOLDABLE: [&str; 6] = [
    "blocked",
    "awaiting_review",
    "parked",
    "ready_to_deploy",
    "ended",
    "not_started",
];
const DEADLINE_MOST_S: f64 = 6.0 * 3600.0;

/// Where projecting spends its time, in microseconds, by section of an item (a measurement):
/// trunk status, origin and counts, result index, work tree, decisions, executions, awaited
/// work, agents, stage, own acts, detached, continuation.
static SECTIONS_US: [std::sync::atomic::AtomicU64; 20] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 20];

pub(crate) fn section(at: usize, since: std::time::Instant) -> std::time::Instant {
    SECTIONS_US[at].fetch_add(
        since.elapsed().as_micros() as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
    std::time::Instant::now()
}

/// What each section has taken (a measurement).
pub fn sections_us() -> Vec<u64> {
    SECTIONS_US
        .iter()
        .map(|s| s.load(std::sync::atomic::Ordering::Relaxed))
        .collect()
}

/// One trunk projected, with what a scoped read places it by.
#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub(crate) py: Py,
    /// `_seen`: what is observed of its open runs (started with no end recorded).
    pub(crate) seen: Option<&'static str>,
    /// `_awaits`: what the work it waits on is doing.
    pub(crate) awaits: Option<&'static str>,
    /// Its last recorded act's time (`last_activity_at`), for the kept model's time window.
    pub(crate) last_at: Option<f64>,
}

/// The read's own memory of awaited work's motion, and the chain being followed now.
#[derive(Default)]
pub(crate) struct Motion {
    known: HashMap<String, (&'static str, Option<String>)>,
    visiting: HashSet<String>,
}

/// `_name(cv, pid)`: the alias without its `@`.
pub(super) fn name(rec: &mut Rec<'_, '_>, pid: Option<&str>) -> R<Py> {
    Ok(match alias_text(rec, pid)? {
        Some(a) => Py::Str(a.trim_start_matches('@').to_owned()),
        None => Py::None,
    })
}

fn get_str<'a>(v: &'a Py, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Py::as_str)
}

/// `_seen_open(execs, trunk_id, runtime)`.
fn seen_open(execs: &[Exec], trunk: &str, observed: &Observed) -> (&'static str, Option<String>) {
    if observed.runs.is_none() {
        let why = match &observed.why_not {
            Py::Str(s) => s.clone(),
            Py::None => "None".into(),
            other => other.dumps(),
        };
        return (
            "unknown",
            Some(format!(
                "a run was recorded as started and nothing has recorded its end, and what this \
                 server holds of open runs could not be asked: {why}"
            )),
        );
    }
    let mine: Vec<&Exec> = execs
        .iter()
        .filter(|e| e.expectation == trunk && e.open)
        .collect();
    if mine
        .iter()
        .any(|e| e.run.as_deref().is_some_and(|r| RUN_LIVE.contains(&r)))
    {
        return ("live", None);
    }
    if mine.is_empty() || mine.iter().any(|e| e.run.as_deref() != Some("runtime-ended")) {
        return (
            "unknown",
            Some(
                "a run was recorded as started and nothing has recorded its end, and no process \
                 here holds it, so whether it is still running cannot be established"
                    .into(),
            ),
        );
    }
    if mine.iter().any(|e| e.state == "failed") {
        ("failed", None)
    } else {
        ("ended", None)
    }
}

fn clip_opt(text: Option<&str>, n: usize) -> Option<String> {
    mentis_ops::current_work::text::clip(text, n)
}

/// `_status_words(group, ts_state, c, decisions_open, owed_n, seen, awaits)`.
fn status_words(
    group: &str,
    state: &Py,
    c: &Py,
    decisions_open: usize,
    owed_n: usize,
    seen: Option<&str>,
    awaits: Option<&str>,
) -> String {
    let v = get_str(state, "value").unwrap_or("");
    let label = get_str(state, "label").filter(|l| !l.is_empty());
    if group == "unknown" {
        if v == "unreadable" {
            return "Unknown \u{2014} could not be read".into();
        }
        return format!(
            "Unknown \u{2014} {}",
            clip_opt(get_str(state, "why"), 80).unwrap_or_else(|| "the record cannot say".into())
        );
    }
    if group == "completed" {
        return label.unwrap_or("Objective met").to_owned();
    }
    if group == "needs_you" {
        if v == "consent-stopped" && owed_n == 0 {
            return format!(
                "{} \u{b7} yours to continue",
                label.unwrap_or("Stopped for a consent change \u{b7} not restarted")
            );
        }
        let ask = if decisions_open > 0 && decisions_open == owed_n {
            format!(
                "{decisions_open} decision{}",
                if decisions_open == 1 { "" } else { "s" }
            )
        } else {
            format!("{owed_n} question{}", if owed_n == 1 { "" } else { "s" })
        };
        if MET.contains(&v) {
            return format!("Objective met \u{b7} {ask} for you");
        }
        let running = c.get("running").and_then(Py::as_str).is_some_and(|n| n != "0")
            || matches!(c.get("running"), Some(Py::Int(n)) if n != "0");
        if running {
            return format!("In flight \u{b7} {ask} for you");
        }
        return format!("Waiting on you \u{b7} {ask}");
    }
    if matches!(
        v,
        "stopped-no-continuation" | "handoff-failed" | "waiting-detached"
    ) {
        return label.unwrap_or(v).to_owned();
    }
    let total = match c.get("total") {
        Some(Py::Int(n)) => n.parse::<i64>().unwrap_or(0),
        _ => 0,
    };
    let finished = match c.get("finished") {
        Some(Py::Int(n)) => n.parse::<i64>().unwrap_or(0),
        _ => 0,
    };
    let progress = (total > 0).then(|| format!("{finished} of {total} executions finished"));
    if v == "failed" || (v == "started-no-end" && seen == Some("failed")) {
        return "Stopped \u{b7} last run failed \u{2014} not complete".into();
    }
    if v == "returned" {
        return label.unwrap_or("Ended \u{b7} no outcome claimed").to_owned();
    }
    if v == "started-no-end" && seen == Some("ended") {
        return "Ended \u{b7} no outcome claimed".into();
    }
    if matches!(v, "claim-pending" | "claimed-partly" | "claimed-not-met") {
        return label.unwrap_or(v).to_owned();
    }
    if v == "recovered" {
        return "Recovered \u{b7} not claimed met \u{2014} not complete".into();
    }
    if v == "replied" {
        return "Replied \u{b7} not claimed met \u{2014} not complete".into();
    }
    if v == "owed" {
        if state.get("pending_start").is_some_and(Py::truthy) {
            return format!("Not started \u{b7} {}", label.unwrap_or("delegated"));
        }
        return "Not started \u{b7} nothing has run".into();
    }
    if v == "unassigned" {
        return "Not started \u{b7} unassigned".into();
    }
    if v == "resumed-no-run" {
        return format!("Not started \u{b7} {}", label.unwrap_or(v));
    }
    if STALLED.contains(&v) {
        return label.unwrap_or(v).to_owned();
    }
    if v == "waiting-on-work" && matches!(awaits, Some("ended" | "stalled")) {
        let label = label.unwrap_or("");
        let what = label.strip_prefix("Waiting on ").unwrap_or(label);
        let lead = if awaits == Some("ended") {
            "Waiting on ended work"
        } else {
            "Waiting on work that is not moving"
        };
        return format!(
            "{lead}{} \u{2014} not complete",
            if what.is_empty() {
                String::new()
            } else {
                format!(" \u{b7} {what}")
            }
        );
    }
    if matches!(v, "running" | "started-no-end" | "waiting-on-child") {
        return format!(
            "In flight \u{b7} {}",
            progress.unwrap_or_else(|| label.unwrap_or(v).to_owned())
        );
    }
    format!("In flight \u{b7} {}", label.unwrap_or(v))
}

impl Ctx {
    /// `_claim_of(ctx, act)`: the newest outcome claim, with its time in ISO and who claimed it.
    fn claim_of(&mut self, rec: &mut Rec<'_, '_>, act: &Act, now: f64) -> R<Py> {
        let own = crate::outcomes::own_acts(rec, &act.id)?;
        let Some((mut view, _)) = claim_view(rec, act, &own, now)? else {
            return Ok(Py::None);
        };
        if let Some(Py::Float(at)) = view.get("at").cloned() {
            view.set("at", Py::str(iso(at)));
        }
        let participant = view.get("participant").and_then(Py::as_str).map(str::to_owned);
        view.set("participant_alias", name(rec, participant.as_deref())?);
        Ok(view)
    }

    /// `_later_findings(ctx, act)`: records linked `regards` to this work, to a claim about it,
    /// or to its own Turn or a claim's reply Turn.
    fn later_findings(&mut self, rec: &mut Rec<'_, '_>, act: &Act) -> R<Py> {
        const REGARDS_TO: &str = "SELECT link_from, recorded_at FROM entry \
             WHERE link_relation = 'regards' AND link_to IN (SELECT value FROM json_each(?1)) \
             ORDER BY seq";
        if rec.relation_version("regards")?.is_none() {
            return Ok(Py::List(Vec::new()));
        }
        let mut targets: Vec<String> = vec![act.id.clone()];
        if let Some(turn) = act.turn.clone().filter(|t| !t.is_empty()) {
            targets.push(turn);
        }
        for c in rec.children(&act.id)? {
            if !c.is("outcome-claimed") {
                continue;
            }
            targets.push(c.id.clone());
            if let Some(Py::Str(reply)) = c.detail_get("reply_turn")?
                && !reply.is_empty()
            {
                targets.push(reply.clone());
            }
        }
        let list = mentis_ops::rules::id_list(targets.iter().map(String::as_str));
        let mut links: Vec<(Option<String>, Py)> = Vec::new();
        rec.tx.query(
            REGARDS_TO,
            &[mentis_record::Param::Text(&list)],
            &mut |row| {
                let from = crate::artifacts::text_col(row, 0)?;
                let at = match row.value(1)? {
                    mentis_record::Value::Real(x) => Py::Float(x),
                    mentis_record::Value::Integer(n) => Py::int(n),
                    _ => Py::None,
                };
                links.push((from, at));
                Ok(mentis_record::Flow::Continue)
            },
        )?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for (from, at) in links {
            let Some(from) = from.filter(|f| !f.is_empty()) else {
                continue;
            };
            if !seen.insert(from.clone()) {
                continue;
            }
            let kind = if from.starts_with("opr-") {
                match rec.act(Some(&from))? {
                    Some(a) => Py::str(&a.act),
                    None => self.entry_kind(rec, &from)?,
                }
            } else {
                self.entry_kind(rec, &from)?
            };
            let at = match at {
                Py::Float(x) => Py::str(iso(x)),
                Py::Int(d) => Py::str(iso(d.parse::<f64>().unwrap_or(0.0))),
                other => other,
            };
            out.push(pyjson::dict([("id", Py::str(&from)), ("kind", kind), ("at", at)]));
        }
        Ok(Py::List(out))
    }

    fn entry_kind(&mut self, rec: &mut Rec<'_, '_>, id: &str) -> R<Py> {
        Ok(match rec.entry(id)? {
            Some(e) => Py::opt_str(e.def_name.as_deref()),
            None => Py::None,
        })
    }

    /// `detached.operations(cv, expectation)`: the public projection of each armed helper.
    fn detached(&mut self, rec: &mut Rec<'_, '_>, id: &str, now: f64) -> R<Py> {
        let own = crate::outcomes::own_acts(rec, id)?;
        let mut reports: HashMap<String, &Act> = HashMap::new();
        for a in own.iter().filter(|a| a.is("detached-reported")) {
            match a.detail_get("operation")? {
                Some(Py::Str(op)) => {
                    reports.insert(op.clone(), a);
                }
                _ => return fwd("a detached report naming no operation"),
            }
        }
        let mut out = Vec::new();
        for a in own.iter().filter(|a| a.is("detached-armed")) {
            let most = a.at + DEADLINE_MOST_S;
            let (deadline, deadline_f) = match a.detail_get("expires_at")? {
                Some(Py::Float(at)) if *at < most => (Py::Float(*at), *at),
                Some(Py::Int(d)) => {
                    let at: f64 = d.parse().or_else(|_| fwd("a deadline this can't read"))?;
                    if at < most {
                        (Py::Int(d.clone()), at)
                    } else {
                        (Py::Float(most), most)
                    }
                }
                Some(Py::Bool(_)) => return fwd("a deadline Python reads as a number"),
                _ => (Py::Float(most), most),
            };
            let field = |k: &str| -> R<Py> {
                match a.detail_get(k)? {
                    Some(v) => Ok(v.clone()),
                    None => fwd("an armed helper missing what it is"),
                }
            };
            let report = reports.get(&a.id).copied();
            let expired = report.is_none() && now > deadline_f;
            let deadline_text = match &deadline {
                Py::Float(x) => pyjson::float_repr(*x),
                Py::Int(d) => d.clone(),
                _ => String::new(),
            };
            let status = match report {
                Some(r) => match r.detail_get("result")? {
                    Some(Py::Str(result)) => format!("reported: {result}"),
                    _ => return fwd("a detached report whose result isn't text"),
                },
                None if expired => format!(
                    "expired: armed {}, no report by its deadline {deadline_text}",
                    pyjson::float_repr(a.at)
                ),
                None => format!(
                    "armed {}, no report yet (deadline {deadline_text})",
                    pyjson::float_repr(a.at)
                ),
            };
            out.push(pyjson::dict([
                ("operation", Py::str(&a.id)),
                ("what", field("what")?),
                ("result_location", field("result_location")?),
                ("pid", a.detail_get("pid")?.cloned().unwrap_or(Py::None)),
                ("arming_post", Py::opt_str(a.turn.as_deref())),
                ("armed_at", Py::Float(a.at)),
                ("deadline", deadline),
                (
                    "report_to",
                    a.detail_get("report_to")?.cloned().unwrap_or(Py::None),
                ),
                (
                    "report",
                    report.map_or(Py::None, crate::resumption::act_dict),
                ),
                ("expired", Py::Bool(expired)),
                ("status", Py::Str(status)),
            ]));
        }
        Ok(Py::List(out))
    }

    /// `_motion(ctx, expectation, ...)`: what a piece of awaited work is.
    #[allow(clippy::too_many_arguments)]
    fn motion(
        &mut self,
        rec: &mut Rec<'_, '_>,
        m: &mut Motion,
        expectation: &str,
        viewer: Option<&str>,
        observed: &Observed,
        depth: usize,
        now: f64,
    ) -> R<(&'static str, Option<String>)> {
        if let Some(known) = m.known.get(expectation) {
            return Ok(known.clone());
        }
        if m.visiting.contains(expectation) {
            return Ok((
                "unknown",
                Some(
                    "whether the work it waits on is moving cannot be established: that work \
                     waits, in turn, on this work"
                        .into(),
                ),
            ));
        }
        if depth > AWAIT_DEPTH {
            return Ok((
                "unknown",
                Some(format!(
                    "whether the work it waits on is moving cannot be established: it waits on \
                     other work more than {AWAIT_DEPTH} deep"
                )),
            ));
        }
        let Some(act) = rec.act(Some(expectation))?.filter(|a| a.is("expectation-recorded")) else {
            let got = (
                "unknown",
                Some(format!(
                    "whether the work it waits on is moving cannot be established: {expectation} \
                     is not a request in this record"
                )),
            );
            m.known.insert(expectation.to_owned(), got.clone());
            return Ok(got);
        };
        m.visiting.insert(expectation.to_owned());
        let it = self.project(rec, m, &act, viewer, observed, depth, now);
        m.visiting.remove(expectation);
        let it = it?;
        let v = get_str(&it.py, "state").unwrap_or("").to_owned();
        let met = it.py.get("objective_met").is_some_and(Py::truthy) || MET.contains(&v.as_str());
        let got = if met {
            ("met", None)
        } else if v == "waiting-on-work" && it.awaits == Some("unknown") {
            ("unknown", get_str(&it.py, "why_unknown").map(str::to_owned))
        } else if v == "waiting-on-work" && it.awaits.is_some() {
            (
                if it.awaits == Some("moving") {
                    "moving"
                } else {
                    "stalled"
                },
                None,
            )
        } else if AWAITED_MOVING.contains(&v.as_str())
            || (v == "started-no-end" && it.seen == Some("live"))
        {
            ("moving", None)
        } else if (v == "started-no-end" && matches!(it.seen, Some("ended" | "failed")))
            || ENDED.contains(&v.as_str())
        {
            ("ended", None)
        } else if STALLED.contains(&v.as_str()) || NOT_STARTED.contains(&v.as_str()) {
            ("stalled", None)
        } else {
            (
                "unknown",
                Some(format!(
                    "whether the work it waits on is moving cannot be established: {}",
                    get_str(&it.py, "why_unknown")
                        .filter(|w| !w.is_empty())
                        .unwrap_or("its state could not be read")
                )),
            )
        };
        m.known.insert(expectation.to_owned(), got.clone());
        Ok(got)
    }

    /// `project(ctx, act, viewer=viewer, runtime=runtime, _depth=depth)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn project(
        &mut self,
        rec: &mut Rec<'_, '_>,
        m: &mut Motion,
        act: &Act,
        viewer: Option<&str>,
        observed: &Observed,
        depth: usize,
        now: f64,
    ) -> R<Item> {
        // Python calls `.get` on a truthy detail value and `_name` on a proposal's addressee: a
        // malformed legacy value raises there, and is not read here as an empty one.
        if !matches!(act.detail, Py::Dict(_)) && act.detail.truthy() {
            return fwd("a request detail that isn't an object");
        }
        if act.detail.get("proposed_work").is_some_and(Py::truthy)
            && act.detail.get("addressed_to").is_some_and(|v| v.truthy() && v.as_str().is_none())
        {
            return fwd("a proposed-work addressee that isn't text");
        }
        let mut at = std::time::Instant::now();
        let ts = trunk_status(rec, &act.id, viewer, observed, now)?;
        at = section(0, at);
        let state = ts.state.clone();
        let origin = match self.link(rec, act.turn.as_deref(), act.conversation.as_deref())? {
            Some(link) => link,
            None => {
                let name = self.conversation_name(rec, act.conversation.as_deref())?;
                pyjson::dict([
                    ("turn", Py::opt_str(act.turn.as_deref())),
                    ("number", Py::None),
                    ("conversation", Py::opt_str(act.conversation.as_deref())),
                    ("conversation_name", name),
                ])
            }
        };
        let replies = self.replies(rec, act.turn.as_deref(), act.conversation.as_deref())?;
        let generation = crate::session_work::discovery(rec, &act.id)?.1;
        let follow_up = crate::turns::follow_up_for(rec, &act.id)?.to_py();
        let title = self.title(rec, act)?;
        let Some(relations) = self.relations.clone() else {
            return fwd("the pick-ups and carried completions aren't read here");
        };
        at = section(1, at);
        let (result_index, result_deps) =
            super::results::structural(self, rec, &relations, act)?;
        at = section(2, at);
        self.result_deps.extend(result_deps);
        let update_turns = result_index.get("update_turns").cloned().unwrap_or(Py::None);
        let mut base = pyjson::dict([
            ("expectation", Py::str(&act.id)),
            ("title", title.clone()),
            ("_result_index", result_index),
            ("update_turns", update_turns),
            (
                "state",
                match state.get("value") {
                    Some(Py::Str(v)) if !v.is_empty() => Py::str(v),
                    _ => Py::str("unreadable"),
                },
            ),
            (
                "state_source",
                state.get("source").cloned().unwrap_or(Py::None),
            ),
            ("origin", origin),
            ("replies", replies),
            ("follow_up", follow_up),
            ("generation", Py::int(generation)),
            ("claim", self.claim_of(rec, act, now)?),
            ("later_findings", self.later_findings(rec, act)?),
        ]);
        if act.detail_get("proposed_work")?.is_some_and(Py::truthy) {
            let to = act.detail_get("addressed_to")?.cloned().unwrap_or(Py::None);
            let by = act.detail_get("proposed_by")?.cloned().unwrap_or(Py::None);
            let to_alias = name(rec, to.as_str())?;
            let by_alias = name(rec, by.as_str())?;
            base.set("proposed_work", Py::Bool(true));
            base.set("addressed_to", to);
            base.set("addressed_to_alias", to_alias);
            base.set("proposed_by", by);
            base.set("proposed_by_alias", by_alias);
        }

        at = section(3, at);
        // -- the work tree ----------------------------------------------------------
        // Python's `_work_tree` walks descendants only. A decision request is not a decision
        // under itself.
        let everything = descendants(rec, &act.id)?;
        let mut delegated: HashSet<String> = HashSet::new();
        for a in everything.iter().filter(|a| a.is("work-delegated")) {
            if let Some(Py::Str(child)) = a.about_first()? {
                delegated.insert(child.clone());
            }
        }
        let mut children: Vec<Act> = Vec::new();
        let mut decision_acts: Vec<Act> = Vec::new();
        for a in everything.iter().filter(|a| a.is("expectation-recorded")) {
            let expects = a.detail_get("expects")?.and_then(Py::as_str);
            if expects == Some("decision") {
                decision_acts.push(a.clone());
            } else if delegated.contains(&a.id) {
                children.push(a.clone());
            }
        }
        let v = get_str(&state, "value").unwrap_or("").to_owned();
        let met = MET.contains(&v.as_str());
        let mut why: Vec<String> = Vec::new();

        // -- decisions under this work, and which the viewer owes --------------------
        let ids: Vec<String> = decision_acts.iter().map(|d| d.id.clone()).collect();
        let decision_states = full_states(rec, ids)?;
        let mut decisions: Vec<(String, bool, Option<String>)> = Vec::new();
        for d in &decision_acts {
            let Some(s) = decision_states.get(&d.id) else {
                return fwd("a decision under the work whose state this does not word");
            };
            decisions.push((d.id.clone(), s.response_present, s.expected_of.clone()));
        }
        at = section(4, at);
        let decisions_open = match viewer {
            Some(viewer) => decisions
                .iter()
                .filter(|(_, answered, by)| !answered && by.as_deref() == Some(viewer))
                .count(),
            None => 0,
        };
        let owed = ts.you_owe.get("value").cloned().unwrap_or(Py::None);
        let mut owed_ids: Vec<String> = Vec::new();
        match &owed {
            Py::List(rows) => {
                for r in rows {
                    if let Some(e) = r.get("expectation").and_then(Py::as_str) {
                        owed_ids.push(e.to_owned());
                    }
                }
            }
            _ => why.push(
                get_str(&ts.you_owe, "why")
                    .filter(|w| !w.is_empty())
                    .unwrap_or("what the viewer owes is unknown")
                    .to_owned(),
            ),
        }
        if let Some(viewer) = viewer {
            for (id, answered, by) in &decisions {
                if !answered && by.as_deref() == Some(viewer) {
                    owed_ids.push(id.clone());
                }
            }
        }
        let owed_ids: HashSet<String> = owed_ids.into_iter().collect();

        // -- executions, the trunk's and every delegated descendant's -----------------
        let mut execs = self.executions_of(rec, act, &title, observed, now)?;
        for ch in &children {
            let task = self.title(rec, ch)?;
            execs.extend(self.executions_of(rec, ch, &task, observed, now)?);
        }
        if observed.runs.is_none() && execs.iter().any(|e| e.state == "unknown") {
            why.push(format!(
                "what this server holds of open runs could not be asked: {}",
                match &observed.why_not {
                    Py::Str(s) => s.clone(),
                    Py::None => "None".into(),
                    other => other.dumps(),
                }
            ));
        }
        at = section(5, at);
        let c = counts(&execs);
        let (seen, seen_why) = if v == "started-no-end" {
            let (s, w) = seen_open(&execs, &act.id, observed);
            (Some(s), w)
        } else {
            (None, None)
        };
        let mut words_state = state.clone();
        if seen == Some("unknown") {
            why.insert(0, seen_why.clone().unwrap_or_default());
            words_state.set("why", Py::opt_str(seen_why.as_deref()));
        }
        let (awaits, awaits_why) = if v == "waiting-on-work" {
            let mut found = Vec::new();
            m.visiting.insert(act.id.clone());
            let mut failed = None;
            for e in &ts.awaits_open {
                match self.motion(rec, m, e, viewer, observed, depth + 1, now) {
                    Ok(got) => found.push(got),
                    Err(stop) => {
                        failed = Some(stop);
                        break;
                    }
                }
            }
            m.visiting.remove(&act.id);
            if let Some(stop) = failed {
                return Err(stop);
            }
            let kinds: HashSet<&str> = found.iter().map(|(k, _)| *k).collect();
            if kinds.contains("moving") {
                (Some("moving"), None)
            } else if kinds.contains("unknown") || found.is_empty() {
                (
                    Some("unknown"),
                    Some(
                        found
                            .iter()
                            .find(|(k, _)| *k == "unknown")
                            .and_then(|(_, w)| w.clone())
                            .unwrap_or_else(|| {
                                "whether the work it waits on is moving cannot be established: \
                                 the record names none whose wait has not ended"
                                    .into()
                            }),
                    ),
                )
            } else if kinds.contains("ended") && kinds.iter().all(|k| *k == "ended" || *k == "met") {
                (Some("ended"), None)
            } else {
                (Some("stalled"), None)
            }
        } else {
            (None, None)
        };
        at = section(6, at);
        if awaits == Some("unknown") {
            why.insert(0, awaits_why.clone().unwrap_or_default());
            words_state.set("why", Py::opt_str(awaits_why.as_deref()));
        }

        // -- group: most urgent wins --------------------------------------------------
        let group = if !owed_ids.is_empty() || v == "consent-stopped" {
            "needs_you"
        } else if met {
            "completed"
        } else if get_str(&state, "source") == Some("unknown")
            || seen == Some("unknown")
            || awaits == Some("unknown")
        {
            "unknown"
        } else {
            "in_flight"
        };

        // -- agents: the carrier first, then each delegated carrier and runner --------
        let shown: HashMap<&str, &Option<String>> =
            ts.shown.iter().map(|(e, c)| (e.as_str(), c)).collect();
        let child_ids: Vec<String> = children.iter().map(|c| c.id.clone()).collect();
        let unshown: Vec<String> = child_ids
            .iter()
            .filter(|c| !shown.contains_key(c.as_str()))
            .cloned()
            .collect();
        let unshown_states = full_states(rec, unshown)?;
        let mut carrier_of: Vec<(String, Option<String>)> = vec![(act.id.clone(), ts.carrier.clone())];
        for ch in &child_ids {
            let carrier = match shown.get(ch.as_str()) {
                Some(c) => (*c).clone(),
                None => match unshown_states.get(ch) {
                    Some(s) => s.expected_of.clone(),
                    None => return fwd("a child whose carrier this does not word"),
                },
            };
            match carrier_of.iter_mut().find(|(e, _)| e == ch) {
                Some((_, c)) => *c = carrier,
                None => carrier_of.push((ch.clone(), carrier)),
            }
        }
        let mut who: Vec<Option<String>> = carrier_of.iter().map(|(_, c)| c.clone()).collect();
        let mut by_key: Vec<&Exec> = execs.iter().collect();
        by_key.sort_by(|a, b| a.key.partial_cmp(&b.key).unwrap_or(std::cmp::Ordering::Equal));
        who.extend(by_key.iter().map(|e| e.actor.clone()));
        let mut agents: Vec<String> = Vec::new();
        for p in who.into_iter().flatten() {
            if !p.is_empty() && !agents.contains(&p) {
                agents.push(p);
            }
        }
        let mut agent_names = Vec::with_capacity(agents.len());
        for p in &agents {
            agent_names.push(name(rec, Some(p))?);
        }
        let last_at = ts.last_act.get("value").and_then(|v| v.get("at")).cloned();
        at = section(7, at);

        // -- stage: where the work stands ---------------------------------------------
        let exec_rows: Vec<(String, &'static str, bool, Option<String>)> = execs
            .iter()
            .map(|e| (e.expectation.clone(), e.state, e.open, e.run.clone()))
            .collect();
        let staged = {
            let inputs = StageInputs {
                state: &words_state,
                everything: &everything,
                children: &children,
                execs: &exec_rows,
                owed_n: owed_ids.len(),
                met,
                seen,
                awaits,
                now,
            };
            let mut reads = |read: StageRead<'_>| match read {
                StageRead::Text(turn) => self_text(rec, turn),
                StageRead::Persona(persona) => persona_name_of(rec, persona),
            };
            stage_of(act, &inputs, &mut reads, &mut self.stage_git)?
        };
        at = section(8, at);
        let own_met_at = {
            let own = crate::outcomes::own_acts(rec, &act.id)?;
            let mut mets: Vec<&Act> = own.iter().filter(|a| a.is("expectation-met")).collect();
            mets.sort_by(|a, b| (a.seq, a.at).partial_cmp(&(b.seq, b.at)).unwrap_or(std::cmp::Ordering::Equal));
            mets.first().map(|a| a.at)
        };
        let mut item = base;
        item.set("group", Py::str(group));
        if let Py::Dict(fields) = &staged {
            for (k, val) in fields {
                item.set(k, val.clone());
            }
        }
        item.set(
            "status_words",
            Py::Str(status_words(
                group,
                &words_state,
                &c,
                decisions_open,
                owed_ids.len(),
                seen,
                awaits,
            )),
        );
        item.set("objective_met", Py::Bool(met));
        item.set(
            "met_at",
            match own_met_at {
                Some(at) if met => Py::str(iso(at)),
                _ => Py::None,
            },
        );
        item.set("decisions_open", Py::int(decisions_open));
        item.set("executions", c);
        item.set("agents", Py::List(agent_names));
        item.set(
            "last_activity_at",
            match &last_at {
                Some(Py::Float(at)) => Py::str(iso(*at)),
                _ => Py::None,
            },
        );
        let mut unique: Vec<String> = Vec::new();
        for w in why {
            if !unique.contains(&w) {
                unique.push(w);
            }
        }
        item.set(
            "why_unknown",
            if unique.is_empty() {
                Py::None
            } else {
                Py::Str(unique.join("; "))
            },
        );
        item.set("_seen", Py::opt_str(seen));
        item.set("_awaits", Py::opt_str(awaits));
        at = section(9, at);
        let detached = self.detached(rec, &act.id, now)?;
        item.set("detached", detached);
        at = section(10, at);
        self.continued(rec, m, act, &mut item, viewer, observed, depth, now)?;
        if self.full && depth == 0 {
            let value = v.clone();
            self.drawer(
                rec,
                &mut item,
                &super::drawer::Drawer {
                    act,
                    value: &value,
                    seen,
                    awaits,
                    execs: &execs,
                    agents: &agents,
                    carrier_of: &carrier_of,
                    decision_acts: &decision_acts,
                    decision_states: &decision_states,
                    everything: &everything,
                    kids: &ts.kids,
                    waiting_decisions: &ts.decisions,
                    met,
                },
            )?;
        }
        section(11, at);
        let last_at = match last_at {
            Some(Py::Float(at)) => Some(at),
            _ => None,
        };
        Ok(Item {
            py: item,
            seen,
            awaits,
            last_at,
        })
    }

    /// `_continued(ctx, act, item, ...)`: a request the owner continued names its newest
    /// continuation, and reads by that continuation's stage once it is not itself moving.
    #[allow(clippy::too_many_arguments)]
    fn continued(
        &mut self,
        rec: &mut Rec<'_, '_>,
        m: &mut Motion,
        act: &Act,
        item: &mut Py,
        viewer: Option<&str>,
        observed: &Observed,
        depth: usize,
        now: f64,
    ) -> R<()> {
        let mut conts: Vec<Act> = Vec::new();
        for c in continuations_of(rec, &act.id)? {
            if let Some(a) = rec.act(Some(&c))? {
                conts.push(a);
            }
        }
        let Some(newest) = conts.iter().fold(None::<&Act>, |best, a| match best {
            Some(b) if (b.seq, b.at) >= (a.seq, a.at) => Some(b),
            _ => Some(a),
        }) else {
            return Ok(());
        };
        let newest = newest.clone();
        let link = self
            .link(rec, newest.turn.as_deref(), newest.conversation.as_deref())?
            .unwrap_or_else(|| Py::Dict(Vec::new()));
        item.set(
            "continued_by",
            pyjson::dict([("expectation", Py::str(&newest.id)), ("origin", link.clone())]),
        );
        let stage = get_str(item, "stage").unwrap_or("").to_owned();
        if depth >= CONTINUATION_DEPTH || !FOLDABLE.contains(&stage.as_str()) {
            return Ok(());
        }
        let sub = self.project(rec, m, &newest, viewer, observed, depth + 1, now)?;
        let sub_stage = sub.py.get("stage").cloned().unwrap_or(Py::None);
        let sub_words = sub.py.get("stage_words").cloned().unwrap_or(Py::None);
        if let Some(by) = item.get("continued_by").cloned() {
            let mut by = by;
            by.set("stage", sub_stage.clone());
            by.set("stage_words", sub_words.clone());
            item.set("continued_by", by);
        }
        if matches!(sub_stage.as_str(), None | Some("unknown")) {
            return Ok(());
        }
        let place = match link.get("number") {
            Some(Py::Int(n)) if n != "0" => format!("#{n}"),
            _ => "later".into(),
        };
        item.set("stage", sub_stage);
        item.set(
            "stage_words",
            Py::Str(format!(
                "Continued at {place} \u{b7} {}",
                sub_words.as_str().unwrap_or("")
            )),
        );
        let source = match sub.py.get("stage_source") {
            Some(s) if s.truthy() => s.clone(),
            _ => item.get("stage_source").cloned().unwrap_or(Py::None),
        };
        item.set("stage_source", source);
        let mut ev = match item.get("stage_evidence") {
            Some(Py::Dict(f)) => Py::Dict(f.clone()),
            _ => Py::Dict(Vec::new()),
        };
        ev.set("continued_by", Py::str(&newest.id));
        item.set("stage_evidence", ev);
        Ok(())
    }
}

/// `ctx.text(turn)`, for the stage's review reading.
fn self_text(rec: &mut Rec<'_, '_>, turn: Option<&str>) -> R<Option<String>> {
    let Some(turn) = turn.filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    match rec.entry(turn)? {
        None => Ok(None),
        Some(e) => match mentis_ops::post_search::flow_text(&e.body) {
            Ok(text) => Ok(Some(text)),
            Err(_) => fwd("a Turn body this can't read"),
        },
    }
}

/// `stage._persona_name(ctx, persona)`: the Persona entry's own `name`, as text.
fn persona_name_of(rec: &mut Rec<'_, '_>, persona: &str) -> R<Option<String>> {
    Ok(match rec.entry(persona)? {
        None => None,
        Some(e) => match e.body.get("name") {
            Some(Py::Str(s)) => Some(s.clone()),
            Some(v) if !v.truthy() => Some(String::new()),
            None => Some(String::new()),
            Some(_) => return fwd("a Persona name that isn't text"),
        },
    })
}
