//! The kept current work's items (`work_overview.project`), projected beside the writer.
//!
//! Built in steps (`docs/rust/M3-REMAINING.md`, "`work_overview`: what it needs"). Today: a
//! trunk's status as an item reads it ([`trunk_status_json`], `work.trunk_status`), read through
//! [`crate::artifacts::Rec::reading`] so it is the same reading `claim_resumption` does.

use std::path::Path;

mod kept;
pub(crate) mod project;

pub use kept::KeptItems;

use mentis_record::ReadScope;
use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Act, R, Rec, Stop, fwd};
use crate::resumption::status::{Observed, trunk_status};

/// What one projection pass has already looked up (`work_overview._Ctx`): each Conversation's Turn
/// places and current name. Lives for one pass.
#[derive(Default)]
pub(crate) struct Ctx {
    places: std::collections::HashMap<String, mentis_ops::conversation_window::TurnPlaces>,
    names: std::collections::HashMap<String, Py>,
}

/// `TITLE_MAX`.
const TITLE_MAX: usize = 90;

fn says_text(value: Option<&Py>) -> R<Option<String>> {
    match value {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(s)) => Ok(Some(s.clone())),
        Some(v) if !v.truthy() => Ok(None),
        Some(_) => fwd("words that aren't text"),
    }
}

impl Ctx {
    fn places(
        &mut self,
        rec: &mut Rec<'_, '_>,
        conversation: &str,
    ) -> R<&mentis_ops::conversation_window::TurnPlaces> {
        if !self.places.contains_key(conversation) {
            let mut scope = rec.scope();
            let read = mentis_ops::conversation_window::TurnPlaces::read(&mut scope, conversation)
                .or_else(|_| fwd("a Conversation's Turns this can't read"))?;
            self.places.insert(conversation.to_owned(), read);
        }
        Ok(&self.places[conversation])
    }

    /// `ctx.conversation_name(cid)`: its current name.
    pub(crate) fn conversation_name(&mut self, rec: &mut Rec<'_, '_>, cid: Option<&str>) -> R<Py> {
        let Some(cid) = cid.filter(|c| !c.is_empty()) else {
            return Ok(Py::None);
        };
        if let Some(held) = self.names.get(cid) {
            return Ok(held.clone());
        }
        let name = match rec.entry(cid)? {
            Some(e)
                if e.family.as_deref() == Some("entry")
                    && e.def_name.as_deref() == Some("conversation") =>
            {
                let body = rec.presented_body(cid)?.unwrap_or(e.body);
                body.get("name").cloned().unwrap_or(Py::None)
            }
            _ => Py::None,
        };
        self.names.insert(cid.to_owned(), name.clone());
        Ok(name)
    }

    /// `ctx.link(turn, conversation)`: a TurnLink, or `None` when there is no Turn.
    pub(crate) fn link(
        &mut self,
        rec: &mut Rec<'_, '_>,
        turn: Option<&str>,
        conversation: Option<&str>,
    ) -> R<Option<Py>> {
        let Some(turn) = turn.filter(|t| !t.is_empty()) else {
            return Ok(None);
        };
        let conversation = match conversation.filter(|c| !c.is_empty()) {
            Some(c) => Some(c.to_owned()),
            None => crate::thread_placement::conversation_of(rec, turn)?,
        };
        let number = match conversation.as_deref() {
            Some(c) => self.places(rec, c)?.number(turn).map_or(Py::None, Py::int),
            None => Py::None,
        };
        let name = self.conversation_name(rec, conversation.as_deref())?;
        Ok(Some(pyjson::dict([
            ("turn", Py::str(turn)),
            ("number", number),
            ("conversation", Py::opt_str(conversation.as_deref())),
            ("conversation_name", name),
        ])))
    }

    /// `ctx.replies(turn, conversation)`: how many Turns are under this one, whole.
    pub(crate) fn replies(
        &mut self,
        rec: &mut Rec<'_, '_>,
        turn: Option<&str>,
        conversation: Option<&str>,
    ) -> R<Py> {
        let (Some(turn), Some(conversation)) = (
            turn.filter(|t| !t.is_empty()),
            conversation.filter(|c| !c.is_empty()),
        ) else {
            return Ok(Py::None);
        };
        Ok(self
            .places(rec, conversation)?
            .replies(turn)
            .map_or(Py::None, Py::int))
    }

    /// `ctx.text(turn)`: the words of the Turn's own entry (`flow_text`), not its newest version.
    pub(crate) fn text(&mut self, rec: &mut Rec<'_, '_>, turn: Option<&str>) -> R<Option<String>> {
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

    /// `_title(ctx, act)`: the question a decision form asks, else the request's words without
    /// the mentions that open them, else why it was asked; one plain line, clipped.
    pub(crate) fn title(&mut self, rec: &mut Rec<'_, '_>, act: &Act) -> R<Py> {
        use mentis_ops::current_work::text::{clip, plain_line, without_leading_mentions};
        let question = says_text(act.detail_get("question")?)?;
        let mut line = plain_line(question.as_deref());
        if line.is_none() {
            let words = self.text(rec, act.turn.as_deref())?;
            line = plain_line(words.map(|w| without_leading_mentions(&w)).as_deref());
        }
        if line.is_none() {
            line = plain_line(act.because.as_deref());
        }
        Ok(Py::opt_str(clip(line.as_deref(), TITLE_MAX).as_deref()))
    }
}

/// `work_overview.project(ctx, act, viewer=viewer, runtime=RUNTIME)` of one trunk, as JSON with
/// Python's spelling and `_seen`/`_awaits` beside it, at `scope`'s position; `_result_index` and
/// `update_turns` are not projected yet. `Err` says why Python words it.
pub fn project_json(
    scope: &mut dyn ReadScope,
    root: &Path,
    expectation: &str,
    viewer: Option<&str>,
    now: f64,
) -> Result<String, String> {
    let mut rec = Rec::reading(scope, root);
    let got = (|| -> R<Py> {
        let Some(act) = rec.act(Some(expectation))? else {
            return fwd("not a request");
        };
        let mut ctx = Ctx::default();
        let mut motion = project::Motion::default();
        Ok(ctx
            .project(&mut rec, &mut motion, &act, viewer, &Observed::none(), 0, now)?
            .py)
    })();
    match got {
        Ok(item) => Ok(item.dumps()),
        Err(Stop::Forward(why)) => Err(why.to_owned()),
        Err(Stop::Write(error)) => Err(error.to_string()),
    }
}

/// `trunk_status(cv, expectation, viewer=viewer, runtime=RUNTIME)`'s `state`, `you_owe`,
/// `children`, `last_act` and the carrier's Participant, as JSON with Python's spelling, at
/// `scope`'s position. `Err` says why Python words it.
pub fn trunk_status_json(
    scope: &mut dyn ReadScope,
    root: &Path,
    expectation: &str,
    viewer: Option<&str>,
    now: f64,
) -> Result<String, String> {
    let mut rec = Rec::reading(scope, root);
    match trunk_status(&mut rec, expectation, viewer, &Observed::none(), now) {
        Ok(st) => Ok(pyjson::dict([
            ("state", st.state),
            ("you_owe", st.you_owe),
            ("children", st.children),
            ("last_act", st.last_act),
            ("carrier", Py::opt_str(st.carrier.as_deref())),
        ])
        .dumps()),
        Err(Stop::Forward(why)) => Err(why.to_owned()),
        Err(Stop::Write(error)) => Err(error.to_string()),
    }
}

/// `work_overview.iso(at)`: an act's epoch time as ISO 8601 UTC, to the microsecond Python keeps.
pub(crate) fn iso(at: f64) -> String {
    let seconds = at.floor();
    let micros = ((at - seconds) * 1e6).round_ties_even();
    let base = mentis_ops::python::when(at);
    if micros == 0.0 || micros >= 1e6 {
        return base;
    }
    format!("{}.{:06}Z", &base[..base.len() - 1], micros as i64)
}

fn iso_or_none(at: Option<f64>) -> Py {
    at.map_or(Py::None, |at| Py::str(iso(at)))
}

/// `runs.run_state`'s words in the contract's five (`_exec_state`). Nothing this projection asks
/// observes a run (`RUNTIME`), so `runtime-ended` is never reported as having succeeded.
fn exec_state(run: &str, ok: bool) -> &'static str {
    match run {
        "ended" | "completed" | "recovered" => "finished",
        "failed" => "failed",
        "tool-running" | "model-outstanding" | "helper-outstanding" => "running",
        "not-launched" => "not_started",
        "runtime-ended" if !ok => "failed",
        _ => "unknown",
    }
}

/// `run_state`'s words for a run this process holds and has not seen end (`_RUN_LIVE`).
const RUN_LIVE: [&str; 5] = [
    "tool-running",
    "model-outstanding",
    "helper-outstanding",
    "not-launched",
    "no-event",
];

/// One execution as an item counts and words it (`_executions_of`'s row).
pub(crate) struct Exec {
    pub(crate) py: Py,
    pub(crate) expectation: String,
    pub(crate) state: &'static str,
    pub(crate) actor: Option<String>,
    pub(crate) key: (i64, f64),
    /// `_run`: `run_state`'s own word, for a run that started.
    pub(crate) run: Option<String>,
    /// `_open`: open by the record's rule, or observed going.
    pub(crate) open: bool,
    pub(crate) started_at: Option<String>,
}

fn int_code(v: Option<&Py>) -> Py {
    match v {
        Some(Py::Int(d)) => Py::Int(d.clone()),
        Some(Py::Bool(b)) => Py::Bool(*b),
        _ => Py::None,
    }
}

impl Ctx {
    /// `_executions_of(ctx, exp_act, runtime, task)`: every run of ONE request (its own acts
    /// only), each in the contract's words; a request nothing has run for is one `not_started` row.
    pub(crate) fn executions_of(
        &mut self,
        rec: &mut Rec<'_, '_>,
        exp: &Act,
        task: &Py,
        now: f64,
    ) -> R<Vec<Exec>> {
        use crate::resumption::status::closed_starts;
        use mentis_ops::current_work::text::{clip, plain_line, sentences};
        let own = crate::outcomes::own_acts(rec, &exp.id)?;
        let key = |a: &Act| (a.seq, a.at);
        let mut starts: Vec<&Act> = own.iter().filter(|a| a.is(STARTED)).collect();
        starts.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal));
        let ends: Vec<&Act> = own.iter().filter(|a| ENDS.contains(&a.act.as_str())).collect();
        let mut by_key = ends.clone();
        by_key.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal));
        let mut end_of: std::collections::HashMap<&str, &Act> = std::collections::HashMap::new();
        for e in &by_key {
            if let Some(cause) = e.caused_by.as_deref().filter(|c| !c.is_empty()) {
                end_of.entry(cause).or_insert(e);
            }
        }
        let mut both = starts.clone();
        both.extend(ends.iter().copied());
        let closed = closed_starts(&both);
        let last_end = by_key.last().copied();
        let origin = match self.link(rec, exp.turn.as_deref(), exp.conversation.as_deref())? {
            Some(link) => link,
            None => Py::None,
        };
        let zone = crate::zone::HostZone;
        let mut out = Vec::new();
        for s in &starts {
            let end = end_of.get(s.id.as_str()).copied();
            let (run, words) = if end.is_none() && closed.contains(&s.id) {
                (
                    "superseded".to_owned(),
                    "no end recorded; a later run on the same handle ended, so it is not open"
                        .to_owned(),
                )
            } else {
                let rs = mentis_ops::working::run_state(
                    &crate::resumption::act_dict(s),
                    end.map(crate::resumption::act_dict).as_ref(),
                    None,
                    now,
                    &zone,
                );
                (
                    rs.get("state").and_then(Py::as_str).unwrap_or("").to_owned(),
                    rs.get("words").and_then(Py::as_str).unwrap_or("").to_owned(),
                )
            };
            let state = exec_state(&run, false);
            let summary = if state == "finished" {
                let from_turn = match end {
                    Some(end) if end.is(RETURNED) => {
                        sentences(self.text(rec, end.turn.as_deref())?.as_deref(), 160)
                    }
                    _ => None,
                };
                from_turn.or_else(|| clip(Some(&words), 160))
            } else if state == "failed"
                && let Some(end) = end
            {
                let said = plain_line(end.because.as_deref())
                    .unwrap_or_else(|| "failed; no reason recorded".into());
                clip(Some(&said), 160)
            } else {
                clip(Some(&words), 160)
            };
            let code = match end {
                Some(end) => int_code(end.detail_get("exit_code")?),
                None => Py::None,
            };
            let open = end.is_none()
                && !closed.contains(&s.id)
                && (last_end.is_none_or(|e| key(s) > key(e)) || RUN_LIVE.contains(&run.as_str()));
            let started_at = Some(iso(s.at));
            out.push(Exec {
                py: pyjson::dict([
                    ("expectation", Py::str(&exp.id)),
                    ("execution", Py::opt_str(s.execution.as_deref())),
                    ("runtime", Py::opt_str(s.runtime.as_deref())),
                    ("task", task.clone()),
                    ("state", Py::str(state)),
                    ("summary", Py::opt_str(summary.as_deref())),
                    ("started_at", Py::opt_str(started_at.as_deref())),
                    ("ended_at", iso_or_none(end.map(|e| e.at))),
                    ("exit_code", code),
                    ("origin", origin.clone()),
                ]),
                expectation: exp.id.clone(),
                state,
                actor: s.actor.clone(),
                key: key(s),
                run: Some(run),
                open,
                started_at,
            });
        }
        // A FAILURE THAT ENDED NO RUN: delivery failed before anything started.
        let started: std::collections::HashSet<&str> =
            starts.iter().map(|s| s.id.as_str()).collect();
        for e in &ends {
            if e.caused_by.as_deref().is_some_and(|c| started.contains(c)) || !e.is(FAILED) {
                continue;
            }
            let said = plain_line(e.because.as_deref())
                .unwrap_or_else(|| "failed before it started".into());
            out.push(Exec {
                py: pyjson::dict([
                    ("expectation", Py::str(&exp.id)),
                    ("execution", Py::opt_str(e.execution.as_deref())),
                    ("runtime", Py::opt_str(e.runtime.as_deref())),
                    ("task", task.clone()),
                    ("state", Py::str("failed")),
                    ("summary", Py::opt_str(clip(Some(&said), 160).as_deref())),
                    ("started_at", Py::None),
                    ("ended_at", Py::str(iso(e.at))),
                    ("exit_code", int_code(e.detail_get("exit_code")?)),
                    ("origin", origin.clone()),
                ]),
                expectation: exp.id.clone(),
                state: "failed",
                actor: e.actor.clone(),
                key: key(e),
                run: None,
                open: false,
                started_at: None,
            });
        }
        if out.is_empty() && !own.iter().any(|a| a.is("expectation-met")) {
            out.push(Exec {
                py: pyjson::dict([
                    ("expectation", Py::str(&exp.id)),
                    ("execution", Py::None),
                    ("runtime", Py::None),
                    ("task", task.clone()),
                    ("state", Py::str("not_started")),
                    ("summary", Py::None),
                    ("started_at", Py::None),
                    ("ended_at", Py::None),
                    ("exit_code", Py::None),
                    ("origin", origin.clone()),
                ]),
                expectation: exp.id.clone(),
                state: "not_started",
                actor: None,
                key: key(exp),
                run: None,
                open: false,
                started_at: None,
            });
        }
        Ok(out)
    }
}

/// `EXEC_STATES`, and `_counts(execs)`.
pub(crate) fn counts(execs: &[Exec]) -> Py {
    let mut c = [0i64; 5];
    for e in execs {
        let i = match e.state {
            "finished" => 0,
            "failed" => 1,
            "running" => 2,
            "not_started" => 3,
            _ => 4,
        };
        c[i] += 1;
    }
    pyjson::dict([
        ("finished", Py::int(c[0])),
        ("failed", Py::int(c[1])),
        ("running", Py::int(c[2])),
        ("not_started", Py::int(c[3])),
        ("unknown", Py::int(c[4])),
        ("total", Py::int(execs.len())),
    ])
}

const STARTED: &str = "execution-started";
const RETURNED: &str = "result-returned";
const FAILED: &str = "delivery-failed";
const ENDS: [&str; 3] = ["result-returned", "delivery-failed", "result-recovered"];
