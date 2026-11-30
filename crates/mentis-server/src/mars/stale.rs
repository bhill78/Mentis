//! Runs holding compiled permission rules, and what happens when the consent those rules were
//! compiled from narrows while they run (`mentis/web/compiled_runs.py`).
//!
//! A runtime is handed its rules when its session opens and cannot be handed new ones. A run whose
//! applied rules allow more than Mentis's own tools is therefore watched while it runs: after a
//! writer commit its consent is read again, and when what the old rules allowed is no longer
//! allowed the run is cancelled and `execution-restart-asked` recorded. Once it has ended,
//! [`restart_if_asked`] records `work-restarted` and the same request is dispatched again in a
//! fresh session under the consent now in force. Nothing here runs for any other run, and nothing
//! outlives its run.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Txn, WriteError, Writer};

use super::Cancellation;
use super::permissions::{Consent, LivePolicy, RuntimeRules, compile_runtime_rules};
use crate::artifacts::{Act, Rec, Stop};

pub const RESTART_ASKED: &str = "execution-restart-asked";
pub const RESTARTED: &str = "work-restarted";
pub const RESTART_HELD: &str = "restart-held";
const STOP_ASKED: &str = "execution-stop-asked";
/// Mentis's own acts are recorded as Mentis, never in the owner's name.
const SYSTEM: &str = "mentis";
/// Mentis's own tools: Mentis allows them in every mode, so losing the rule loses nothing.
const MENTIS_TOOLS: &str = "mcp__mentis__*";
/// At most this many restarts of one request per window; then the work is held for the owner.
const RESTART_CAP: usize = 3;
const RESTART_WINDOW_S: f64 = 3600.0;
/// How long one wait for a commit lasts before the run's end is looked for again.
const WAIT: Duration = Duration::from_millis(500);

/// The rules a session was opened under, and the consent mode they were compiled from.
pub struct Compiled {
    rules: RuntimeRules,
    mode: String,
}

impl Compiled {
    /// The rules this run's session is sent, when any of them is the runtime's to decide by.
    pub fn watched(runtime: &str, consent: &Consent) -> Option<Self> {
        let compiled = Self {
            rules: compile_runtime_rules(consent),
            mode: consent.mode.clone(),
        };
        (runtime == "claude" && !applied(&compiled.rules, &compiled.mode).is_empty())
            .then_some(compiled)
    }
}

/// `permission_rules.effective`: allow rules only under `task` (Approve All is sent as `task`),
/// never one that is also asked; deny rules always, as ask rules.
fn effective<'r>(rules: &'r RuntimeRules, mode: &str) -> (Vec<&'r str>, Vec<&'r str>) {
    let ask: Vec<&str> = rules.deny.iter().map(String::as_str).collect();
    let allow = if matches!(mode, "task" | "all") {
        rules
            .allow
            .iter()
            .map(String::as_str)
            .filter(|rule| !ask.contains(rule))
            .collect()
    } else {
        Vec::new()
    };
    (allow, ask)
}

fn applied<'r>(rules: &'r RuntimeRules, mode: &str) -> Vec<&'r str> {
    let (mut allow, _) = effective(rules, mode);
    allow.retain(|rule| *rule != MENTIS_TOOLS);
    allow
}

fn family(rule: &str) -> (&str, Option<&str>) {
    match rule.split_once('(') {
        Some((name, rest)) => (name, rest.strip_suffix(')')),
        None => (rule, None),
    }
}

/// Whether the allow rule's scope is wholly inside the rules `by`.
fn covers(allow: &str, by: &[&str]) -> bool {
    if by.contains(&allow) {
        return true;
    }
    let (name, _) = family(allow);
    if by.contains(&name) {
        return true;
    }
    name.starts_with("mcp__")
        && by.iter().any(|rule| {
            rule.strip_suffix('*')
                .is_some_and(|prefix| rule.ends_with("__*") && name.starts_with(prefix))
        })
}

/// A pattern's literal prefix, case classes read as their letter.
fn plain(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        match chars[at] {
            '[' if chars.get(at + 3) == Some(&']')
                && chars[at + 1].is_ascii_alphabetic()
                && chars[at + 2].is_ascii_alphabetic() =>
            {
                out.push(chars[at + 1]);
                at += 4;
            }
            '*' | '?' | '[' => break,
            other => {
                out.push(other);
                at += 1;
            }
        }
    }
    out.to_lowercase()
}

/// Whether an ask rule can match something the allow rule allows: true unless they are plainly
/// about different things.
fn intersects(ask: &str, allow: &str) -> bool {
    let (asked, asked_spec) = family(ask);
    let (allowed, allowed_spec) = family(allow);
    if allowed.starts_with("mcp__") || asked.starts_with("mcp__") {
        if !(allowed.starts_with("mcp__") && asked.starts_with("mcp__")) {
            return false;
        }
        if asked_spec.is_some() || allowed_spec.is_some() {
            return true;
        }
        return covers(ask, &[allow]) || covers(allow, &[ask]);
    }
    let within = |head: &str, tool: &str| match head {
        "Read" => matches!(tool, "Read" | "Grep" | "Glob"),
        "Edit" => matches!(tool, "Edit" | "Write" | "MultiEdit" | "NotebookEdit"),
        _ => false,
    };
    if !(asked == allowed || within(allowed, asked) || within(asked, allowed)) {
        return false;
    }
    match (asked_spec, allowed_spec) {
        (Some(asked), Some(allowed)) => {
            let (asked, allowed) = (plain(asked), plain(allowed));
            asked.starts_with(&allowed) || allowed.starts_with(&asked)
        }
        _ => true,
    }
}

/// Whether something the OLD rules, as MARS applied them, allowed is no longer allowed by the NEW
/// ones as MARS would apply them.
fn narrower(old: &RuntimeRules, old_mode: &str, new: &RuntimeRules, new_mode: &str) -> bool {
    let held = applied(old, old_mode);
    if held.is_empty() {
        return false;
    }
    let (allow, ask) = effective(new, new_mode);
    let (_, before) = effective(old, old_mode);
    let fresh: Vec<&str> = ask
        .into_iter()
        .filter(|rule| !before.contains(rule))
        .collect();
    held.iter()
        .any(|rule| !covers(rule, &allow) || fresh.iter().any(|asked| intersects(asked, rule)))
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

/// What the watch of one run needs.
pub struct Watch {
    pub writer: Writer,
    /// Reads the consent in force for the committed run.
    pub policy: LivePolicy,
    pub run: String,
    pub compiled: Compiled,
    pub cancellation: Cancellation,
}

impl Watch {
    /// Watch until the run ends (`done`) or its rules are stale, in which case it is cancelled.
    /// Blocks: called on a blocking thread.
    pub fn until(self, done: Arc<AtomicBool>) -> Result<(), String> {
        while !done.load(Ordering::SeqCst) {
            let position = self.writer.commit_position();
            // Asked first: before its start is committed there is nothing to check.
            if !self.started()? {
                self.writer.wait_for_commit_after(position, WAIT);
                continue;
            }
            // A recheck that fails stops the run: it fails closed.
            let why = match self.policy.consent_now() {
                Ok(consent) => narrower(
                    &self.compiled.rules,
                    &self.compiled.mode,
                    &compile_runtime_rules(&consent),
                    &consent.mode,
                )
                .then(|| {
                    format!(
                        "the owner narrowed what this run may do without asking (consent now: {})",
                        consent.mode
                    )
                }),
                Err(error) => Some(format!(
                    "its permission rules could not be checked ({error})"
                )),
            };
            if let Some(why) = why {
                if done.load(Ordering::SeqCst) {
                    return Ok(());
                }
                self.cancellation.cancel();
                return self.record(&why);
            }
            self.writer.wait_for_commit_after(position, WAIT);
        }
        Ok(())
    }

    fn started(&self) -> Result<bool, String> {
        let run = self.run.clone();
        self.writer
            .run(move |tx| {
                let mut rec = Rec::new(tx, std::path::Path::new(""));
                Ok(rec.act(Some(&run)).map_err(read)?.is_some())
            })
            .map_err(|error| format!("whether the watched run started could not be read: {error}"))
    }

    fn record(&self, why: &str) -> Result<(), String> {
        let why = format!(
            "{why}; its session's compiled permission rules are stale, so it is stopped and the work continues in a fresh session under the consent now in force"
        );
        let because: String = why.chars().take(300).collect();
        let run = self.run.clone();
        let id = fresh()?;
        self.writer
            .run(move |tx| {
                let mut rec = Rec::new(tx, std::path::Path::new(""));
                let Some(start) = rec.act(Some(&run)).map_err(read)? else {
                    return Ok(());
                };
                let cause = consent_act(&mut rec, &start)?;
                let mut detail = pyjson::dict([("reason", Py::str("consent-narrowed"))]);
                if let Some(cause) = cause {
                    detail.set("consent_act", Py::str(cause));
                }
                tx.append_act(&ActRecord {
                    id,
                    at: now(),
                    actor: SYSTEM.into(),
                    act: RESTART_ASKED.into(),
                    conversation: start.conversation.clone(),
                    turn: start.turn.clone(),
                    execution: start.execution.clone(),
                    runtime: start.runtime.clone(),
                    caused_by: Some(run.clone()),
                    because: Some(because),
                    detail: Some(detail),
                    ..ActRecord::default()
                })?;
                Ok(())
            })
            .map_err(|error| format!("the consent halt was not recorded: {error}"))
    }
}

/// The newest consent the owner set on this run or on its request.
fn consent_act(rec: &mut Rec<'_, '_>, start: &Act) -> Result<Option<String>, WriteError> {
    let mut acts = rec.children(&start.id).map_err(read)?;
    if let Some(request) = start.caused_by.as_deref() {
        acts.extend(rec.children(request).map_err(read)?);
    }
    Ok(acts
        .into_iter()
        .filter(|act| act.is("consent-set"))
        .max_by_key(|act| act.seq)
        .map(|act| act.id))
}

fn read(stop: Stop) -> WriteError {
    match stop {
        Stop::Write(error) => error,
        Stop::Forward(why) => WriteError::Refused {
            detail: format!("the record could not be read natively: {why}"),
        },
    }
}

fn fresh() -> Result<String, String> {
    crate::session_grant::uuid4()
        .map(|uuid| format!("opr-{}", &uuid.replace('-', "")[..12]))
        .map_err(|error| format!("a record id could not be made: {error}"))
}

/// How an ended run is treated (`compiled_runs.restart_if_asked`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Restart {
    /// An ordinary ending.
    Ordinary,
    /// Halted for stale rules and not restarted: the work has not ended.
    Held,
    /// `work-restarted` is recorded: dispatch the request again, fresh.
    Again { request: String },
}

/// After a run ended: if it was halted for stale rules, record that the same request runs again.
pub fn restart_if_asked(writer: &Writer, run: &str) -> Result<Restart, String> {
    let run = run.to_owned();
    let (restart_id, held_id) = (fresh()?, fresh()?);
    writer
        .run(move |tx| decide(tx, &run, &restart_id, &held_id, now()))
        .map_err(|error| format!("whether the halted run restarts could not be decided: {error}"))
}

fn decide(
    tx: &mut Txn<'_>,
    run: &str,
    restart_id: &str,
    held_id: &str,
    at: f64,
) -> Result<Restart, WriteError> {
    let mut rec = Rec::new(tx, std::path::Path::new(""));
    let acts = rec.children(run).map_err(read)?;
    let Some(asked) = acts.iter().rev().find(|act| act.is(RESTART_ASKED)) else {
        return Ok(Restart::Ordinary);
    };
    if acts.iter().any(|act| act.is(STOP_ASKED)) {
        return Ok(Restart::Ordinary);
    }
    let Some(begun) = rec.act(Some(run)).map_err(read)? else {
        return Ok(Restart::Ordinary);
    };
    let Some(request) = begun.caused_by.clone().filter(|id| !id.is_empty()) else {
        return Ok(Restart::Ordinary);
    };
    let own = rec.children(&request).map_err(read)?;
    let of_this_run = |act: &Act| {
        (act.is(RESTARTED) || act.is(RESTART_HELD))
            && act.detail_get("run").ok().flatten().and_then(Py::as_str) == Some(run)
    };
    if own.iter().any(of_this_run) {
        return Ok(Restart::Held);
    }
    let state = crate::resumption::standing_of_work(&mut rec, &request).map_err(read)?;
    if state.met || state.withdrawn {
        return Ok(Restart::Ordinary);
    }
    if state.live {
        return Ok(Restart::Held);
    }
    let recent: Vec<Py> = own
        .iter()
        .filter(|act| act.is(RESTARTED) && act.at >= at - RESTART_WINDOW_S)
        .map(|act| Py::str(&act.id))
        .collect();
    let about = Some(Py::List(vec![Py::str(&request)]));
    let record = |id: &str, act: &str, because: String, detail: Py| ActRecord {
        id: id.to_owned(),
        at,
        actor: SYSTEM.into(),
        act: act.into(),
        conversation: begun.conversation.clone(),
        turn: begun.turn.clone(),
        caused_by: Some(request.clone()),
        about: about.clone(),
        because: Some(because),
        detail: Some(detail),
        ..ActRecord::default()
    };
    if recent.len() >= RESTART_CAP {
        let held = record(
            held_id,
            RESTART_HELD,
            format!(
                "restarted {} times within the hour after its consent was narrowed; held for the owner to continue or change",
                recent.len()
            ),
            pyjson::dict([("run", Py::str(run)), ("restarts", Py::List(recent))]),
        );
        tx.append_act(&held)?;
        return Ok(Restart::Held);
    }
    let mut detail = pyjson::dict([
        ("run", Py::str(run)),
        ("asked", Py::str(&asked.id)),
        (
            "reason",
            asked
                .detail_get("reason")
                .ok()
                .flatten()
                .cloned()
                .unwrap_or(Py::None),
        ),
    ]);
    if let Some(cause) = asked
        .detail_get("consent_act")
        .ok()
        .flatten()
        .filter(|cause| cause.truthy())
    {
        detail.set("consent_act", cause.clone());
    }
    let restarted = record(
        restart_id,
        RESTARTED,
        "its previous session was stopped because the owner narrowed what it may do without asking; the work continues in a fresh session under the consent now in force".into(),
        detail,
    );
    tx.append_act(&restarted)?;
    Ok(Restart::Again { request })
}

/// What the fresh run of a restarted request is told first.
pub fn notice(restarted: &str) -> String {
    format!(
        "Your previous session of this work was stopped ({restarted}) because the owner narrowed what it may do without asking. Continue the work under the consent stated below; check what the previous session already did before redoing it, and end your run with a written report."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn consent(mode: &str) -> Consent {
        let mut consent = Consent::ask();
        consent.mode = mode.into();
        consent
    }

    #[test]
    fn only_approve_all_on_claude_is_watched_and_leaving_it_is_narrower() {
        assert!(Compiled::watched("codex", &consent("all")).is_none());
        for mode in ["ask", "task", "deny"] {
            assert!(
                Compiled::watched("claude", &consent(mode)).is_none(),
                "{mode}"
            );
        }
        let held = Compiled::watched("claude", &consent("all")).unwrap();
        for mode in ["ask", "task", "deny"] {
            let now = compile_runtime_rules(&consent(mode));
            assert!(narrower(&held.rules, &held.mode, &now, mode), "{mode}");
        }
        let same = compile_runtime_rules(&consent("all"));
        assert!(!narrower(&held.rules, &held.mode, &same, "all"));
    }

    #[test]
    fn rules_are_compared_as_mars_applies_them() {
        let rules = |allow: &[&str], deny: &[&str]| RuntimeRules {
            allow: allow.iter().map(|rule| (*rule).into()).collect(),
            deny: deny.iter().map(|rule| (*rule).into()).collect(),
            refuse: Vec::new(),
        };
        let old = rules(&["Edit(//w/**)", "mcp__x__read"], &[]);
        // A bare tool or a server wildcard covers; a new ask that can match narrows.
        assert!(!narrower(
            &old,
            "task",
            &rules(&["Edit", "mcp__x__*"], &[]),
            "task"
        ));
        assert!(narrower(
            &old,
            "task",
            &rules(&["Edit", "mcp__x__*"], &["Write(//w/a)"]),
            "task"
        ));
        assert!(!narrower(
            &old,
            "task",
            &rules(&["Edit", "mcp__x__*"], &["Read(//w/a)"]),
            "task"
        ));
        assert!(!narrower(
            &old,
            "task",
            &rules(&["Edit", "mcp__x__*"], &["Edit(//other/a)"]),
            "task"
        ));
        assert!(narrower(&old, "task", &old, "ask"));
        assert_eq!(plain("**/.[eE][nN][vV]"), "");
        assert_eq!(plain("//W/.[eE][nN][vV]"), "//w/.env");
    }
}
