//! `/api/working` (`mentis.operational.runs`), moving to Rust piece by piece (M1).
//!
//! - [`WorkingCount`]: `?count=1`, the closed activity surface's whole read: `len(open_runs())`,
//!   from the record's open runs as the working view holds them ([`AllOpenRuns`]). Durable: no live
//!   field changes it.
//! - [`run_state`] and [`clock`]: one run's state in words (`runs.run_state`, `runs.clock`), from its
//!   start act, its end act if the record holds one, and what the process holding MARS observed of
//!   it. A pure function; its parity with Python's is held by `tests/working.rs`.
//!
//! - [`delegated_from`]: whose Mentis delegation a run's request is (`runs._delegated_from_record`,
//!   `work._delegation_of`), read by the request's id and `caused_by` alone.
//!
//! - [`crate::asked::asked_with`]: who a run wore and how far it may go (Persona, Task Gravity,
//!   consent).
//!
//! - [`crate::delegated`]: the Mentis-delegated work a run's request is still waiting on
//!   (`_delegated`, `waiting_on`).

use std::sync::Arc;

use mentis_record::{Flow, Id, Param, ReadScope};

use crate::acts::Act;
use crate::pyjson::{Py, dict};
use crate::stored::python_says;
use crate::window::collections::PyRow;
use crate::working_views::{AllOpenRuns, Registry};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, act_columns};

/// One act by its id: the unique index.
pub const ACT_BY_ID: &str = concat!("SELECT ", act_columns!(), " FROM operational WHERE id = ?1");
/// `Conversations._children`: the acts one act caused, directly, in write order
/// (`idx_operational_caused_by`).
pub const ACTS_CAUSED_BY: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE caused_by = ?1 ORDER BY seq"
);

/// `cv._act(id)`.
pub(crate) fn act_by_id(scope: &mut dyn ReadScope, id: &str) -> Result<Option<Act>, OpError> {
    let mut out = None;
    scope.query(ACT_BY_ID, &[Param::Text(id)], &mut |row| {
        out = Some(Act::read(row, 0)?);
        Ok(Flow::Stop)
    })?;
    Ok(out)
}

/// `cv.history(caused_by=parent)`.
pub(crate) fn children(scope: &mut dyn ReadScope, parent: &str) -> Result<Vec<Act>, OpError> {
    let mut out = Vec::new();
    scope.query(ACTS_CAUSED_BY, &[Param::Text(parent)], &mut |row| {
        out.push(Act::read(row, 0)?);
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

/// `cv.alias(who)`: a Participant's current alias, anything else as itself.
pub(crate) fn alias(scope: &mut dyn ReadScope, who: &str) -> Result<String, OpError> {
    let names = crate::lists::aliases_of(scope, &[Id(who.to_owned())])?;
    Ok(names.get(who).cloned().unwrap_or_else(|| who.to_owned()))
}

/// `work._delegation_of(cv, expectation, exp, own)`: the newest `work-delegated` act that handed
/// this request on, under the request that caused it or under one that picked it up. `exp` is the
/// request's own act, `own` the acts it caused.
pub(crate) fn delegation_of(
    scope: &mut dyn ReadScope,
    expectation: &str,
    exp: Option<&Act>,
    own: &[Act],
) -> Result<Option<Act>, OpError> {
    let mut unders: Vec<String> = Vec::new();
    let under = |u: String, unders: &mut Vec<String>| {
        if !u.is_empty() && !unders.contains(&u) {
            unders.push(u);
        }
    };
    if let Some(caused_by) = exp.and_then(|exp| exp.caused_by.clone()) {
        under(caused_by, &mut unders);
    }
    for act in own.iter().filter(|act| act.is("expectation-assigned")) {
        let Some(picked) = act.detail_object()?.get("picked_up_under").cloned() else {
            continue;
        };
        match picked.string()? {
            Some(picked) => under(picked, &mut unders),
            None if picked.truthy() == Some(false) => {}
            None => return Err(python_says("a `picked_up_under` that isn't text")),
        }
    }
    let mut found: Option<Act> = None;
    for u in &unders {
        for act in children(scope, u)? {
            if !act.is("work-delegated") {
                continue;
            }
            let named = act
                .about()?
                .items_or_none()?
                .iter()
                .any(|item| item.string().ok().flatten().as_deref() == Some(expectation));
            // `max` by `at`: the first of the newest
            if named && found.as_ref().is_none_or(|held| act.at > held.at) {
                found = Some(act);
            }
        }
    }
    Ok(found)
}

/// `runs._delegated_from_record(cv, expectation)`: who delegated this request and under which
/// request, from the record; `None` when it was not delegated. A record Python would have to read
/// (an act that isn't JSON) forwards rather than say "not delegated".
pub fn delegated_from(
    scope: &mut dyn ReadScope,
    expectation: Option<&str>,
) -> Result<Option<Py>, OpError> {
    let Some(expectation) = expectation.filter(|exp| !exp.is_empty()) else {
        return Ok(None);
    };
    let exp = act_by_id(scope, expectation)?;
    let own = children(scope, expectation)?;
    let Some(found) = delegation_of(scope, expectation, exp.as_ref(), &own)? else {
        return Ok(None);
    };
    let by = found.actor.clone().filter(|by| !by.is_empty());
    let by_name = match &by {
        Some(by) => Py::str(alias(scope, by)?.trim_start_matches('@')),
        None => Py::None,
    };
    Ok(Some(dict([
        ("by", Py::opt_str(found.actor.as_deref())),
        ("by_name", by_name),
        ("expectation", Py::opt_str(found.caused_by.as_deref())),
        ("at", Py::Float(found.at)),
        ("source", Py::str("recorded")),
    ])))
}

/// `GET /api/working?count=1`.
#[derive(Clone, Copy, Debug, Default)]
pub struct WorkingCount;

impl ReadOp for WorkingCount {
    type Args = Arc<Registry<AllOpenRuns>>;
    type Row = PyRow;
    const NAME: &'static str = "working-count";
    /// One statement when anything moved since the view looked, none otherwise.
    const BUDGET: Budget = Budget { statements: 2 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let open = request.args.with(&(), scope, |view, _| view.len())?;
        Ok(ReadAnswer {
            rows: vec![PyRow(dict([
                ("open", Py::int(open)),
                ("counted", Py::Bool(true)),
            ]))],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// A civil date and time, as `time.localtime` gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

/// Where the owner reads the time: `time.localtime`. The server's is the host's zone; a test's is
/// UTC, with Python asked under `TZ=UTC`.
pub trait LocalTime {
    fn civil(&self, seconds: i64) -> Civil;
}

/// UTC.
#[derive(Clone, Copy, Debug, Default)]
pub struct Utc;

impl LocalTime for Utc {
    fn civil(&self, seconds: i64) -> Civil {
        civil_of(seconds, 0)
    }
}

/// `seconds` since the epoch, `offset` seconds east of UTC, as a civil date and time
/// (Howard Hinnant's `civil_from_days`).
pub fn civil_of(seconds: i64, offset: i64) -> Civil {
    let local = seconds + offset;
    let days = local.div_euclid(86_400);
    let of_day = local.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    Civil {
        year,
        month,
        day,
        hour: (of_day / 3600) as u32,
        minute: (of_day % 3600 / 60) as u32,
        second: (of_day % 60) as u32,
    }
}

/// A Python number as seconds, as `time.localtime` floors it. Anything else is not a time.
fn seconds(at: &Py) -> Option<f64> {
    match at {
        Py::Float(value) if value.is_finite() => Some(*value),
        Py::Int(digits) => digits.parse::<f64>().ok(),
        Py::Bool(value) => Some(f64::from(u8::from(*value))),
        _ => None,
    }
}

/// `runs.clock(at, now=now)`: the clock, and the date if not today. `?` for no time.
pub fn clock(at: &Py, now: f64, zone: &dyn LocalTime) -> String {
    let Some(at) = seconds(at) else {
        return "?".to_owned();
    };
    let t = zone.civil(at.floor() as i64);
    let today = zone.civil(now.floor() as i64);
    let time = format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second);
    if (t.year, t.month, t.day) == (today.year, today.month, today.day) {
        return time;
    }
    format!("{:04}-{:02}-{:02} {time}", t.year, t.month, t.day)
}

/// `str.split()`'s separators: Unicode whitespace and the four ASCII information separators.
fn is_python_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `runs._short(text, limit)`.
fn short(text: &str, limit: usize) -> String {
    let joined = text
        .split(is_python_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if joined.chars().count() <= limit {
        return joined;
    }
    let mut cut: String = joined.chars().take(limit - 1).collect();
    cut.push('…');
    cut
}

fn get<'a>(value: &'a Py, name: &str) -> &'a Py {
    static NONE: Py = Py::None;
    value.get(name).unwrap_or(&NONE)
}

/// `d.get(name) or {}`, as a dict to read from.
fn or_empty<'a>(value: &'a Py, name: &str) -> &'a Py {
    static EMPTY: Py = Py::Dict(Vec::new());
    match value.get(name) {
        Some(found) if found.truthy() => found,
        _ => &EMPTY,
    }
}

fn is_none(value: &Py) -> bool {
    matches!(value, Py::None)
}

/// `str(x or "")`, for a value the record holds as text.
fn text_or_empty(value: &Py) -> String {
    match value {
        Py::Str(text) => text.clone(),
        other if !other.truthy() => String::new(),
        other => other.dumps(),
    }
}

const PERMISSION_KEYS: [&str; 8] = [
    "form",
    "decision",
    "title",
    "summary",
    "kind",
    "asked_at",
    "post",
    "conversation",
];

fn permission_of(asked: &Py) -> Py {
    Py::Dict(
        PERMISSION_KEYS
            .iter()
            .map(|key| ((*key).to_owned(), get(asked, key).clone()))
            .collect(),
    )
}

/// `runs.run_state(start, end, observation, now=now)`: one run's state in words, with the time and
/// source that support it. `end` is the act that closed it, if the record holds one;
/// `observation` is what the process holding MARS holds of it (`agents_runs`' shape), if it holds
/// it at all. The record decides open or closed; the observation only ever qualifies a run the
/// record says is open.
pub fn run_state(
    start: &Py,
    end: Option<&Py>,
    observation: Option<&Py>,
    now: f64,
    zone: &dyn LocalTime,
) -> Py {
    let c = |at: &Py| clock(at, now, zone);
    let mut out = dict([
        ("run", get(start, "id").clone()),
        ("instance", get(start, "execution").clone()),
        ("runtime", get(start, "runtime").clone()),
        ("started_at", get(start, "at").clone()),
        ("held_here", Py::Bool(false)),
    ]);
    let said =
        |out: &mut Py, state: &str, words: String, at: Py, source: &str, ended_by: Option<Py>| {
            out.set("state", Py::str(state));
            out.set("words", Py::Str(words));
            out.set("at", at);
            out.set("source", Py::str(source));
            if let Some(by) = ended_by {
                out.set("ended_by", by);
            }
        };

    // -- closed by the record --
    if let Some(end) = end {
        let at = get(end, "at").clone();
        let by = Some(get(end, "id").clone());
        let when = c(&at);
        let act = get(end, "act").as_str();
        let detail = or_empty(end, "detail");
        let (state, words) = if act == Some("result-returned") {
            ("ended", format!("ended · {when}"))
        } else if act == Some("result-recovered") {
            let answered = get(detail, "response_owner").as_str() == Some("respond");
            (
                "recovered",
                format!(
                    "recovered: the run ended and nothing here saw it{} · {when}",
                    if answered {
                        "; it had already answered"
                    } else {
                        "; its answer was read back from the runtime"
                    }
                ),
            )
        } else if text_or_empty(get(end, "because")).contains("terminal 'cancelled'") {
            (
                "stopped",
                format!(
                    "stopped: the session was cancelled; the work it was doing stays open · {when}"
                ),
            )
        } else if get(detail, "terminal").as_str() == Some("interrupted") {
            (
                "interrupted",
                format!(
                    "interrupted: the server it ran under stopped; the run is over and the work it \
                     was doing stays open · {when}"
                ),
            )
        } else {
            let because = get(end, "because");
            let because = if because.truthy() {
                text_or_empty(because)
            } else {
                "no reason recorded".to_owned()
            };
            (
                "failed",
                format!("failed: {} · {when}", short(&because, 160)),
            )
        };
        said(&mut out, state, words, at, "recorded", by);
        return out;
    }

    // -- open by the record, and nobody here holds it --
    let Some(o) = observation else {
        let at = get(start, "at").clone();
        let words = format!(
            "execution open; no process here holds it — current state unknown · started {}",
            c(&at)
        );
        said(&mut out, "unknown", words, at, "unknown", None);
        return out;
    };

    // -- open by the record, and held here --
    out.set("held_here", Py::Bool(true));
    let last = get(o, "last_event");
    let permission = get(o, "permission");
    let permissions = match o.get("permissions") {
        Some(Py::List(asked)) => asked.iter().map(permission_of).collect(),
        _ => Vec::new(),
    };
    let ended_at = get(o, "ended_at");
    out.set("last_event", last.clone());
    out.set("activity", get(o, "activity").clone());
    out.set("activity_at", get(o, "activity_at").clone());
    out.set(
        "stopping",
        Py::Bool(get(o, "stop").truthy() && !ended_at.truthy()),
    );
    out.set(
        "permission",
        if permission.truthy() {
            permission_of(permission)
        } else {
            Py::None
        },
    );
    out.set("permissions", Py::List(permissions));
    let performing = get(o, "performing_since");
    if !is_none(ended_at) {
        let words = format!(
            "the run returned · {}; its end is not recorded yet",
            c(ended_at)
        );
        said(
            &mut out,
            "runtime-ended",
            words,
            ended_at.clone(),
            "runtime",
            None,
        );
    } else if is_none(performing) {
        let opened = get(o, "opened_at");
        let words = format!(
            "execution open; this process holds it and has not handed it to MARS yet · since {}",
            c(opened)
        );
        said(
            &mut out,
            "not-launched",
            words,
            opened.clone(),
            "runtime",
            None,
        );
    } else if !get(o, "running").truthy() {
        let words = format!(
            "execution open; handed to MARS at {}, and MARS does not report it running",
            c(performing)
        );
        said(
            &mut out,
            "not-running",
            words,
            performing.clone(),
            "runtime",
            None,
        );
    } else if last.truthy() {
        let at = get(last, "at");
        let what = get(last, "what");
        let what = match what {
            Py::Str(text) => text.clone(),
            other => other.dumps(),
        };
        let words = format!("running; latest event: {what} · {}", c(at));
        said(&mut out, "running", words, at.clone(), "runtime", None);
    } else {
        let words = format!("running; no event reported since {}", c(performing));
        said(
            &mut out,
            "no-event",
            words,
            performing.clone(),
            "runtime",
            None,
        );
    }
    out
}

/// An act as `_act_of` hands it to a reader that takes it whole.
pub(crate) fn act_py(act: &Act) -> Result<Py, OpError> {
    let opt = |value: &Option<String>| Py::opt_str(value.as_deref());
    Ok(dict([
        ("id", Py::str(act.id.as_str())),
        ("act", opt(&act.act)),
        ("at", Py::Float(act.at)),
        ("actor", opt(&act.actor)),
        ("conversation", opt(&act.conversation)),
        ("turn", opt(&act.turn)),
        ("execution", opt(&act.execution)),
        ("runtime", opt(&act.runtime)),
        ("because", opt(&act.because)),
        ("caused_by", opt(&act.caused_by)),
        ("about", crate::asked::loaded(act.about()?.text())?),
        ("detail", crate::asked::detail_of(act)?),
    ]))
}

/// `RECENT_ENDED`: how many recently ended runs the full answer lists.
pub const RECENT_ENDED: usize = 6;
/// The most statements one row reads besides its request's lineage.
pub const ROW_STATEMENTS: u32 = 48 + crate::delegated::STATEMENTS;
/// And for each level of that lineage ([`crate::asked`]).
pub const LEVEL_STATEMENTS: u32 = 10;

/// The most statements the full answer reads when it lists `rows` rows whose deepest lineage is
/// `deepest` levels: the view's refresh, then each row. Linear in what it shows, and no number of
/// rows or levels is refused, so [`Working::BUDGET`] holds no fixed number.
pub const fn statements_for(rows: u32, deepest: u32) -> u32 {
    2 + rows * (ROW_STATEMENTS + LEVEL_STATEMENTS * deepest)
}

/// What the full `/api/working` is answered from besides the record: what the front holds of each
/// run (MARS's child is the front's), the time it is asked at, the zone its times are worded in, and
/// what the dispatcher said of its drain.
#[derive(Clone)]
pub struct WorkingArgs {
    pub runs: Arc<Registry<AllOpenRuns>>,
    pub observed: Arc<crate::overlay::RunObservations>,
    /// `cv.active_executions()`, as the front holds them.
    pub active: Arc<Vec<crate::overlay::ActiveExecution>>,
    pub now: f64,
    pub zone: Arc<dyn LocalTime + Send + Sync>,
    pub draining: Py,
    pub dispatches_held: u64,
}

/// What `GET /fluid/api/home/activity` needs from the kept run view.
#[derive(Clone)]
pub struct HomeActivityArgs {
    pub runs: Arc<Registry<AllOpenRuns>>,
}

/// `GET /fluid/api/home/activity`: every open run, newest first, followed by the six most
/// recently ended runs, as ids. This is the same kept open-runs view used by `/api/working` and
/// `/api/activity`; only the open starts need point reads, to preserve Python's ordering by `at`.
#[derive(Clone, Copy, Debug, Default)]
pub struct HomeActivity;

impl ReadOp for HomeActivity {
    type Args = HomeActivityArgs;
    type Row = PyRow;
    const NAME: &'static str = "home-activity";
    /// Linear in the open runs returned by Python. The kept view refresh is one indexed tail read,
    /// and every open start is read through operational's unique id index.
    const BUDGET: Budget = Budget {
        statements: u32::MAX,
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let (open, ended) = request.args.runs.with(&(), scope, |view, _| {
            let open = view
                .starts()
                .map(|start| start.id.clone())
                .collect::<Vec<_>>();
            let mut ended = Vec::new();
            for end in view.newest_ends() {
                let Some(start) = end.caused_by.as_deref() else {
                    continue;
                };
                if !view.is_start(start) || ended.iter().any(|seen| seen == start) {
                    continue;
                }
                ended.push(start.to_owned());
                if ended.len() >= RECENT_ENDED {
                    break;
                }
            }
            (open, ended)
        })?;

        let mut opened = Vec::with_capacity(open.len());
        for id in open {
            let start = act_by_id(scope, &id)?
                .ok_or_else(|| python_says("an open run's start that isn't there"))?;
            opened.push((id, start.at));
        }
        // Python's sort is stable: equal times keep the view's record order.
        opened.sort_by(|a, b| b.1.total_cmp(&a.1));
        let open_ids = opened.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        let open_count = open_ids.len();
        let ended_count = ended.len();
        let mut items = open_ids;
        for id in ended {
            if !items.iter().any(|seen| seen == &id) {
                items.push(id);
            }
        }
        let total = items.len();
        let limit = request.limit.unwrap_or(30) as usize;
        items.truncate(limit);
        let answer = dict([
            ("key", Py::str("home:activity")),
            ("items", Py::List(items.into_iter().map(Py::str).collect())),
            ("open", Py::int(open_count)),
            ("ended", Py::int(ended_count)),
            ("total", Py::int(total)),
            ("omitted", Py::int(total.saturating_sub(limit))),
            ("limit", Py::int(limit)),
        ]);
        Ok(ReadAnswer {
            rows: vec![PyRow(answer)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// `GET /api/working` (`runs.working`, with `draining` and `dispatches_held`): every open run,
/// newest first, and the few most recently ended, each in one sentence with what the record says
/// of its request.
///
/// What [`crate::delegated`] says is Python's is forwarded.
#[derive(Clone, Copy, Debug, Default)]
pub struct Working;

/// `_delegated` of each request, read once however many of its runs are listed.
type Delegated = std::collections::HashMap<String, Py>;

/// `_row(cv, start, end, observation, now=now)`.
#[allow(clippy::too_many_arguments)]
fn row(
    scope: &mut dyn ReadScope,
    kids: &mut crate::consent::Kids,
    delegated: &mut Delegated,
    active: &[crate::overlay::ActiveExecution],
    start: &Act,
    end: Option<&Act>,
    observation: Option<&Py>,
    now: f64,
    zone: &dyn LocalTime,
) -> Result<Py, OpError> {
    let end = end.map(act_py).transpose()?;
    let mut s = run_state(&act_py(start)?, end.as_ref(), observation, now, zone);
    if let Py::Dict(asked) = crate::asked::asked_with_reading(scope, kids, start)? {
        for (key, value) in asked {
            s.set(&key, value);
        }
    }
    let detail = crate::asked::detail_of(start)?;
    let d = crate::asked::or_dict(&detail)?;
    let name = match start.actor.as_deref().filter(|actor| !actor.is_empty()) {
        Some(actor) => alias(scope, actor)?,
        None => String::new(),
    };
    let name = if name.is_empty() { "?" } else { name.as_str() };
    let requested = get(d, "requested_model");
    let model = if requested.truthy() {
        requested.clone()
    } else {
        get(d, "selected_model").clone()
    };
    let from = delegated_from(scope, start.caused_by.as_deref())?.unwrap_or(Py::None);
    let waits = match start.caused_by.as_deref().filter(|exp| !exp.is_empty()) {
        Some(exp) => match delegated.get(exp) {
            Some(held) => held.clone(),
            None => {
                let read = crate::delegated::delegated(scope, kids, Some(exp), active)?;
                delegated.insert(exp.to_owned(), read.clone());
                read
            }
        },
        None => Py::None,
    };
    let workers = match observation.map(|o| get(o, "workers")) {
        Some(Py::List(workers)) => Py::List(workers.clone()),
        Some(other) if other.truthy() => return Err(python_says("workers that aren't a list")),
        _ => Py::List(Vec::new()),
    };
    let opt = |value: &Option<String>| Py::opt_str(value.as_deref());
    for (key, value) in [
        ("name", Py::str(name.trim_start_matches('@'))),
        ("actor", opt(&start.actor)),
        ("conversation", opt(&start.conversation)),
        ("turn", opt(&start.turn)),
        ("expectation", opt(&start.caused_by)),
        ("model_requested", model),
        ("runtime", opt(&start.runtime)),
        ("delegated", waits),
        ("delegated_from", from),
        ("workers", workers),
    ] {
        s.set(key, value);
    }
    Ok(s)
}

impl ReadOp for Working {
    type Args = WorkingArgs;
    type Row = PyRow;
    const NAME: &'static str = "working";
    /// Linear in what it lists: [`statements_for`].
    const BUDGET: Budget = Budget {
        statements: u32::MAX,
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let answer = working(scope, &request.args, RECENT_ENDED)?;
        Ok(ReadAnswer {
            rows: vec![PyRow(answer)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// `agents_runs()[run]`: what the front holds of a run, in the shape [`run_state`] and `_row` read.
pub fn observation(o: &crate::overlay::RunObservation) -> Result<Py, OpError> {
    let load = |held: &crate::stored::Stored| {
        crate::pyjson::loads(held.text())
            .ok_or_else(|| python_says("a run's member this can't read"))
    };
    let float = |at: Option<f64>| at.map_or(Py::None, Py::Float);
    let workers = o
        .workers
        .as_ref()
        .ok_or_else(|| python_says("a run whose workers the front doesn't hold"))?;
    let mut permissions = Vec::with_capacity(o.permissions.len());
    for asked in &o.permissions {
        permissions.push(load(asked)?);
    }
    Ok(dict([
        ("run", Py::str(o.run.as_str())),
        ("instance", Py::str(o.instance.as_str())),
        ("opened_at", Py::Float(o.opened_at)),
        ("performing_since", float(o.performing_since)),
        ("last_event", load(&o.last_event)?),
        ("ended_at", float(o.ended_at)),
        ("stop", load(&o.stop)?),
        ("outcome", load(&o.outcome)?),
        ("permission", load(&o.permission)?),
        ("permissions", Py::List(permissions)),
        ("activity", Py::opt_str(o.activity.as_deref())),
        ("activity_at", float(o.activity_at)),
        ("workers", load(workers)?),
        ("running", Py::Bool(o.running)),
    ]))
}

/// `working(cv, agents, recent=recent)`, with `draining` and `dispatches_held`.
pub(crate) fn working(
    scope: &mut dyn ReadScope,
    args: &WorkingArgs,
    recent: usize,
) -> Result<Py, OpError> {
    let (open, ended) = args.runs.with(&(), scope, |view, _| {
        (
            view.starts().cloned().collect::<Vec<_>>(),
            view.recently_ended(recent)
                .into_iter()
                .map(|(end, start)| (end.id.clone(), start.to_owned()))
                .collect::<Vec<_>>(),
        )
    })?;
    let mut kids = crate::consent::Kids::default();
    let mut ends = Vec::with_capacity(ended.len());
    for (end, start) in &ended {
        let (Some(end), Some(start)) = (act_by_id(scope, end)?, act_by_id(scope, start)?) else {
            return Err(python_says("a run's end or start that isn't there"));
        };
        ends.push((start, end));
    }
    let mut starts = Vec::with_capacity(open.len());
    for start in &open {
        starts.push(
            act_by_id(scope, &start.id)?
                .ok_or_else(|| python_says("an open run's start that isn't there"))?,
        );
    }
    // `sorted(opened, key=at, reverse=True)`: newest first, of equal times the earlier first
    starts.sort_by(|a, b| b.at.total_cmp(&a.at));
    let zone = &*args.zone;
    let mut delegated = Delegated::new();
    let active = args.active.as_slice();
    let mut rows = Vec::with_capacity(starts.len());
    for start in &starts {
        let observation = args.observed.get(&start.id).map(observation).transpose()?;
        rows.push(row(
            scope,
            &mut kids,
            &mut delegated,
            active,
            start,
            None,
            observation.as_ref(),
            args.now,
            zone,
        )?);
    }
    // the open run a delegation came from, where one is open
    let mut by_request: Vec<(String, Py)> = Vec::new();
    for row in &rows {
        if let Some(exp) = row
            .get("expectation")
            .and_then(Py::as_str)
            .filter(|e| !e.is_empty())
        {
            let run = get(row, "run").clone();
            match by_request.iter_mut().find(|(held, _)| held == exp) {
                Some(found) => found.1 = run,
                None => by_request.push((exp.to_owned(), run)),
            }
        }
    }
    for row in &mut rows {
        let Some(Py::Dict(_)) = row.get("delegated_from") else {
            continue;
        };
        let mut origin = get(row, "delegated_from").clone();
        let Some(exp) = origin.get("expectation").and_then(Py::as_str) else {
            continue;
        };
        if let Some((_, run)) = by_request.iter().find(|(held, _)| held == exp)
            && run.truthy()
        {
            origin.set("run", run.clone());
            row.set("delegated_from", origin);
        }
    }
    let mut done = Vec::with_capacity(ends.len());
    for (start, end) in &ends {
        done.push(row(
            scope,
            &mut kids,
            &mut delegated,
            active,
            start,
            Some(end),
            None,
            args.now,
            zone,
        )?);
    }
    Ok(dict([
        ("open", Py::List(rows)),
        ("ended", Py::List(done)),
        ("why_not", Py::None),
        ("observed_at", Py::Float(args.now)),
        ("draining", args.draining.clone()),
        ("dispatches_held", Py::int(args.dispatches_held)),
    ]))
}

/// `runs._RECORDED`: what a run's end act keeps of what it did and used (`recorded_end`).
pub const RECORDED_KEYS: [&str; 24] = [
    "tool_calls",
    "tokens",
    "tokens_cover",
    "tokens_by_model",
    "cost",
    "context_used",
    "context_size",
    "native_workers",
    "collected_text",
    "collected_text_chars",
    "collected_text_format",
    "error",
    "error_kind",
    "notes",
    "returned_artifacts",
    "reply_turn",
    "response_owner",
    "request",
    "request_turn",
    "terminal",
    "exit_code",
    "timed_out",
    "runtime_evidence",
    "outcome_unclaimed",
];

/// `runs.recorded_end(cv, run)`: what a run's newest recorded end act holds of what it did and
/// used, by `ACTS_CAUSED_BY` (`idx_operational_caused_by`). Erased end acts carry
/// `{"erased": ...}` and `because = NULL`, so none of [`RECORDED_KEYS`] match and erased content
/// never re-materialises.
pub fn recorded_end(scope: &mut dyn ReadScope, run: &str) -> Result<Option<Py>, OpError> {
    let mut kids = children(scope, run)?;
    // Python's `sorted(..., key=lambda a: a["at"], reverse=True)` is stable, so ties keep the
    // earlier `seq` from `ORDER BY seq`.
    kids.sort_by(|a, b| b.at.total_cmp(&a.at));
    let Some(end) = kids.into_iter().find(|a| {
        matches!(
            a.act.as_deref(),
            Some("result-returned" | "delivery-failed" | "result-recovered")
        )
    }) else {
        return Ok(None);
    };
    let detail = crate::asked::detail_of(&end)?;
    let d = crate::asked::or_dict(&detail)?;
    let mut fields: Vec<(String, Py)> = Vec::new();
    for key in RECORDED_KEYS {
        if let Some(value) = d.get(key) {
            fields.push((key.to_owned(), value.clone()));
        }
    }
    fields.push(("run".into(), Py::str(run)));
    fields.push(("end".into(), Py::str(&end.id)));
    fields.push(("act".into(), Py::opt_str(end.act.as_deref())));
    fields.push(("ended_at".into(), Py::Float(end.at)));
    fields.push((
        "stop_reason".into(),
        d.get("terminal").cloned().unwrap_or(Py::None),
    ));
    fields.push(("because".into(), Py::opt_str(end.because.as_deref())));
    let availability = RECORDED_KEYS
        .iter()
        .map(|key| {
            let present = d
                .get(key)
                .is_some_and(|value| !matches!(value, Py::None));
            ((*key).to_owned(), Py::Bool(present))
        })
        .collect();
    fields.push(("availability".into(), Py::Dict(availability)));
    Ok(Some(Py::Dict(fields)))
}

/// `ReadOp` wrapper for [`recorded_end`], so `GET /api/runs/<run>/feed` reads through the same
/// foreground pool and retry patience as every other read.
#[derive(Clone, Copy, Debug, Default)]
pub struct RecordedEnd;

impl ReadOp for RecordedEnd {
    type Args = String;
    type Row = PyRow;
    const NAME: &'static str = "recorded-end";
    const BUDGET: Budget = Budget { statements: 2 };
    // An erased end is still a recorded end in Python, but contributes none of its removed
    // detail fields. `recorded_end` only copies the fixed allow-list above, so the marker itself
    // cannot be returned and erased bytes cannot be reconstructed.
    const READS_ERASED: bool = true;

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let rows = match recorded_end(scope, &request.args)? {
            Some(row) => vec![PyRow(row)],
            None => Vec::new(),
        };
        Ok(ReadAnswer {
            rows,
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// `corpus.operational(execution=handle, act=(RUN_START, *RUN_ENDS))`, by
/// `idx_operational_execution`, with `seq` for `closed_starts`'s write-order comparison.
pub const ACTS_BY_EXECUTION: &str = concat!(
    "SELECT seq, ",
    act_columns!(),
    " FROM operational WHERE execution = ?1 \
     AND +act IN ('execution-started', 'result-returned', 'delivery-failed', 'result-recovered') \
     ORDER BY seq"
);

/// `corpus.operational(caused_by=sid, act=RUN_ENDS)`, by `idx_operational_caused_by`, in write
/// order so the first row is the earliest end (`end_of.setdefault`).
pub const ENDS_CAUSED_BY: &str = concat!(
    "SELECT seq, ",
    act_columns!(),
    " FROM operational WHERE caused_by = ?1 \
     AND +act IN ('result-returned', 'delivery-failed', 'result-recovered') \
     ORDER BY seq"
);

/// Arguments for [`FluidRuns`] (`GET /fluid/api/runs?ids=`).
#[derive(Clone)]
pub struct FluidRunsArgs {
    pub ids: Vec<String>,
    pub observed: Arc<crate::overlay::RunObservations>,
    pub now: f64,
    pub zone: Arc<dyn LocalTime + Send + Sync>,
}

/// `GET /fluid/api/runs?ids=` (`mentis.fluid.home.runs`): each run -- its `execution-started` act
/// -- as it now reads, in the order asked, using `closed_starts`, [`run_state`] and
/// [`crate::asked::asked_with_reading`].
#[derive(Clone, Copy, Debug, Default)]
pub struct FluidRuns;

impl ReadOp for FluidRuns {
    type Args = FluidRunsArgs;
    type Row = PyRow;
    const NAME: &'static str = "fluid-runs";
    const BUDGET: Budget = Budget {
        statements: u32::MAX,
    };
    // Python keeps an erased run's structural row. Erased details are an object with none of the
    // projected keys, and every optional relation is presented only from the remaining indexes.
    const READS_ERASED: bool = true;

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let args = &request.args;
        let mut acts: std::collections::HashMap<String, Act> = std::collections::HashMap::new();
        for id in &args.ids {
            if !acts.contains_key(id)
                && let Some(act) = act_by_id(scope, id)?
            {
                acts.insert(id.clone(), act);
            }
        }
        let starts: Vec<&Act> = args
            .ids
            .iter()
            .filter_map(|id| acts.get(id))
            .filter(|a| a.is("execution-started"))
            .collect();

        let mut handles: Vec<&str> = starts
            .iter()
            .filter_map(|s| s.execution.as_deref().filter(|x| !x.is_empty()))
            .collect();
        handles.sort_unstable();
        handles.dedup();

        let mut around: Vec<(i64, Act)> = Vec::new();
        for handle in handles {
            scope.query(ACTS_BY_EXECUTION, &[Param::Text(handle)], &mut |row| {
                let seq = match row.value(0)? {
                    mentis_record::Value::Integer(n) => n,
                    _ => -1,
                };
                around.push((seq, Act::read(row, 1)?));
                Ok(Flow::Continue)
            })?;
        }

        // `closed_starts(around, key)`: write-order seq from `operational.seq`.
        let mut start_map: std::collections::HashMap<&str, (i64, &str)> =
            std::collections::HashMap::new();
        for (seq, a) in &around {
            if a.is("execution-started")
                && let Some(exec) = a.execution.as_deref().filter(|x| !x.is_empty())
            {
                start_map.insert(a.id.as_str(), (*seq, exec));
            }
        }
        let mut latest: std::collections::HashMap<&str, i64> = std::collections::HashMap::new();
        let mut named: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for (seq, e) in &around {
            if !matches!(
                e.act.as_deref(),
                Some("result-returned" | "delivery-failed" | "result-recovered")
            ) {
                continue;
            }
            let Some(exec) = e.execution.as_deref().filter(|x| !x.is_empty()) else {
                continue;
            };
            let own = e
                .caused_by
                .as_deref()
                .and_then(|c| start_map.get(c).copied());
            let mark = own.map_or(*seq, |(s_seq, _)| s_seq);
            latest
                .entry(exec)
                .and_modify(|cur| {
                    if *cur < mark {
                        *cur = mark;
                    }
                })
                .or_insert(mark);
            if let (Some(caused_by), Some((_, own_exec))) = (e.caused_by.as_deref(), own)
                && own_exec == exec
            {
                named.insert(caused_by);
            }
        }
        let closed: std::collections::HashSet<String> = start_map
            .iter()
            .filter_map(|(&id, &(s_seq, exec))| {
                let &max_mark = latest.get(exec)?;
                (named.contains(id) || s_seq < max_mark).then(|| id.to_owned())
            })
            .collect();

        // Earliest end per start (`ORDER BY seq`, keeping the first).
        let mut end_of: std::collections::HashMap<String, Act> = std::collections::HashMap::new();
        for s in &starts {
            if end_of.contains_key(&s.id) {
                continue;
            }
            let mut found = None;
            scope.query(ENDS_CAUSED_BY, &[Param::Text(&s.id)], &mut |row| {
                found = Some(Act::read(row, 1)?);
                Ok(Flow::Stop)
            })?;
            if let Some(end) = found {
                end_of.insert(s.id.clone(), end);
            }
        }

        let actor_ids: Vec<&str> = starts
            .iter()
            .filter_map(|s| s.actor.as_deref().filter(|a| !a.is_empty()))
            .collect();
        let names = crate::window::reads::names_of(scope, &actor_ids)?;
        let mut kids = crate::consent::Kids::default();
        let mut out: Vec<Py> = Vec::with_capacity(args.ids.len());

        for id in &args.ids {
            let Some(s) = acts.get(id) else {
                out.push(dict([
                    ("id", Py::str(id)),
                    ("error", Py::str("the record holds no such act")),
                ]));
                continue;
            };
            if !s.is("execution-started") {
                out.push(dict([
                    ("id", Py::str(id)),
                    ("error", Py::str("not a run")),
                ]));
                continue;
            }
            let end = end_of.get(id);
            let rs = if end.is_none() && closed.contains(id) {
                dict([
                    ("state", Py::str("superseded")),
                    ("source", Py::str("recorded")),
                    (
                        "words",
                        Py::str(
                            "no end recorded; a later run on the same handle ended, so it is not \
                             open",
                        ),
                    ),
                ])
            } else {
                let start_py = act_py(s)?;
                let end_py = end.map(act_py).transpose()?;
                let obs_py = if end.is_some() {
                    None
                } else {
                    args.observed
                        .get(id)
                        .map(observation)
                        .transpose()?
                };
                run_state(
                    &start_py,
                    end_py.as_ref(),
                    obs_py.as_ref(),
                    args.now,
                    args.zone.as_ref(),
                )
            };
            let detail = crate::asked::detail_of(s)?;
            let d = crate::asked::or_dict(&detail)?;
            let model = {
                let req = get(d, "requested_model");
                let sel = get(d, "selected_model");
                let rsm = get(&rs, "model");
                if req.truthy() {
                    req.clone()
                } else if sel.truthy() {
                    sel.clone()
                } else {
                    rsm.clone()
                }
            };
            let actor = s.actor.as_deref();
            let participant_name = actor.map_or(Py::None, |a| {
                Py::str(names.get(a).map_or(a, String::as_str))
            });
            let mut row = dict([
                ("id", Py::str(id)),
                ("runtime", Py::opt_str(s.runtime.as_deref())),
                ("model", model),
                ("participant", Py::opt_str(actor)),
                ("participant_name", participant_name),
                ("conversation", Py::opt_str(s.conversation.as_deref())),
                ("post", Py::opt_str(s.turn.as_deref())),
                ("expectation", Py::opt_str(s.caused_by.as_deref())),
                ("state", get(&rs, "state").clone()),
                ("words", get(&rs, "words").clone()),
                ("source", get(&rs, "source").clone()),
                ("started_at", Py::Float(s.at)),
                ("ended_at", end.map_or(Py::None, |e| Py::Float(e.at))),
                ("held_here", Py::Bool(get(&rs, "held_here").truthy())),
                ("activity", get(&rs, "activity").clone()),
                ("stopping", Py::Bool(get(&rs, "stopping").truthy())),
            ]);
            if let Py::Dict(asked) = crate::asked::asked_with_reading(scope, &mut kids, s)? {
                for (key, value) in asked {
                    row.set(&key, value);
                }
            }
            out.push(row);
        }

        let answer = dict([
            ("runs", Py::List(out)),
            ("limit", Py::int(64)),
            ("runtime_why_not", Py::None),
        ]);
        Ok(ReadAnswer {
            rows: vec![PyRow(answer)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_are_the_calendars() {
        assert_eq!(
            civil_of(0, 0),
            Civil {
                year: 1970,
                month: 1,
                day: 1,
                hour: 0,
                minute: 0,
                second: 0
            }
        );
        // 2026-11-28 13:45:07 UTC
        assert_eq!(
            civil_of(1_795_873_507, 0),
            Civil {
                year: 2026,
                month: 11,
                day: 28,
                hour: 13,
                minute: 45,
                second: 7
            }
        );
        assert_eq!(civil_of(951_782_400, 0).day, 29, "2000-02-29");
        assert_eq!(civil_of(-1, 0).year, 1969);
    }

    #[test]
    fn the_clock_says_the_date_only_when_it_is_not_today() {
        let now = 1_795_873_507.5;
        assert_eq!(clock(&Py::Float(now - 60.0), now, &Utc), "13:44:07");
        assert_eq!(
            clock(&Py::Float(now - 86_400.0), now, &Utc),
            "2026-11-27 13:45:07"
        );
        assert_eq!(clock(&Py::None, now, &Utc), "?");
    }

    #[test]
    fn short_joins_whitespace_and_cuts_with_an_ellipsis() {
        assert_eq!(short("  a\n b\x1c c ", 160), "a b c");
        assert_eq!(short(&"x".repeat(170), 160).chars().count(), 160);
        assert!(short(&"x".repeat(170), 160).ends_with('…'));
    }
}
