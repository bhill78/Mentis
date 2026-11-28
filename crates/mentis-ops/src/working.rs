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
//! The full answer's rows also carry `_delegated` (`waiting_on`), which is not here yet: until it
//! is, the full form stays Python's, and nothing of it is answered in two ways.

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
