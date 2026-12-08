//! The kept current work's items (`work_overview.project`), projected beside the writer.
//!
//! Built in steps (`docs/rust/M3-REMAINING.md`, "`work_overview`: what it needs"). Today: a
//! trunk's status as an item reads it ([`trunk_status_json`], `work.trunk_status`), read through
//! [`crate::artifacts::Rec::reading`] so it is the same reading `claim_resumption` does.

use std::path::Path;
use std::sync::{Arc, Mutex};

mod kept;
mod drawer;
mod results;
mod workflow;
pub(crate) mod project;

pub use kept::{KeptItems, Observer, phases_us};
pub use project::sections_us;
pub use kept::front_observed as kept_front_observed;

use mentis_ops::conversation_window::TurnPlaces;
use mentis_record::{Position, ReadScope};
use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Act, R, Rec, Stop, fwd};
pub use crate::resumption::status::Observed;
use crate::resumption::status::trunk_status;

/// `web._runtime_observation`'s shape -- `{"runs": {start: observation}, "instances": {execution:
/// liveness}, "why_not": ...}` -- as the projection reads it. A member that is `null` could not be
/// asked.
pub fn observed_from_json(runtime: &serde_json::Value) -> Observed {
    let runs = runtime.get("runs").and_then(|r| r.as_object()).map(|runs| {
        runs.iter()
            .filter_map(|(run, o)| {
                mentis_record::pyjson::loads(&o.to_string()).map(|py| (run.clone(), py))
            })
            .collect()
    });
    let instances = runtime.get("instances").and_then(|i| i.as_object()).map(|i| {
        i.iter()
            .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_owned())))
            .collect()
    });
    let why_not = runtime
        .get("why_not")
        .and_then(|w| mentis_record::pyjson::loads(&w.to_string()))
        .unwrap_or(Py::None);
    Observed {
        instances,
        runs,
        why_not,
        held_for: std::collections::HashSet::new(),
        faulty: false,
    }
}

/// What one projection pass has already looked up (`work_overview._Ctx`): each Conversation's Turn
/// places and current name. Lives for one pass.
#[derive(Default)]
pub(crate) struct Ctx {
    places: std::collections::HashMap<String, Arc<TurnPlaces>>,
    names: std::collections::HashMap<String, Py>,
    /// `ctx.stage_git`: this read's questions of git, and whether an item asked any.
    pub(crate) stage_git: crate::work_stage::StageGit,
    /// The pick-ups and carried completions a result index walks (kept, or read for this pass).
    pub(crate) relations: Option<std::sync::Arc<mentis_ops::current_work::relations::Relations>>,
    /// What the result indexes read (`structural`'s `deps`).
    pub(crate) result_deps: std::collections::BTreeSet<String>,
    /// Project the drawer too (`full=True`): the owner reading one work.
    pub(crate) full: bool,
    /// `mentis.fluid.home._Ctx`: omit Turn numbering and reply counts in origin/continuation links.
    pub(crate) unnumbered_links: bool,
    /// The record's owner, for the drawer's `changeable`.
    pub(crate) owner: Option<String>,
}

/// What items projected at one position of the record read in common, read once however many
/// items are projected there: each Conversation's Turn places (the whole Conversation, which holds
/// many items) and the acts under the nodes many items' lineages pass through. Dropped when the
/// position moves. A place is no part of what an item is projected again for (a reply is placed by
/// the Turns above it), and what an item reads of children it still counts as read (the item's
/// `Rec` keeps it), so sharing hides no dependency.
#[derive(Default)]
pub(crate) struct Places(Mutex<Held>);

#[derive(Default)]
struct Held {
    at: Position,
    places: std::collections::HashMap<String, Arc<TurnPlaces>>,
    /// Acts read by what they are under -- (which read, its key) -- that a second asking held.
    acts: std::collections::HashMap<(u8, String), Arc<Vec<crate::artifacts::Act>>>,
    /// What was asked once, not yet held.
    asked: std::collections::HashSet<(u8, String)>,
    /// Acts held under `acts`.
    rows: usize,
    /// The review verdicts, analysed once for every item (`outcomes::VerdictIndex`).
    verdicts: Option<Arc<crate::outcomes::VerdictIndex>>,
    /// Entries as they now read (`presented`), by id.
    now: std::collections::HashMap<String, Option<crate::artifacts::Now>>,
    /// How many times children were taken from what was held, and read.
    kept: u64,
    read: u64,
}

/// The most acts held for sharing at one position, and the most for one read: what repeats is the
/// few nodes many lineages pass through (and the few kinds every one asks of), not the Brain. A
/// read is held when it is asked a second time.
const ACTS_ROWS_MOST: usize = 16_000;
const ACTS_PER_READ_MOST: usize = 600;
/// The most entries held as they now read: the Conversations and people many items name.
const NOW_MOST: usize = 4_000;

impl Places {
    fn held(&self, position: Position) -> std::sync::MutexGuard<'_, Held> {
        let mut held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if held.at != position {
            *held = Held {
                at: position,
                ..Held::default()
            };
        }
        held
    }

    pub(crate) fn at(&self, position: Position, conversation: &str) -> Option<Arc<TurnPlaces>> {
        self.held(position).places.get(conversation).cloned()
    }

    pub(crate) fn keep(&self, position: Position, conversation: &str, places: Arc<TurnPlaces>) {
        self.held(position)
            .places
            .insert(conversation.to_owned(), places);
    }

    /// What another item read at this position under this key (`which`: which read).
    pub(crate) fn acts_at(
        &self,
        position: Position,
        which: u8,
        key: &str,
    ) -> Option<Arc<Vec<crate::artifacts::Act>>> {
        let mut held = self.held(position);
        let got = held.acts.get(&(which, key.to_owned())).cloned();
        if got.is_some() {
            held.kept += 1;
        }
        got
    }

    pub(crate) fn keep_acts(
        &self,
        position: Position,
        which: u8,
        key: &str,
        acts: &[crate::artifacts::Act],
    ) {
        let mut held = self.held(position);
        held.read += 1;
        let key = (which, key.to_owned());
        if acts.len() > ACTS_PER_READ_MOST || held.rows + acts.len() > ACTS_ROWS_MOST {
            return;
        }
        // held when asked a second time: what is asked once is not what repeats
        if held.asked.insert(key.clone()) {
            return;
        }
        held.rows += acts.len();
        held.acts.insert(key, Arc::new(acts.to_vec()));
    }

    /// `id` as another item found it now reads at this position.
    pub(crate) fn now_at(
        &self,
        position: Position,
        id: &str,
    ) -> Option<Option<crate::artifacts::Now>> {
        self.held(position).now.get(id).cloned()
    }

    pub(crate) fn keep_now(
        &self,
        position: Position,
        id: &str,
        now: &Option<crate::artifacts::Now>,
    ) {
        let mut held = self.held(position);
        if held.now.len() < NOW_MOST {
            held.now.insert(id.to_owned(), now.clone());
        }
    }

    pub(crate) fn verdicts_at(&self, position: Position) -> Option<Arc<crate::outcomes::VerdictIndex>> {
        self.held(position).verdicts.clone()
    }

    pub(crate) fn keep_verdicts(&self, position: Position, index: Arc<crate::outcomes::VerdictIndex>) {
        self.held(position).verdicts = Some(index);
    }

    /// What was read in common is let go: nothing is held between passes.
    pub(crate) fn release(&self) {
        let mut held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (kept, read) = (held.kept, held.read);
        *held = Held {
            kept,
            read,
            ..Held::default()
        };
    }

    /// How many times children were taken from what was held, and read (a measurement).
    pub fn children_asked(&self) -> (u64, u64) {
        let held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        (held.kept, held.read)
    }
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
    /// Fluid's compact work projection: omit Turn numbering and retain the owner identity used by
    /// the shared projector's `changeable` field.
    pub(crate) fn fluid(owner: Option<String>) -> Self {
        Self {
            unnumbered_links: true,
            owner,
            ..Self::default()
        }
    }

    fn places(
        &mut self,
        rec: &mut Rec<'_, '_>,
        conversation: &str,
    ) -> R<&TurnPlaces> {
        if !self.places.contains_key(conversation) {
            let places = match rec.shared_places_of(conversation)? {
                Some(shared) => shared,
                None => {
                    let mut scope = rec.scope();
                    Arc::new(
                        TurnPlaces::read(&mut scope, conversation)
                            .or_else(|_| fwd("a Conversation's Turns this can't read"))?,
                    )
                }
            };
            self.places.insert(conversation.to_owned(), places);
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
                if body.get("erased").is_some_and(Py::truthy) {
                    Py::str("Deleted conversation")
                } else {
                    body.get("name").cloned().unwrap_or(Py::None)
                }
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
        if self.unnumbered_links {
            return Ok(Some(pyjson::dict([
                ("turn", Py::str(turn)),
                ("number", Py::None),
                (
                    "conversation",
                    Py::opt_str(conversation.filter(|c| !c.is_empty())),
                ),
                ("conversation_name", Py::None),
            ])));
        }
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
        if self.unnumbered_links {
            return Ok(Py::None);
        }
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
    runtime: Option<&serde_json::Value>,
) -> Result<String, String> {
    project_json_deployed(scope, root, expectation, viewer, now, runtime, None)
}

/// [`project_json`], knowing the commit the server runs (`stage.deployed_commit()`): work that
/// recorded commits is then staged from git here; without it, such work forwards.
pub fn project_json_deployed(
    scope: &mut dyn ReadScope,
    root: &Path,
    expectation: &str,
    viewer: Option<&str>,
    now: f64,
    runtime: Option<&serde_json::Value>,
    deployed: Option<crate::work_stage::Deployed>,
) -> Result<String, String> {
    let observed = runtime.map_or_else(Observed::none, observed_from_json);
    let relations = mentis_ops::current_work::relations::Relations::build(&mut *scope)
        .map_err(|e| e.to_string())?;
    let mut rec = Rec::reading(scope, root);
    let got = (|| -> R<Py> {
        let Some(act) = rec.act(Some(expectation))? else {
            return fwd("not a request");
        };
        let mut ctx = Ctx {
            stage_git: crate::work_stage::StageGit::new(deployed),
            relations: Some(std::sync::Arc::new(relations)),
            ..Ctx::default()
        };
        let mut motion = project::Motion::default();
        Ok(ctx
            .project(&mut rec, &mut motion, &act, viewer, &observed, 0, now)?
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
    runtime: Option<&serde_json::Value>,
) -> Result<String, String> {
    let observed = runtime.map_or_else(Observed::none, observed_from_json);
    let mut rec = Rec::reading(scope, root);
    match trunk_status(&mut rec, expectation, viewer, &observed, now) {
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

/// `_runtime_ok(obs)`, for the kept model's signature.
pub(crate) fn runtime_ok_of(obs: Option<&Py>) -> bool {
    runtime_ok(obs)
}

/// `_runtime_ok(obs)`: whether the runtime itself reported a run that ended as succeeding.
fn runtime_ok(obs: Option<&Py>) -> bool {
    let Some(obs) = obs.filter(|o| o.truthy()) else {
        return false;
    };
    let given = |k: &str| obs.get(k).filter(|v| !matches!(v, Py::None));
    let code = if given("exited_at").is_some() {
        obs.get("process_exit")
    } else if given("ended_at").is_some() {
        obs.get("exit_code")
    } else {
        None
    };
    let term = obs.get("terminal").filter(|t| t.truthy());
    if let Some(term) = term
        && !term.get("ok").is_some_and(Py::truthy)
    {
        return false;
    }
    match code.filter(|c| !matches!(c, Py::None)) {
        Some(Py::Int(d)) => d == "0",
        Some(Py::Float(x)) => *x == 0.0,
        Some(Py::Bool(b)) => !*b,
        Some(_) => false,
        None => term.is_some_and(|t| t.get("ok").is_some_and(Py::truthy)),
    }
}

/// `runs.run_state`'s words in the contract's five (`_exec_state`); a runtime that reported its
/// run succeeding is `unknown` rather than `failed` until the record says how it ended.
fn exec_state(run: &str, ok: bool) -> &'static str {
    match run {
        "ended" | "completed" | "recovered" => "finished",
        "failed" => "failed",
        "running" | "tool-running" | "model-outstanding" | "helper-outstanding" => "running",
        "not-launched" => "not_started",
        "runtime-ended" if !ok => "failed",
        _ => "unknown",
    }
}

/// `run_state`'s words for a run this process holds and has not seen end (`_RUN_LIVE`). "running"
/// (a live run with an event) is what `working::run_state` says since the headless core; the three
/// after it are Mark III's, kept so an observation in their words still reads (ops-delegated: a
/// live run was worded "unknown" / started-no-end while it ran).
const RUN_LIVE: [&str; 6] = [
    "running",
    "tool-running",
    "model-outstanding",
    "helper-outstanding",
    "not-launched",
    "no-event",
];

/// One execution as an item counts and words it (`_executions_of`'s row).
pub(crate) struct Exec {
    /// The row as `_executions_of` words it: the full projection's (`/api/work`) `executions`, next.
    pub(crate) py: Py,
    pub(crate) expectation: String,
    pub(crate) state: &'static str,
    pub(crate) actor: Option<String>,
    pub(crate) key: (i64, f64),
    /// `_run`: `run_state`'s own word, for a run that started.
    pub(crate) run: Option<String>,
    /// `_open`: open by the record's rule, or observed going.
    pub(crate) open: bool,
    #[allow(dead_code)]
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
        observed: &Observed,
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
            // what this process holds of the run, where the record has not ended it
            let obs = match (&observed.runs, end) {
                (Some(runs), None) => runs.get(&s.id),
                _ => None,
            };
            let (run, words, ok) = if end.is_none() && closed.contains(&s.id) {
                (
                    "superseded".to_owned(),
                    "no end recorded; a later run on the same handle ended, so it is not open"
                        .to_owned(),
                    false,
                )
            } else {
                let rs = mentis_ops::working::run_state(
                    &crate::resumption::act_dict(s),
                    end.map(crate::resumption::act_dict).as_ref(),
                    obs,
                    now,
                    &zone,
                );
                (
                    rs.get("state").and_then(Py::as_str).unwrap_or("").to_owned(),
                    rs.get("words").and_then(Py::as_str).unwrap_or("").to_owned(),
                    runtime_ok(obs),
                )
            };
            let state = exec_state(&run, ok);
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
