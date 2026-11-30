//! `await_work` on the M2 writer (`Conversations.await_work` and the door's answer): the run's
//! request waits on other recorded work, which only a `work-awaited` act says.
//!
//! **Native where the record alone settles it.** Work that is claimed met is refused; work with a
//! run open, or whose runs have not ended, is still moving and can be waited on. Whether work
//! whose runs ended (or that was withdrawn) has stopped, paused or been handed back is
//! `awaited_state`'s whole reading, which a Python dispatcher's live handles also enter: those
//! cases forward, decided before anything is written. The cycle walk forwards on the same
//! condition. Reads are point reads and one request's own acts.

use std::collections::{HashMap, HashSet};

use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Act, Grant, R, Rec, fwd, is_finding, repr, text_arg};
use crate::leases::{Answer, plain_refusal};
use crate::turns::{EXPECTATION, World, act, who};

const WORK_AWAITED: &str = "work-awaited";
const MET: &str = "expectation-met";
const STARTED: &str = "execution-started";
const RUN_ENDS: [&str; 3] = ["result-returned", "delivery-failed", "result-recovered"];
/// The most requests one cycle walk reads before it leaves the answer to Python.
const MOST_WALKED: usize = 200;

const NOTE: &str = "this work resumes by itself when a RUN of that work ends having claimed it \
     met, or leaves it stopped: no run going or about to start and nothing it waits on -- or, if \
     it is work somebody delegated to be handed back, when its run ends at all, even to pause; a \
     run of it that was recovered or interrupted resumes nothing, and continuing is somebody's \
     act. If its carrier claims it met outside a run -- a person doing it in the interface -- \
     nothing relays that yet, and this work waits until somebody continues it. End this run with \
     respond, without fulfils; nothing polls";

/// How far one request's own record says it got.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    /// A run is open (`closed_starts` leaves one).
    Running,
    /// No run has ended, or it was sent to another runtime since the last end.
    NotEnded,
    Ended,
}

/// `_child_state`'s run, from the durable record.
fn run_state(own: &[Act]) -> Run {
    let execution = |a: &Act| a.execution.clone().filter(|e| !e.is_empty());
    let starts: HashMap<&str, &Act> = own
        .iter()
        .filter(|a| a.is(STARTED) && execution(a).is_some())
        .map(|a| (a.id.as_str(), a))
        .collect();
    let mut latest: HashMap<String, i64> = HashMap::new();
    let mut named: HashSet<&str> = HashSet::new();
    for end in own.iter().filter(|a| RUN_ENDS.contains(&a.act.as_str())) {
        let Some(instance) = execution(end) else {
            continue;
        };
        let start = end
            .caused_by
            .as_deref()
            .and_then(|cause| starts.get(cause).copied());
        let mark = start.unwrap_or(end).seq;
        let held = latest.entry(instance.clone()).or_insert(mark);
        *held = (*held).max(mark);
        if let Some(start) = start
            && execution(start) == Some(instance)
        {
            named.insert(start.id.as_str());
        }
    }
    let open = starts.values().any(|start| {
        let Some(instance) = execution(start) else {
            return false;
        };
        !latest
            .get(&instance)
            .is_some_and(|mark| named.contains(start.id.as_str()) || start.seq < *mark)
    });
    if open {
        return Run::Running;
    }
    let last = own
        .iter()
        .filter(|a| RUN_ENDS.contains(&a.act.as_str()))
        .map(|a| a.at)
        .reduce(f64::max);
    let moved = own
        .iter()
        .filter(|a| a.is("work-reassigned"))
        .map(|a| a.at)
        .reduce(f64::max);
    match (last, moved) {
        (None, _) => Run::NotEnded,
        (Some(last), Some(moved)) if moved > last => Run::NotEnded,
        _ => Run::Ended,
    }
}

/// `awaits(expectation)`: what it declared it waits on, in declared order.
fn awaits(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for a in rec.children(expectation)? {
        if !a.is(WORK_AWAITED) {
            continue;
        }
        match a.about_first()? {
            Some(Py::Str(work)) => {
                if !out.contains(work) {
                    out.push(work.clone());
                }
            }
            Some(_) => return fwd("a wait on something that isn't an id"),
            None => {}
        }
    }
    Ok(out)
}

/// Whether the wait would close a circle: every obligation `awaited` recorded, walked.
fn waits_back(
    rec: &mut Rec<'_, '_>,
    awaited: &str,
    expectation: &str,
) -> R<Option<bool>> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut frontier = vec![awaited.to_owned()];
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for work in frontier {
            if !seen.insert(work.clone()) {
                continue;
            }
            if seen.len() > MOST_WALKED {
                return fwd("a wait graph larger than this walks");
            }
            let mut ahead = awaits(rec, &work)?;
            for child in rec.children(&work)? {
                if child.is(EXPECTATION)
                    && child.detail_get("returns_to")?.is_some_and(Py::truthy)
                {
                    match run_state(&crate::outcomes::own_acts(rec, &child.id)?) {
                        Run::Running | Run::NotEnded => ahead.push(child.id.clone()),
                        Run::Ended => {
                            return fwd("handed-out work whose runs ended, which Python reads");
                        }
                    }
                }
            }
            if ahead.iter().any(|a| a == expectation) {
                return Ok(Some(work != awaited));
            }
            next.extend(ahead);
        }
        frontier = next;
    }
    Ok(None)
}

pub(crate) fn await_work(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let w = who(grant)?;
    let awaited = text_arg(args, "expectation")?;
    if awaited.is_empty() {
        return Ok(plain_refusal("say which request this work waits on".into()));
    }
    let Some(parent) = w.parent.clone() else {
        return Ok(plain_refusal(
            "this execution carries no expectation, so there is no work to wait".into(),
        ));
    };
    let Some(exp) = rec.expectation(Some(&parent))? else {
        return Ok(plain_refusal(format!(
            "{} is not a request in this record",
            repr(&parent)?
        )));
    };
    if awaited == parent {
        return Ok(plain_refusal("work cannot wait on itself".into()));
    }
    let quoted = repr(&awaited)?;
    let Some(target) = rec.expectation(Some(&awaited))? else {
        return Ok(plain_refusal(format!(
            "{quoted} is not a request in this record, so nothing could ever claim it met. Only \
             work Mentis holds can be waited on"
        )));
    };
    match target.detail_get("expects")?.and_then(Py::as_str) {
        Some("decision") => {
            return Ok(plain_refusal(format!(
                "{quoted} is a decision somebody was asked. A decision this work needs is asked \
                 with request_decision"
            )));
        }
        Some("input") => {
            return Ok(plain_refusal(format!(
                "{quoted} is input somebody was asked for. Input this work needs is waited for \
                 with request_input"
            )));
        }
        _ => {}
    }
    let mut declared = None;
    for a in rec.children(&parent)? {
        if a.is(WORK_AWAITED) && a.about_first()?.and_then(Py::as_str) == Some(&awaited) {
            declared = Some(a.id.clone());
            break;
        }
    }
    // Declaring the same wait twice answers the first declaration and records nothing.
    let wait = match declared {
        Some(declared) => declared,
        None => {
            let own = crate::outcomes::own_acts(rec, &awaited)?;
            let mut met = false;
            let mut withdrawn = false;
            for a in own.iter().filter(|a| a.is(MET)) {
                if a.detail_get("withdrawn")?.is_some_and(Py::truthy) {
                    withdrawn = true;
                } else {
                    met = true;
                }
            }
            if met {
                return Ok(plain_refusal(format!(
                    "{quoted} is already claimed met, so there is nothing to wait for; read what \
                     answered it and go on"
                )));
            }
            if withdrawn || run_state(&own) == Run::Ended {
                return fwd("awaited work that may have stopped, which Python reads");
            }
            // WHAT THIS WAS RAISED UNDER IS THE WORK IT IS PART OF: the walk up stops at a
            // finding, which is its own work.
            let mut up: HashSet<String> = HashSet::new();
            let mut cause = if is_finding(rec, &exp)? {
                None
            } else {
                exp.caused_by.clone()
            };
            while let Some(at) = cause.filter(|c| !c.is_empty() && !up.contains(c)) {
                up.insert(at.clone());
                let Some(got) = rec.act(Some(&at))? else {
                    break;
                };
                if got.is(EXPECTATION) && is_finding(rec, &got)? {
                    break;
                }
                cause = got.caused_by;
            }
            if up.contains(&awaited) {
                return Ok(plain_refusal(format!(
                    "{quoted} is the work this was raised under. It is not finished until this \
                     is, so waiting on it would never end"
                )));
            }
            if let Some(through) = waits_back(rec, &awaited, &parent)? {
                let between = if through { ", through other work," } else { "" };
                return Ok(plain_refusal(format!(
                    "{quoted} is already waiting{between} on this. Each would wait for the other \
                     forever"
                )));
            }
            let because = match args.get("because") {
                Some(v) if v.truthy() => v.clone(),
                _ => Py::None,
            };
            act(
                rec,
                world,
                &w.actor,
                WORK_AWAITED,
                exp.conversation.as_deref(),
                exp.turn.as_deref(),
                Some((&grant.execution, &grant.runtime)),
                because,
                Some(&parent),
                vec![Py::str(&awaited)],
                pyjson::dict([
                    ("until", Py::str(MET)),
                    (
                        "awaited_conversation",
                        Py::opt_str(target.conversation.as_deref()),
                    ),
                    ("awaited_turn", Py::opt_str(target.turn.as_deref())),
                ]),
            )?
        }
    };
    let (carrier, _) = crate::session_work::assigned_carrier(rec, &target)?;
    let carrier = carrier.filter(|c| !c.is_empty());
    let alias = match &carrier {
        Some(carrier) => Py::str(crate::contribute::alias(rec, carrier)?),
        None => Py::None,
    };
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("awaiting", Py::str(wait)),
            ("expectation", Py::str(&parent)),
            ("awaited", Py::str(&awaited)),
            ("awaited_carrier", alias),
            ("note", Py::str(NOTE)),
            (
                "resumes_itself",
                Py::str("only when a run of the awaited work ends"),
            ),
        ]),
    })
}
