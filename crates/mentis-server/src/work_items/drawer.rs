//! `project(ctx, act, ..., full=True)`: what the owner's drawer adds to a WorkItem
//! (`GET /api/work/<id>`'s `WorkDetail`): heading, what completes it, executions in words, each
//! agent's runs, the decisions asked under the work, the newest outcome, when it started, and the
//! Workflow (history, whether the owner can change it, activity progress).

use std::collections::HashMap;

use mentis_record::pyjson::{self, Py};

use super::project::{ENDED, NOT_STARTED, STALLED, name};
use super::{Ctx, Exec};
use crate::artifacts::{Act, R, Rec, fwd};

const NO_COMPLETES_WHEN: &str = "the request did not say what completes it";
const WORD_ORDER: [&str; 5] = ["running", "failed", "not_started", "unknown", "finished"];

fn exec_word(state: &str) -> &'static str {
    match state {
        "finished" => "finished",
        "failed" => "failed",
        "running" => "running",
        "not_started" => "not started",
        _ => "unknown",
    }
}

/// How many of each, in `WORD_ORDER`.
fn tally(execs: &[&Exec]) -> [usize; 5] {
    let mut c = [0usize; 5];
    for e in execs {
        let at = WORD_ORDER.iter().position(|k| *k == e.state).unwrap_or(3);
        c[at] += 1;
    }
    c
}

/// `_words_of(c)`: "3 of 6 finished · 1 failed · 1 running · 1 not started".
fn words_of(execs: &[Exec]) -> String {
    if execs.is_empty() {
        return "no executions recorded".into();
    }
    let all: Vec<&Exec> = execs.iter().collect();
    let c = tally(&all);
    let mut parts = vec![format!("{} of {} finished", c[4], execs.len())];
    for (i, k) in WORD_ORDER.iter().enumerate() {
        if *k != "finished" && c[i] > 0 {
            parts.push(format!("{} {}", c[i], exec_word(k)));
        }
    }
    parts.join(" \u{b7} ")
}

/// `_agent_words(execs)`: "finished", "running · 1 not started", "2 running · 1 failed".
fn agent_words(execs: &[&Exec]) -> String {
    if execs.is_empty() {
        return "no executions recorded".into();
    }
    let c = tally(execs);
    let present: Vec<usize> = (0..5).filter(|i| c[*i] > 0).collect();
    let say = |i: usize| {
        if c[i] == 1 {
            exec_word(WORD_ORDER[i]).to_owned()
        } else {
            format!("{} {}", c[i], exec_word(WORD_ORDER[i]))
        }
    };
    if present.len() == 1 {
        return say(present[0]);
    }
    let mut out = vec![say(present[0])];
    for i in &present[1..] {
        out.push(format!("{} {}", c[*i], exec_word(WORD_ORDER[*i])));
    }
    out.join(" \u{b7} ")
}

/// `_heading(v, seen, awaits)`.
fn heading(v: &str, seen: Option<&str>, awaits: Option<&str>) -> &'static str {
    if v == "waiting-on-work" {
        match awaits {
            Some("ended") => return "WAITING ON ENDED WORK \u{2014} NOT COMPLETE",
            Some("stalled") => return "WAITING ON WORK NOT MOVING \u{2014} NOT COMPLETE",
            Some("unknown") => return "WORK STATE UNKNOWN",
            _ => {}
        }
    }
    let mut v = v;
    if v == "started-no-end" {
        v = match seen {
            Some("failed") => "failed",
            Some("ended") => "returned",
            Some("unknown") => return "WORK STATE UNKNOWN",
            _ => v,
        };
    }
    match v {
        "claimed-met" => "OBJECTIVE MET",
        "verified" => "VERIFIED",
        "claim-pending" => "CLAIMED MET \u{2014} PENDING, NOT COMPLETE",
        "stopped-no-continuation" => "STOPPED: NOTHING WILL RESUME IT",
        "handoff-failed" => "HAND-OFF FAILED \u{2014} REMAINING WORK NEEDS ATTENTION",
        "waiting-detached" => "ARMED: NO REPORT YET",
        "claimed-partly" => "PARTLY DONE \u{2014} NOT COMPLETE",
        "claimed-not-met" => "NOT DONE \u{2014} NOT COMPLETE",
        "returned" => "ENDED \u{2014} NO OUTCOME CLAIMED",
        "failed" => "STOPPED \u{2014} NOT COMPLETE",
        _ if ENDED.contains(&v) || STALLED.contains(&v) => "ENDED \u{2014} NOT MARKED COMPLETE",
        "unassigned" => "NOT STARTED \u{2014} UNASSIGNED",
        _ if NOT_STARTED.contains(&v) => "NOT STARTED \u{2014} NOT COMPLETE",
        _ => "WORK IN FLIGHT \u{2014} NOT COMPLETE",
    }
}

/// `_options(raw)` of a decision's options.
fn options_of(raw: &Py) -> R<Py> {
    let mut out = Vec::new();
    match raw {
        Py::List(items) => {
            for o in items {
                match o {
                    Py::Dict(_) => {
                        let label = ["label", "text", "name"]
                            .iter()
                            .find_map(|k| o.get(k).filter(|v| v.truthy()));
                        match label {
                            Some(Py::Str(s)) => out.push(Py::Str(s.clone())),
                            Some(_) => return fwd("an option label that isn't text"),
                            None => {}
                        }
                    }
                    Py::None => {}
                    Py::Str(s) => out.push(Py::Str(s.clone())),
                    _ => return fwd("an option that isn't text"),
                }
            }
        }
        v if !v.truthy() => {}
        _ => return fwd("options that aren't a list"),
    }
    Ok(Py::List(out))
}

/// What the drawer reads of the work it was projected from.
pub(super) struct Drawer<'a> {
    pub(super) act: &'a Act,
    pub(super) value: &'a str,
    pub(super) seen: Option<&'a str>,
    pub(super) awaits: Option<&'a str>,
    pub(super) execs: &'a [Exec],
    pub(super) agents: &'a [String],
    pub(super) carrier_of: &'a [(String, Option<String>)],
    pub(super) decision_acts: &'a [Act],
    pub(super) decision_states:
        &'a HashMap<String, mentis_ops::expectation_states::ExpectationState>,
    pub(super) everything: &'a [Act],
    pub(super) kids: &'a [Py],
    pub(super) waiting_decisions: &'a [(String, bool, Option<String>)],
    pub(super) met: bool,
}

impl Ctx {
    /// What `project(..., full=True)` adds after the item: the drawer's own members.
    pub(super) fn drawer(&mut self, rec: &mut Rec<'_, '_>, item: &mut Py, i: &Drawer<'_>) -> R<()> {
        use mentis_ops::current_work::text::{clip, sentences, squeeze};
        if let Py::Dict(fields) = item {
            fields.retain(|(k, _)| k != "_seen" && k != "_awaits");
        }
        // -- agents ------------------------------------------------------------------
        let mut sorted: Vec<&Exec> = i.execs.iter().collect();
        sorted.sort_by(|a, b| a.key.partial_cmp(&b.key).unwrap_or(std::cmp::Ordering::Equal));
        let mut by_agent: Vec<(String, Vec<&Exec>)> =
            i.agents.iter().map(|p| (p.clone(), Vec::new())).collect();
        for e in sorted {
            let carrier = i
                .carrier_of
                .iter()
                .find(|(x, _)| *x == e.expectation)
                .and_then(|(_, c)| c.clone());
            let p = e
                .actor
                .clone()
                .filter(|a| !a.is_empty())
                .or(carrier.filter(|c| !c.is_empty()));
            let Some(p) = p else { continue };
            match by_agent.iter_mut().find(|(x, _)| *x == p) {
                Some((_, xs)) => xs.push(e),
                None => by_agent.push((p, vec![e])),
            }
        }
        let mut agents_detail = Vec::new();
        for (p, xs) in &by_agent {
            agents_detail.push(pyjson::dict([
                ("participant", Py::str(p)),
                ("alias", name(rec, Some(p))?),
                ("state_words", Py::str(agent_words(xs))),
                ("executions", Py::List(xs.iter().map(|x| x.py.clone()).collect())),
            ]));
        }
        // -- the Workflow ------------------------------------------------------------
        let persona = crate::resumption::status::persona(rec, &i.act.id)?;
        let progress =
            super::workflow::progress(rec, &i.act.id, i.act, &persona, i.kids, i.waiting_decisions)?;
        let mut done_when: Vec<String> = Vec::new();
        if let Py::List(ws) = &progress {
            for w in ws {
                let said = w.get("done_when").and_then(Py::as_str).unwrap_or("");
                if !said.trim_matches(mentis_record::pyunicode::isspace).is_empty()
                    && !w.get("placed").is_some_and(Py::truthy)
                    && !w.get("former").is_some_and(Py::truthy)
                    && !done_when.iter().any(|d| d == said)
                {
                    done_when.push(said.to_owned());
                }
            }
        }
        // -- decisions ----------------------------------------------------------------
        let mut decisions = Vec::new();
        for d in i.decision_acts {
            let Some(s) = i.decision_states.get(&d.id) else {
                return fwd("a decision under the work whose state this does not word");
            };
            let question = match d.detail_get("question")? {
                Some(Py::Str(q)) if !q.is_empty() => Some(q.clone()),
                Some(v) if v.truthy() => return fwd("a question that isn't text"),
                _ => self.text(rec, d.turn.as_deref())?,
            };
            let on = if d.detail_get("form")?.is_some_and(Py::truthy) {
                crate::resumption::status::asked_on(rec, d)?
            } else {
                d.turn.clone()
            };
            let said = clip(Some(&squeeze(question.as_deref().unwrap_or(""))), 400)
                .or_else(|| clip(s.because.as_deref(), 400));
            let options = match pyjson::loads(s.options.text()) {
                Some(v) => options_of(&v)?,
                None => return fwd("options this can't read"),
            };
            let origin = self.link(rec, on.as_deref(), d.conversation.as_deref())?;
            decisions.push(pyjson::dict([
                ("expectation", Py::str(&d.id)),
                ("question", Py::opt_str(said.as_deref())),
                ("options", options),
                ("answered", Py::Bool(s.response_present)),
                ("owed_by", Py::opt_str(s.expected_of.as_deref())),
                ("owed_by_alias", name(rec, s.expected_of.as_deref())?),
                ("origin", origin.unwrap_or(Py::None)),
            ]));
        }
        // -- the newest result's words --------------------------------------------------
        let newest = i
            .everything
            .iter()
            .filter(|a| a.is("result-returned") || a.is("result-recovered"))
            .fold(None::<&Act>, |best, a| match best {
                Some(b) if (b.seq, b.at) >= (a.seq, a.at) => Some(b),
                _ => Some(a),
            });
        let outcome = match newest {
            None => None,
            Some(n) => {
                let first = if n.is("result-returned") {
                    let words = self.text(rec, n.turn.as_deref())?;
                    sentences(words.as_deref(), 280)
                } else {
                    None
                };
                match first {
                    Some(f) => Some(f),
                    None => {
                        let said = match n.detail_get("text")? {
                            Some(Py::Str(t)) if !t.is_empty() => Some(t.clone()),
                            Some(v) if v.truthy() => return fwd("a result text that isn't text"),
                            _ => n.because.clone(),
                        };
                        sentences(said.as_deref(), 280)
                    }
                }
            }
        };
        let started = i
            .execs
            .iter()
            .filter_map(|e| e.started_at.clone())
            .filter(|s| !s.is_empty())
            .min();
        let can = super::workflow::changeable(rec, &i.act.id, self.owner.as_deref(), i.met)?;
        let mut workflow = super::workflow::history(rec, &i.act.id)?;
        workflow.set("can_change", can);
        workflow.set("progress", progress);
        workflow.set("progress_source", Py::str("computed"));
        let completes = done_when.join(" / ");
        item.set("heading", Py::str(heading(i.value, i.seen, i.awaits)));
        item.set("completes_when", if completes.is_empty() { Py::None } else { Py::Str(completes) });
        item.set(
            "completes_when_why",
            if done_when.is_empty() { Py::str(NO_COMPLETES_WHEN) } else { Py::None },
        );
        item.set("executions_words", Py::Str(words_of(i.execs)));
        item.set("agents_detail", Py::List(agents_detail));
        item.set("decisions", Py::List(decisions));
        item.set("outcome", Py::opt_str(outcome.as_deref()));
        item.set("started_at", Py::opt_str(started.as_deref()));
        item.set("workflow", workflow);
        Ok(())
    }
}
