//! A timer in a post, read: `mentis.conversation.timers` as far as it reads -- each person's marks
//! on a ```timer``` block, the runs they make, the time box and the check-in, "today" from the
//! viewer's local midnight, the `about=` references, and time spent on one thing.
//!
//! **Nothing is stored but the marks.** Everything here is computed from them at the moment asked,
//! as Python computes it. The writer (`mentis-server`'s `fills`) reads through the same functions
//! inside its transaction.
//!
//! **Time zones** are the IANA database: the host's where it has one, else the copy built in
//! (Windows has none). The block's own reading is the UI's ([`Checker`]).

use std::collections::HashSet;

use mentis_record::{Flow, ReadScope};

use crate::fill::{self, CONTRIBUTION, Checker, Got, Member, Stop, TIMER_MARK, refused, unowned};
use crate::pyjson::{self, Py, dict};
use crate::window::reads;

pub const ACTIONS: [&str; 5] = ["start", "stop", "continue", "box-end", "break-end"];
/// How long a run goes before the timer asks whether it is still going (T6).
pub const CHECK_IN_S: f64 = 2.0 * 3600.0;
/// How long after the check-in an answer still counts as in time (R3).
pub const CHECKIN_GRACE: f64 = 15.0 * 60.0;
/// What a forgotten run says it was counted to.
pub const FORGOTTEN_SAYS: &str = "forgotten, counted to the 2h check-in";
const MAX_OFFSET: i64 = 14 * 60;
const LONGEST_DAY_S: f64 = 26.0 * 3600.0;
/// The most time boxes one run is counted through.
const MOST_BOXES: u64 = 2_000_000;

/// Every response set in the record, for time spent (`entries_of_kind`).
const EVERY_SET: &str = "SELECT id,body FROM entry WHERE def_name = 'response-set' \
     AND +family = 'entry' ORDER BY seq";

pub const STATEMENTS: [&str; 1] = [EVERY_SET];

// -- time ----------------------------------------------------------------------------------------

/// `iso(t)`: seconds since the epoch as ISO-8601 UTC, to the second.
pub fn iso(t: f64) -> Got<String> {
    // `int(t)` truncates toward zero.
    let seconds = t.trunc();
    if !seconds.is_finite() || !(-62_135_596_800.0..=253_402_300_799.0).contains(&seconds) {
        return unowned("a time Python can't write");
    }
    let civil = crate::working::civil_of(seconds as i64, 0);
    if civil.year < 1000 {
        return unowned("a year strftime spells its own way");
    }
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        civil.year, civil.month, civil.day, civil.hour, civil.minute, civil.second
    ))
}

/// Days from 1970-01-01 of a civil date (proleptic Gregorian).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn month_days(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        _ => 28,
    }
}

fn digits(b: &[u8]) -> Option<i64> {
    if b.is_empty() || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    b.iter()
        .try_fold(0i64, |n, d| n.checked_mul(10)?.checked_add(i64::from(d - b'0')))
}

/// `_parse_hh_mm_ss_ff`: [hours, minutes, seconds, microseconds].
fn clock(text: &[u8]) -> Option<[i64; 4]> {
    let mut out = [0i64; 4];
    let mut pos = 0;
    let mut separated = false;
    for (comp, slot) in out.iter_mut().enumerate().take(3) {
        *slot = digits(text.get(pos..pos + 2)?)?;
        pos += 2;
        let next = text.get(pos).copied();
        if comp == 0 {
            separated = next == Some(b':');
        }
        if next.is_none() || comp >= 2 {
            break;
        }
        if separated && next != Some(b':') {
            return None;
        }
        pos += usize::from(separated);
    }
    if pos < text.len() {
        if !matches!(text[pos], b'.' | b',') {
            return None;
        }
        pos += 1;
        let rest = &text[pos..];
        if rest.is_empty() || !rest.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let take = rest.len().min(6);
        out[3] = digits(&rest[..take])? * 10i64.pow(6 - take as u32);
    }
    Some(out)
}

/// What `datetime.fromisoformat` made of a text.
enum Iso {
    /// Seconds since the epoch.
    At(f64),
    /// A time with no offset.
    Naive,
    /// Not an ISO-8601 time.
    Not,
}

/// `datetime.fromisoformat(s)` of an ASCII calendar date and time, then `.timestamp()`. `None` for
/// a shape this doesn't read (an ISO week date).
fn from_isoformat(s: &str) -> Option<Iso> {
    let b = s.as_bytes();
    if b.len() < 7 {
        return Some(Iso::Not);
    }
    // `_find_isoformat_datetime_separator`, calendar dates only.
    if b[4] == b'W' || (b[4] == b'-' && b.get(5) == Some(&b'W')) {
        return None;
    }
    let separated = b[4] == b'-';
    let split = if separated { 10 } else { 8 };
    if b.len() < split {
        return Some(Iso::Not);
    }
    let date = &b[..split];
    let parsed = (|| {
        let year = digits(&date[..4])?;
        let pos = 4 + usize::from(separated);
        let month = digits(date.get(pos..pos + 2)?)?;
        let mut pos = pos + 2;
        if (date.get(pos) == Some(&b'-')) != separated {
            return None;
        }
        pos += usize::from(separated);
        let day = digits(date.get(pos..pos + 2)?)?;
        (pos + 2 == date.len()).then_some((year, month, day))
    })();
    let Some((year, month, day)) = parsed else {
        return Some(Iso::Not);
    };
    if year < 1 || !(1..=12).contains(&month) || day < 1 || day > month_days(year, month) {
        return Some(Iso::Not);
    }
    let time = if b.len() > split + 1 {
        &b[split + 1..]
    } else {
        &b[0..0]
    };
    let mut clocked = [0i64; 4];
    let mut offset: Option<f64> = None;
    if !time.is_empty() {
        if time.len() < 2 {
            return Some(Iso::Not);
        }
        let at = |c: u8| time.iter().position(|x| *x == c);
        let zone = at(b'-').or_else(|| at(b'+')).or_else(|| at(b'Z'));
        let clock_text = zone.map_or(time, |i| &time[..i]);
        let Some(got) = clock(clock_text) else {
            return Some(Iso::Not);
        };
        clocked = got;
        if let Some(i) = zone {
            if time[i] == b'Z' {
                if i + 1 != time.len() {
                    return Some(Iso::Not);
                }
                offset = Some(0.0);
            } else {
                let text = &time[i + 1..];
                if matches!(text.len(), 0 | 1 | 3) {
                    return Some(Iso::Not);
                }
                let Some([h, m, sec, us]) = clock(text) else {
                    return Some(Iso::Not);
                };
                let total = (h * 3600 + m * 60 + sec) as f64 + us as f64 / 1e6;
                if total >= 86_400.0 {
                    return Some(Iso::Not);
                }
                let sign = if time[i] == b'-' { -1.0 } else { 1.0 };
                offset = Some(sign * total);
            }
        }
    }
    let [h, m, sec, us] = clocked;
    if h > 23 || m > 59 || sec > 59 {
        return Some(Iso::Not);
    }
    let Some(offset) = offset else {
        return Some(Iso::Naive);
    };
    // `timedelta.total_seconds()` of (the time - the epoch): whole microseconds over a million.
    let micros = (days_from_civil(year, month, day) * 86_400 + h * 3600 + m * 60 + sec) as i128
        * 1_000_000
        + i128::from(us)
        - (offset * 1e6).round() as i128;
    Some(Iso::At(micros as f64 / 1e6))
}

/// `epoch(text)`: an ISO-8601 time with its offset (or Z) as seconds; refused otherwise.
pub fn epoch(text: &Py) -> Got<f64> {
    let given = match text {
        Py::Str(s) if !crate::python::strip(s).is_empty() => s,
        _ => {
            return refused([
                (
                    "error",
                    Py::str("a time is ISO-8601 with its offset, e.g. 2026-10-25T14:30:00Z"),
                ),
                ("at", text.clone()),
            ]);
        }
    };
    let mut s = crate::python::strip(given).to_owned();
    if s.ends_with(['Z', 'z']) {
        s.pop();
        s.push_str("+00:00");
    }
    if !s.is_ascii() {
        return unowned("a time written outside ASCII");
    }
    match from_isoformat(&s) {
        Some(Iso::At(at)) => Ok(at),
        Some(Iso::Naive) => refused([
            (
                "error",
                Py::str(
                    "a time needs its offset from UTC (Z, or +01:00 ...), or it could be any of \
                     24 hours",
                ),
            ),
            ("at", text.clone()),
        ]),
        Some(Iso::Not) => refused([
            (
                "error",
                Py::str("that is not an ISO-8601 time, e.g. 2026-10-25T14:30:00Z"),
            ),
            ("at", text.clone()),
        ]),
        None => unowned("an ISO week date"),
    }
}

/// The viewer's say of their own day: `day_start`'s arguments.
#[derive(Clone, Debug)]
pub struct Zone {
    pub tz: Py,
    pub midnight: Py,
    pub utc_offset: Py,
}

impl Default for Zone {
    /// No say at all: `day_start(tz=None, midnight=None, utc_offset=None)`.
    fn default() -> Self {
        Zone { tz: Py::None, midnight: Py::None, utc_offset: Py::None }
    }
}

/// `_offset(utc_offset)`.
fn offset_of(utc_offset: &Py) -> Got<i64> {
    let bad = || {
        refused([
            (
                "error",
                Py::str(
                    "utc_offset is the viewer's offset from UTC in whole minutes east (-840 to 840)",
                ),
            ),
            ("utc_offset", utc_offset.clone()),
        ])
    };
    match utc_offset {
        Py::None => Ok(0),
        Py::Int(n) => match n.parse::<i64>() {
            Ok(n) if n.abs() <= MAX_OFFSET => Ok(n),
            _ => bad(),
        },
        _ => bad(),
    }
}

/// `zone_midnight(now, ZoneInfo(tz))`, or `None` where the zone can't be read.
fn zone_midnight(now: f64, tz: &Py) -> Option<f64> {
    let Py::Str(given) = tz else { return None };
    let name = crate::python::strip(given);
    if name.is_empty() || given.chars().count() > 64 {
        return None;
    }
    let zone = jiff::tz::db().get(name).ok()?;
    // A file lookup is exact; the database here would also take another spelling of the name.
    if zone.iana_name() != Some(name) {
        return None;
    }
    let at = jiff::Timestamp::from_second(now.floor() as i64).ok()?;
    let date = at.to_zoned(zone.clone()).date();
    // `Compatible`, as `fold=0`: a skipped midnight is the moment the clocks jumped, a repeated one
    // the earlier.
    let midnight = date.at(0, 0, 0, 0).to_zoned(zone).ok()?;
    Some(midnight.timestamp().as_second() as f64)
}

/// `day_start(now, tz=, midnight=, utc_offset=)`: the viewer's local midnight, and how it was found.
pub fn day_start(now: f64, zone: &Zone) -> Got<(f64, Vec<(&'static str, Py)>)> {
    if let Some(at) = zone_midnight(now, &zone.tz) {
        return Ok((
            at,
            vec![("today_by", Py::str("zone")), ("zone", zone.tz.clone())],
        ));
    }
    let said = zone.tz.truthy().then(|| ("zone_not_read", zone.tz.clone()));
    let how = |by: &str| {
        let mut out = vec![("today_by", Py::str(by))];
        out.extend(said.clone());
        out
    };
    if zone.midnight != Py::None && zone.midnight != Py::str("") {
        let m = epoch(&zone.midnight)?;
        if !(now - LONGEST_DAY_S < m && m <= now) {
            return refused([
                (
                    "error",
                    Py::str(
                        "midnight is the viewer's own local midnight today: at most 26 hours \
                         before now, and not after it",
                    ),
                ),
                ("midnight", zone.midnight.clone()),
                ("now", Py::Str(iso(now)?)),
            ]);
        }
        return Ok((m, how("midnight")));
    }
    let off = offset_of(&zone.utc_offset)? as f64 * 60.0;
    let local = now + off;
    Ok(((local / 86_400.0).floor() * 86_400.0 - off, how("offset")))
}

// -- the block and its ledger ---------------------------------------------------------------------

/// `ledger(cv, root, block, holder, part)`: the holder's own set on this timer, if they have one.
pub fn ledger(
    scope: &mut dyn ReadScope,
    root: &str,
    block: &str,
    holder: &str,
    part: &Py,
) -> Got<Option<String>> {
    for s in fill::sets_on(scope, root)? {
        let b = &s.body;
        if fill::same_value(b.get("part").unwrap_or(&Py::None), part)
            && b.get("block").and_then(Py::as_str) == Some(block)
            && b.get("mode").and_then(Py::as_str) == Some("each")
            && b.get("holder").and_then(Py::as_str) == Some(holder)
            && !b.get("started_from").is_some_and(Py::truthy)
        {
            return Ok(Some(s.id));
        }
    }
    Ok(None)
}

/// `marks_in(cv, sid)`.
pub fn marks_in(scope: &mut dyn ReadScope, sid: &str) -> Got<Vec<Member>> {
    fill::members(scope, sid, TIMER_MARK)
}

fn action(m: &Member) -> Got<&str> {
    match m.body.get("action") {
        Some(Py::Str(a)) => Ok(a),
        _ => unowned("a mark with no action"),
    }
}

fn run_of(m: &Member) -> Got<Option<&str>> {
    match m.body.get("run") {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(r)) => Ok(Some(r)),
        _ => unowned("a mark naming its run by something odd"),
    }
}

/// `_at(m)`.
fn at_of(m: &Member) -> Got<f64> {
    let Some(at) = m.body.get("at") else {
        return unowned("a mark with no time");
    };
    epoch(at)
}

/// `_heads(marks)`: the marks nothing replaces.
pub fn mark_heads(marks: &[Member]) -> Got<Vec<&Member>> {
    let mut replaced = HashSet::new();
    for m in marks {
        replaced.extend(m.replaced()?);
    }
    Ok(marks.iter().filter(|m| !replaced.contains(&m.id)).collect())
}

/// `_order(marks)`: by `at`, ties kept in the order written.
fn order(marks: Vec<&Member>) -> Got<Vec<(f64, &Member)>> {
    let mut out = marks
        .into_iter()
        .map(|m| Ok((at_of(m)?, m)))
        .collect::<Got<Vec<_>>>()?;
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(out)
}

/// `_check_in_of(start, conts)`.
fn check_in_of(start: f64, mut continued: Vec<f64>) -> f64 {
    let mut due = start + CHECK_IN_S;
    continued.sort_by(f64::total_cmp);
    for c in continued {
        if c > due + CHECKIN_GRACE {
            break;
        }
        due = due.max(c + CHECK_IN_S);
    }
    due
}

/// How a run stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Stopped,
    Running,
    Forgotten,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Stopped => "stopped",
            State::Running => "running",
            State::Forgotten => "forgotten",
        }
    }
}

/// One run the head marks make.
#[derive(Clone, Debug)]
pub struct Run {
    /// Its start mark.
    pub run: String,
    /// The start mark's `at`, as written.
    pub start_text: Py,
    pub by: Option<String>,
    pub also_started: Vec<String>,
    pub stops: Vec<String>,
    pub corrected: bool,
    pub continued: usize,
    pub state: State,
    pub start: f64,
    pub check_in: f64,
    pub end: f64,
}

impl Run {
    pub fn seconds(&self) -> i64 {
        (self.end - self.start).max(0.0) as i64
    }

    /// `_public(run)`.
    fn public(&self) -> Got<Py> {
        let ids = |xs: &[String]| Py::List(xs.iter().map(Py::str).collect());
        let mut out = dict([
            ("run", Py::str(&self.run)),
            ("start", self.start_text.clone()),
            ("by", Py::opt_str(self.by.as_deref())),
            ("also_started", ids(&self.also_started)),
            ("stops", ids(&self.stops)),
            ("corrected", Py::Bool(self.corrected)),
            (
                "conflict",
                if self.stops.len() > 1 {
                    ids(&self.stops)
                } else {
                    Py::None
                },
            ),
            ("continued", Py::int(self.continued)),
            ("state", Py::str(self.state.word())),
        ]);
        match self.state {
            State::Stopped => {
                out.set("end", Py::Str(iso(self.end)?));
                out.set("counted_to", Py::Str(iso(self.end)?));
            }
            State::Running => {
                out.set("end", Py::None);
                out.set("counted_to", Py::Str(iso(self.end)?));
                out.set("check_in_at", Py::Str(iso(self.check_in)?));
            }
            State::Forgotten => {
                out.set("end", Py::None);
                out.set("counted_to", Py::Str(iso(self.check_in)?));
                out.set("check_in_at", Py::Str(iso(self.check_in)?));
                out.set("says", Py::str(FORGOTTEN_SAYS));
            }
        }
        out.set("seconds", Py::int(self.seconds()));
        Ok(out)
    }
}

/// `runs_of(marks, now)`: every run, oldest first, and what the marks say is wrong. Paired by the
/// run a mark names, never by position (R4).
pub fn runs_of(marks: &[Member], now: f64) -> Got<(Vec<Run>, Vec<Py>)> {
    let heads = mark_heads(marks)?;
    let mut problems = Vec::new();
    for m in marks {
        let said = match m.body.get("problems") {
            None => continue,
            Some(p) if !p.truthy() => continue,
            Some(Py::List(items)) => items,
            Some(_) => return unowned("a mark's problems that aren't a list"),
        };
        for p in said {
            problems.push(dict([
                ("mark", Py::str(&m.id)),
                ("action", m.get("action")),
                ("at", m.get("at")),
                ("problem", p.clone()),
            ]));
        }
    }
    let mut starting = Vec::new();
    for m in &heads {
        if action(m)? == "start" {
            starting.push(*m);
        }
    }
    let starts = order(starting)?;
    let mut again = Vec::new();
    let mut runs: Vec<Run> = Vec::new();
    for (start, s) in &starts {
        if run_of(s)?.is_some_and(|r| r != s.id) {
            again.push(*s);
            continue;
        }
        let mut stopping = Vec::new();
        let mut continued = Vec::new();
        for m in &heads {
            if action(m)? == "start" || run_of(m)? != Some(s.id.as_str()) {
                continue;
            }
            match action(m)? {
                "stop" => stopping.push(*m),
                "continue" => continued.push(*m),
                _ => {}
            }
        }
        let stops = order(stopping)?;
        let continued = continued
            .into_iter()
            .map(at_of)
            .collect::<Got<Vec<_>>>()?;
        let count = continued.len();
        let check_in = check_in_of(*start, continued);
        let (state, end) = match stops.first() {
            Some((at, _)) => (State::Stopped, *at),
            None if now < check_in + CHECKIN_GRACE => (State::Running, now),
            None => (State::Forgotten, check_in),
        };
        let mut corrected = false;
        for (_, m) in &stops {
            corrected |= !m.replaced()?.is_empty();
        }
        runs.push(Run {
            run: s.id.clone(),
            start_text: s.get("at"),
            by: s.by.clone(),
            also_started: Vec::new(),
            stops: stops.iter().map(|(_, m)| m.id.clone()).collect(),
            corrected,
            continued: count,
            state,
            start: *start,
            check_in,
            end,
        });
    }
    for s in again {
        let into = run_of(s)?;
        if let Some(r) = runs.iter_mut().find(|r| Some(r.run.as_str()) == into) {
            r.also_started.push(s.id.clone());
        }
    }
    Ok((runs, problems))
}

fn overlap(a0: f64, a1: f64, b0: f64, b1: f64) -> f64 {
    (a1.min(b1) - a0.max(b0)).max(0.0)
}

/// A box or a break, in seconds, as the block says it.
fn span(v: &Py) -> Got<Option<f64>> {
    match v {
        v if !v.truthy() => Ok(None),
        Py::Int(n) => match n.parse::<i64>() {
            Ok(n) if n > 0 => Ok(Some(n as f64)),
            _ => unowned("a time box that isn't a span"),
        },
        Py::Float(x) if x.is_finite() && *x > 0.0 => Ok(Some(*x)),
        _ => unowned("a time box that isn't a span"),
    }
}

/// `_boxes(run, box, brk, since, now)`.
fn boxes(run: &Run, boxed: Option<f64>, brk: Option<f64>, since: f64, now: f64) -> Got<u64> {
    let Some(boxed) = boxed else { return Ok(0) };
    let cycle = boxed + brk.unwrap_or(0.0);
    let mut n = 0;
    for k in 0..MOST_BOXES {
        let end = run.start + k as f64 * cycle + boxed;
        if end > run.end || end > now {
            return Ok(n);
        }
        if end >= since {
            n += 1;
        }
    }
    unowned("a run of more time boxes than this counts")
}

// -- about= (R6) -----------------------------------------------------------------------------------

/// `_about_one(corpus, ref)`: one `about=` reference as the record holds it.
pub fn about_one(scope: &mut dyn ReadScope, r: &str) -> Got<Py> {
    let e = fill::entry(scope, r)?;
    let kind = e.as_ref().and_then(|e| e.def_name.clone());
    let shown = match kind.as_deref() {
        Some("topic") => Some("Topic"),
        Some("conversation") => Some("Conversation"),
        Some(CONTRIBUTION) => Some("post"),
        _ => None,
    };
    let (Some(e), Some(shown)) = (e.as_ref(), shown) else {
        let why = match (&e, &kind) {
            (None, _) => "Mentis holds no entry with that id".to_owned(),
            (Some(_), Some(kind)) => format!("it is a {kind}, not a Topic, Conversation or post"),
            (Some(_), None) => "it is a None, not a Topic, Conversation or post".to_owned(),
        };
        return Ok(dict([
            ("ref", Py::str(r)),
            ("resolved", Py::Bool(false)),
            ("kind", Py::None),
            ("label", Py::None),
            ("why", Py::Str(why)),
        ]));
    };
    let label = ["name", "title", "alias"]
        .iter()
        .filter_map(|k| e.body.get(k))
        .find(|v| v.truthy());
    let root = if shown == "post" {
        fill::post_root(scope, r)?
    } else {
        r.to_owned()
    };
    Ok(dict([
        ("ref", Py::str(r)),
        ("resolved", Py::Bool(true)),
        ("kind", Py::str(shown)),
        ("entry", Py::Str(root)),
        (
            "label",
            match label {
                Some(Py::Str(s)) => Py::str(s),
                _ => Py::None,
            },
        ),
    ]))
}

fn about_refs(info: &Py) -> Got<Vec<String>> {
    let listed = match info.get("about") {
        None => return Ok(Vec::new()),
        Some(v) if !v.truthy() => return Ok(Vec::new()),
        Some(Py::List(items)) => items,
        Some(_) => return unowned("a timer's about= that isn't a list"),
    };
    listed
        .iter()
        .map(|x| match x {
            Py::Str(s) => Ok(s.clone()),
            _ => unowned("an about= reference that isn't a word"),
        })
        .collect()
}

/// `_same(corpus, a, b)`.
fn same(scope: &mut dyn ReadScope, a: &str, b: &str) -> Got<bool> {
    if a == b {
        return Ok(true);
    }
    Ok(fill::post_root(scope, a)? == fill::post_root(scope, b)?)
}

// -- reading ---------------------------------------------------------------------------------------

/// The timer asked about: one person's reading of one block.
#[derive(Clone, Debug)]
pub struct Asked<'a> {
    pub post: &'a str,
    pub block: &'a str,
    pub holder: &'a str,
    pub part: &'a Py,
}

/// What a timer reading found, beside the answer, for the sums over timers.
struct Reading {
    view: Py,
    root: String,
    title: Py,
    today: i64,
    total: i64,
    state: State,
    deleted: bool,
}

/// `timer_state(cv, post, block, holder=, part=, now=, ...)`.
pub fn timer_state(
    scope: &mut dyn ReadScope,
    checker: Checker<'_>,
    asked: &Asked<'_>,
    now: f64,
    zone: &Zone,
) -> Got<Py> {
    Ok(read(scope, checker, asked, now, zone)?.view)
}

fn read(
    scope: &mut dyn ReadScope,
    checker: Checker<'_>,
    asked: &Asked<'_>,
    now: f64,
    zone: &Zone,
) -> Got<Reading> {
    let root = fill::post_root(scope, asked.post)?;
    let Some(post) = fill::entry(scope, &root)? else {
        return unowned("a timer in a post the record doesn't hold");
    };
    if !post.is_kind(CONTRIBUTION) {
        return unowned("a timer in something that isn't a Turn");
    }
    let gone = fill::deletion_of(scope, &root)?;
    let sid = ledger(scope, &root, asked.block, asked.holder, asked.part)?;
    let (check, _) = fill::block_check(
        scope,
        checker,
        &root,
        asked.part,
        asked.block,
        Py::Dict(Vec::new()),
    )?;
    if !check.get("found").is_some_and(Py::truthy) {
        return refused([
            (
                "error",
                Py::Str(format!("no block in this post says name={}", asked.block)),
            ),
            ("block", Py::str(asked.block)),
        ]);
    }
    let info = match check.get("timer") {
        None => Py::Dict(Vec::new()),
        Some(t) if !t.truthy() => Py::Dict(Vec::new()),
        Some(t @ Py::Dict(_)) => t.clone(),
        Some(_) => return unowned("a timer reading that isn't an object"),
    };
    let of = |key: &str| info.get(key).cloned().unwrap_or(Py::None);
    let marks = match &sid {
        Some(sid) => marks_in(scope, sid)?,
        None => Vec::new(),
    };
    let (runs, problems) = runs_of(&marks, now)?;
    let (midnight, how) = day_start(now, zone)?;
    let (boxed, brk) = (of("box"), of("break"));
    let (box_s, break_s) = (span(&boxed)?, span(&brk)?);
    let current = runs.last().filter(|r| r.state != State::Stopped);
    let names = fill::Names::of(scope, [Some(asked.holder)])?;
    let utc_offset = match &zone.utc_offset {
        v @ (Py::Int(_) | Py::Bool(_)) => v.clone(),
        _ => Py::int(0),
    };
    let mut about = Vec::new();
    for r in about_refs(&info)? {
        about.push(about_one(scope, &r)?);
    }
    let mut out = dict([
        ("post", Py::str(&root)),
        ("block", Py::str(asked.block)),
        ("part", asked.part.clone()),
        ("holder", Py::str(asked.holder)),
        (
            "holder_alias",
            if asked.holder.is_empty() {
                Py::None
            } else {
                names.alias(Some(asked.holder))
            },
        ),
        ("set", Py::opt_str(sid.as_deref())),
        ("now", Py::Str(iso(now)?)),
        ("utc_offset", utc_offset),
        ("today_from", Py::Str(iso(midnight)?)),
    ]);
    for (key, value) in how {
        out.set(key, value);
    }
    let mut today = 0.0;
    let mut total: i64 = 0;
    let mut finished = 0;
    for r in &runs {
        today += overlap(r.start, r.end, midnight, now);
        total += r.seconds();
        finished += boxes(r, box_s, break_s, midnight, now)?;
    }
    let state = current.map_or(State::Stopped, |r| r.state);
    out.set("title", of("title"));
    out.set(
        "reference",
        Py::Str(format!("{root}#{}", asked.block)),
    );
    out.set("about", Py::List(about));
    out.set("box_s", boxed.clone());
    out.set("break_s", brk.clone());
    out.set("checked", Py::Bool(true));
    out.set(
        "runs",
        Py::List(runs.iter().map(Run::public).collect::<Got<Vec<_>>>()?),
    );
    out.set("today_s", Py::int(today as i64));
    out.set("total_s", Py::int(total));
    out.set("boxes_today", Py::int(finished));
    out.set("state", Py::str(state.word()));
    out.set("running", Py::Bool(state == State::Running));
    out.set("problems", Py::List(problems));
    out.set(
        "conflicts",
        Py::List(
            runs.iter()
                .filter(|r| r.stops.len() > 1)
                .map(|r| Py::str(&r.run))
                .collect(),
        ),
    );
    out.set(
        "source_deleted",
        gone.as_ref().map_or(Py::None, fill::Deletion::view),
    );
    out.set("box", box_now(current, box_s, break_s, &boxed, &brk, now)?);
    out.set("check_in", check_in(current, now)?);
    Ok(Reading {
        view: out,
        root,
        title: of("title"),
        today: today as i64,
        total,
        state,
        deleted: gone.is_some(),
    })
}

/// `_box_now(run, box, brk, now)`.
fn box_now(
    run: Option<&Run>,
    box_s: Option<f64>,
    break_s: Option<f64>,
    boxed: &Py,
    brk: &Py,
    now: f64,
) -> Got<Py> {
    let (Some(boxed_s), Some(run)) = (box_s, run) else {
        return Ok(Py::None);
    };
    if run.state != State::Running {
        return Ok(Py::None);
    }
    let cycle = boxed_s + break_s.unwrap_or(0.0);
    let elapsed = (now - run.start).max(0.0);
    let pos = elapsed % cycle;
    let k = ((elapsed - pos) / cycle).round() as i64;
    let (phase, remaining, length) = if pos < boxed_s {
        ("box", boxed_s - pos, boxed)
    } else {
        ("break", cycle - pos, brk)
    };
    Ok(dict([
        ("phase", Py::str(phase)),
        ("number", Py::int(k + 1)),
        ("remaining_s", Py::int(remaining as i64)),
        ("length_s", length.clone()),
        ("ends_at", Py::Str(iso(now + remaining)?)),
    ]))
}

/// `_check_in(run, now)`.
fn check_in(run: Option<&Run>, now: f64) -> Got<Py> {
    let Some(run) = run else { return Ok(Py::None) };
    let due = run.check_in;
    let grace = Py::int(CHECKIN_GRACE as i64);
    if run.state == State::Running && now < due {
        return Ok(dict([
            ("due_at", Py::Str(iso(run.check_in)?)),
            ("in_s", Py::int((due - now) as i64)),
            ("asking", Py::Bool(false)),
            ("grace_s", grace),
        ]));
    }
    let mut ask = dict([
        ("due_at", Py::Str(iso(run.check_in)?)),
        ("asking", Py::Bool(true)),
        ("question", Py::str("Still going?")),
        ("grace_s", grace),
        ("grace_until", Py::Str(iso(due + CHECKIN_GRACE)?)),
        ("stopped_at_from", run.start_text.clone()),
        ("stopped_at_to", Py::Str(iso(now)?)),
    ]);
    let list = |xs: [&str; 3]| Py::List(xs.iter().map(|x| Py::str(*x)).collect());
    if run.state == State::Running {
        ask.set("forgotten", Py::Bool(false));
        ask.set("options", list(["continue", "stop", "stopped-at"]));
        ask.set(
            "labels",
            dict([
                ("continue", Py::str("Continue")),
                ("stop", Py::str("Stop now")),
                ("stopped-at", Py::str("I stopped at...")),
            ]),
        );
        return Ok(ask);
    }
    ask.set("forgotten", Py::Bool(true));
    ask.set("says", Py::str(FORGOTTEN_SAYS));
    ask.set("options", list(["stopped-at", "continue", "stop"]));
    ask.set("primary", Py::str("stopped-at"));
    ask.set(
        "labels",
        dict([
            ("stopped-at", Py::str("I stopped at...")),
            ("continue", Py::str("Start fresh")),
            ("stop", Py::str("Stop at the check-in")),
        ]),
    );
    Ok(ask)
}

/// `time_spent(cv, ref, holder, ...)`: one person's runs, summed across every timer whose current
/// post version names `ref` in `about=`.
pub fn time_spent(
    scope: &mut dyn ReadScope,
    checker: Checker<'_>,
    r: &str,
    holder: &str,
    now: f64,
    zone: &Zone,
) -> Got<Py> {
    let r = crate::python::strip(r);
    if r.is_empty() {
        return refused([(
            "error",
            Py::str("name what the time was spent on: a Topic, Conversation or post (ent-...)"),
        )]);
    }
    let (midnight, how) = day_start(now, zone)?;
    let mut bodies = Vec::new();
    scope.query(EVERY_SET, &[], &mut |row| {
        bodies.push(reads::text(row, 1)?);
        Ok(Flow::Continue)
    })?;
    let mut seen: Vec<(String, Py, String)> = Vec::new();
    let mut timers = Vec::new();
    let (mut total, mut today) = (0i64, 0i64);
    for body in bodies {
        let Some(b) = body.as_deref().and_then(pyjson::loads) else {
            return Err(Stop::Unowned("a response set Python has to read"));
        };
        if b.get("mode").and_then(Py::as_str) != Some("each")
            || b.get("type").and_then(Py::as_str) != Some("timer")
            || b.get("started_from").is_some_and(Py::truthy)
        {
            continue;
        }
        let part = b.get("part").cloned().unwrap_or_else(|| Py::int(0));
        let (post, block) = match (b.get("post"), b.get("block")) {
            (Some(p), _) if !p.truthy() => continue,
            (None, _) => continue,
            (Some(Py::Str(p)), Some(Py::Str(k))) => (p.clone(), k.clone()),
            _ => return unowned("a timer's set naming no block"),
        };
        if seen
            .iter()
            .any(|(p, n, k)| *p == post && fill::same_value(n, &part) && *k == block)
        {
            continue;
        }
        seen.push((post.clone(), part.clone(), block.clone()));
        let (check, version) = match fill::block_check(
            scope,
            checker,
            &post,
            &part,
            &block,
            Py::Dict(Vec::new()),
        ) {
            Ok(got) => got,
            Err(Stop::Refused(_)) => continue,
            Err(other) => return Err(other),
        };
        if !check.get("found").is_some_and(Py::truthy)
            || check.get("type").and_then(Py::as_str) != Some("timer")
        {
            continue;
        }
        let about = match check.get("timer") {
            Some(t @ Py::Dict(_)) => about_refs(t)?,
            _ => Vec::new(),
        };
        let mut named = false;
        for a in &about {
            if same(scope, r, a)? {
                named = true;
                break;
            }
        }
        if !named {
            continue;
        }
        let got = read(
            scope,
            checker,
            &Asked {
                post: &post,
                block: &block,
                holder,
                part: &part,
            },
            now,
            zone,
        )?;
        total += got.total;
        today += got.today;
        let conversation = fill::conversation_of(scope, &got.root)?;
        timers.push(dict([
            ("post", Py::str(&post)),
            ("version", Py::Str(version)),
            ("part", part.clone()),
            ("block", Py::str(&block)),
            ("title", got.title),
            ("conversation", Py::opt_str(conversation.as_deref())),
            ("reference", Py::Str(format!("{}#{block}", got.root))),
            ("total_s", Py::int(got.total)),
            ("today_s", Py::int(got.today)),
            ("running", Py::Bool(got.state == State::Running)),
            ("state", Py::str(got.state.word())),
            ("source_deleted", Py::Bool(got.deleted)),
        ]));
    }
    let names = fill::Names::of(scope, [Some(holder)])?;
    let mut out = dict([
        ("about", about_one(scope, r)?),
        ("holder", Py::str(holder)),
        ("holder_alias", names.alias(Some(holder))),
        ("now", Py::Str(iso(now)?)),
        ("today_from", Py::Str(iso(midnight)?)),
    ]);
    for (key, value) in how {
        out.set(key, value);
    }
    out.set("total_s", Py::int(total));
    out.set("today_s", Py::int(today));
    out.set("timers", Py::List(timers));
    Ok(out)
}
