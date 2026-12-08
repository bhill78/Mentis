//! `GET /api/work` FOR THE OWNER, from the kept current work (`web/__init__.py`'s "THE WORK
//! OVERVIEW"): `work_overview.overview(..., kept=view)` -- every trunk once, grouped, or with
//! `active_since` today's ledger -- and then the owner's binding `result_destinations.overview`:
//! each item's result index paged (compact) and its Admissions described as held now.
//!
//! Answered here only when Python would answer from its own kept model with the same items: the
//! viewer is the owner, the model is current, every item in scope is worded here, and every query
//! value is one this reads exactly as Python does. A page that cites a record rather than a file
//! needs Fluid's inspect resolver, not native yet: such an answer is Python's.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use mentis_ops::current_work::Model;
use mentis_ops::current_work::items::Below;
use mentis_record::pyjson::{self, Py};
use sha2::{Digest, Sha256};

use crate::artifacts::{R, Rec, fwd};
use crate::work_items::project::GROUPS;

/// `wo.STAGES`.
pub(crate) const STAGES: [&str; 10] = [
    "blocked",
    "awaiting_owner",
    "building",
    "awaiting_review",
    "parked",
    "ready_to_deploy",
    "deployed",
    "ended",
    "not_started",
    "unknown",
];
/// `wo.LEFT_OUT`.
const LEFT_OUT: [&str; 4] = ["not_started", "inactive", "completed_earlier", "discovered_unassigned"];
const NO_VIEWER: &str = "nobody said who is looking and the record names no owner, so what \
     anybody owes cannot be said";
/// `wo.MOVING`.
const MOVING: [&str; 4] = ["running", "waiting-on-child", "waiting-on-decision", "continuing"];
const NOT_STARTED: [&str; 3] = ["owed", "unassigned", "resumed-no-run"];
const ENDS: [&str; 3] = ["result-returned", "delivery-failed", "result-recovered"];
const STARTED: &str = "execution-started";
const ASKED_UNDER_WORK: [&str; 2] = ["decision", "input"];

// -- times -----------------------------------------------------------------------------------------

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn digits(s: &str, n: usize) -> Option<i64> {
    (s.len() == n && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
}

/// `wo.parse_since(text)` for the ISO 8601 forms written here and by browsers
/// (`YYYY-MM-DD[THH:MM[:SS[.ffffff]]][Z|+HH:MM|-HH:MM]`): epoch seconds, as
/// `datetime.timestamp()` computes them. `Err(())` for anything else, which Python reads (and may
/// refuse) itself.
pub(crate) fn parse_since(text: &str) -> Result<f64, ()> {
    let t = text.trim_matches(|c: char| mentis_record::pyunicode::isspace(c)).replace('Z', "+00:00");
    let (date, rest) = match t.find(['T', ' ']) {
        Some(i) => (&t[..i], &t[i + 1..]),
        None => (t.as_str(), ""),
    };
    let mut d = date.split('-');
    let (Some(y), Some(mo), Some(da), None) = (d.next(), d.next(), d.next(), d.next()) else {
        return Err(());
    };
    let (y, mo, da) = (digits(y, 4).ok_or(())?, digits(mo, 2).ok_or(())?, digits(da, 2).ok_or(())?);
    let dim = [31, if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=12).contains(&mo) || da < 1 || da > dim[(mo - 1) as usize] || y < 1 {
        return Err(());
    }
    let (clock, offset) = match rest.find(['+', '-']) {
        Some(i) => (&rest[..i], Some(&rest[i..])),
        None => (rest, None),
    };
    if rest.is_empty() && offset.is_none() {
        // a date alone: midnight
    } else if clock.is_empty() {
        return Err(());
    }
    let (mut h, mut mi, mut s, mut micro) = (0i64, 0i64, 0i64, 0i64);
    if !clock.is_empty() {
        let (hms, frac) = match clock.split_once('.') {
            Some((a, b)) => (a, Some(b)),
            None => (clock, None),
        };
        let mut p = hms.split(':');
        h = digits(p.next().ok_or(())?, 2).ok_or(())?;
        mi = digits(p.next().ok_or(())?, 2).ok_or(())?;
        if let Some(sec) = p.next() {
            s = digits(sec, 2).ok_or(())?;
        } else if frac.is_some() {
            return Err(());
        }
        if p.next().is_some() || h > 23 || mi > 59 || s > 59 {
            return Err(());
        }
        if let Some(f) = frac {
            if !(f.len() == 3 || f.len() == 6) || !f.bytes().all(|b| b.is_ascii_digit()) {
                return Err(());
            }
            micro = format!("{f:0<6}").parse().map_err(|_| ())?;
        }
    }
    let off = match offset {
        None => 0,
        Some(o) => {
            let sign = if o.starts_with('-') { -1 } else { 1 };
            let (oh, om) = o[1..].split_once(':').ok_or(())?;
            let (oh, om) = (digits(oh, 2).ok_or(())?, digits(om, 2).ok_or(())?);
            if oh > 23 || om > 59 {
                return Err(());
            }
            sign * (oh * 3600 + om * 60)
        }
    };
    let secs = days_from_civil(y, mo, da) * 86400 + h * 3600 + mi * 60 + s - off;
    Ok((secs * 1_000_000 + micro) as f64 / 1e6)
}

/// `datetime.now(timezone.utc).isoformat()`.
fn now_iso() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let micro = now.subsec_micros();
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let clock = format!("{:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60);
    let frac = if micro == 0 { String::new() } else { format!(".{micro:06}") };
    format!("{y:04}-{m:02}-{d:02}T{clock}{frac}+00:00")
}

// -- the overview from the kept model --------------------------------------------------------------

/// What `/api/work` was asked.
pub(crate) struct Asked<'a> {
    pub viewer: Option<&'a str>,
    pub conversation: Option<&'a str>,
    pub completed_since: Option<f64>,
    pub active_since: Option<f64>,
    pub limit: Option<i64>,
    /// `(runtime or {}).get("why_not")`.
    pub runtime_why_not: Option<String>,
    /// The kept items are projected with what this process observes of runs. Where they aren't,
    /// an item with a run no end names is Python's (as at the agent door).
    pub observes: bool,
}

/// One kept state, as the ledger reads it: `(expected_of, expects, unassigned)` while unanswered.
type Open<'m> = HashMap<&'m str, (Option<&'m str>, Option<String>, bool)>;

/// `_in_scope(ctx, act, since, open_now, viewer, met_ids)`.
fn in_scope(tree: &[Below], since: f64, open: &Open<'_>, viewer: Option<&str>, met: &HashSet<&str>) -> bool {
    let Some(act) = tree.first() else {
        return true;
    };
    let below = &tree[1..];
    let returning: HashSet<&str> = tree
        .iter()
        .filter(|a| a.act == "expectation-recorded" && a.returns_to)
        .map(|a| a.id.as_str())
        .collect();
    if !met.contains(act.id.as_str())
        && tree.iter().any(|a| {
            a.act == "detached-armed"
                || (a.act == "outcome-claimed"
                    && a.no_continuation
                    && !a.caused_by.as_deref().is_some_and(|c| returning.contains(c)))
        })
    {
        return true;
    }
    if tree.iter().map(|a| a.at).fold(f64::NEG_INFINITY, f64::max) >= since {
        return true;
    }
    if tree.iter().any(|a| {
        a.act == "work-awaited" && a.about0.as_deref().is_some_and(|w| !met.contains(w))
    }) {
        return true;
    }
    let delegated: HashSet<&str> = below
        .iter()
        .filter(|a| a.act == "work-delegated")
        .filter_map(|a| a.about0.as_deref())
        .collect();
    for a in tree.iter().filter(|a| a.act == "expectation-recorded") {
        let Some((of, expects, _)) = open.get(a.id.as_str()) else {
            continue;
        };
        if (viewer.is_some() && *of == viewer)
            || expects.as_deref().is_some_and(|e| ASKED_UNDER_WORK.contains(&e))
            || delegated.contains(a.id.as_str())
        {
            return true;
        }
    }
    let ended: HashSet<Option<&str>> = below
        .iter()
        .filter(|a| ENDS.contains(&a.act.as_str()))
        .map(|a| a.caused_by.as_deref())
        .collect();
    below
        .iter()
        .any(|a| a.act == STARTED && !ended.contains(&Some(a.id.as_str())))
}

/// `_left_out_unseen(ctx, act, open_now, found)`.
fn left_out_unseen(tree: &[Below], open: &Open<'_>, found: impl Fn(&str) -> bool) -> &'static str {
    let Some(act) = tree.first() else {
        return "inactive";
    };
    let Some((_, _, unassigned)) = open.get(act.id.as_str()) else {
        return "inactive";
    };
    if tree[1..]
        .iter()
        .any(|a| a.act == STARTED && a.caused_by.as_deref() == Some(act.id.as_str()))
    {
        return "inactive";
    }
    if *unassigned && found(&act.id) {
        return "discovered_unassigned";
    }
    "not_started"
}

fn text_of<'p>(item: &'p Py, key: &str) -> Option<&'p str> {
    item.get(key).filter(|v| v.truthy()).and_then(Py::as_str)
}

/// `_scoped_group(cv, act, item, since=, completed_since=, found=)`.
fn scoped_group(
    id: &str,
    item: &Py,
    since: f64,
    completed_since: Option<f64>,
    found: impl Fn(&str) -> bool,
) -> R<Result<String, &'static str>> {
    let group = item.get("group").and_then(Py::as_str).unwrap_or("");
    if group == "needs_you" || group == "unknown" {
        return Ok(Ok(group.to_owned()));
    }
    if group == "completed" {
        let window = completed_since.unwrap_or(since);
        return Ok(match item.get("met_at") {
            Some(Py::Str(met)) => match parse_since(met) {
                Ok(at) if at >= window => Ok(group.to_owned()),
                Ok(_) => Err("completed_earlier"),
                Err(()) => return fwd("a met time this can't read"),
            },
            Some(Py::None) | None => Err("completed_earlier"),
            Some(_) => return fwd("a met time that isn't text"),
        });
    }
    let v = item.get("state").and_then(Py::as_str).unwrap_or("");
    if matches!(v, "stopped-no-continuation" | "handoff-failed" | "waiting-detached") {
        return Ok(Ok("in_flight".into()));
    }
    let seen = item.get("_seen").and_then(Py::as_str);
    let awaits = item.get("_awaits").and_then(Py::as_str);
    if MOVING.contains(&v)
        || (v == "started-no-end" && seen == Some("live"))
        || (v == "waiting-on-work" && awaits == Some("moving"))
    {
        return Ok(Ok("in_flight".into()));
    }
    if NOT_STARTED.contains(&v) {
        return Ok(Err(if v == "unassigned" && found(id) {
            "discovered_unassigned"
        } else {
            "not_started"
        }));
    }
    match item.get("last_activity_at") {
        None | Some(Py::None) => Ok(Err("inactive")),
        Some(Py::Str(last)) => match parse_since(last) {
            Ok(at) if at < since => Ok(Err("inactive")),
            Ok(_) => Ok(Ok("returned".into())),
            Err(()) => fwd("an activity time this can't read"),
        },
        Some(_) => fwd("an activity time that isn't text"),
    }
}

/// `_newest(item)`.
fn newest(item: &Py) -> String {
    let met = if item.get("group").and_then(Py::as_str) == Some("completed") {
        text_of(item, "met_at")
    } else {
        None
    };
    met.or_else(|| text_of(item, "last_activity_at")).unwrap_or("").to_owned()
}

/// `work_overview.overview(cv, viewer=, runtime=, conversation=, completed_since=, limit=,
/// active_since=, kept=view)`, from the model as it stands.
pub(crate) fn overview(model: &Model, asked: &Asked<'_>) -> R<Py> {
    let trunks: Vec<_> = model
        .trunks
        .in_order()
        .filter(|a| asked.conversation.is_none() || a.conversation.as_deref() == asked.conversation)
        .collect();
    let mut left_out: Vec<(&str, i64)> = LEFT_OUT.iter().map(|k| (*k, 0)).collect();
    let mut bump = |why: &str| {
        if let Some(row) = left_out.iter_mut().find(|(k, _)| *k == why) {
            row.1 += 1;
        }
    };
    let found = |id: &str| model.relations.found(id);
    let mut open: Open<'_> = HashMap::new();
    let mut met: HashSet<&str> = HashSet::new();
    if asked.active_since.is_some() {
        for o in model.obligations.in_order() {
            let Some(state) = o.state() else {
                return fwd("an obligation Python words");
            };
            if !state.response_present {
                let expects = state.expects.string().ok().flatten();
                open.insert(o.id.as_str(), (state.expected_of.as_deref(), expects, state.unassigned));
            }
            if !state.satisfied_by.is_empty() {
                met.insert(o.id.as_str());
            }
        }
    }
    let mut chosen = Vec::new();
    for a in &trunks {
        let Some(p) = model.items.get(&a.id) else {
            return fwd("a trunk with no item kept");
        };
        if !asked.observes && p.moves {
            return fwd("a run no end names, in a model that observes no runs");
        }
        match asked.active_since {
            Some(since) => {
                if in_scope(&p.scope, since, &open, asked.viewer, &met) {
                    chosen.push(p);
                } else {
                    bump(left_out_unseen(&p.scope, &open, found));
                }
            }
            None => chosen.push(p),
        }
    }
    let mut items: Vec<Py> = Vec::new();
    for p in chosen {
        let Ok(item) = &p.item else {
            return fwd("an item Python words");
        };
        let mut item = item.clone();
        if let Some(since) = asked.active_since {
            match scoped_group(&p.id, &item, since, asked.completed_since, found)? {
                Ok(group) => item.set("group", Py::Str(group)),
                Err(why) => {
                    bump(why);
                    continue;
                }
            }
        } else if let Some(since) = asked.completed_since
            && item.get("group").and_then(Py::as_str) == Some("completed")
        {
            let keep = match item.get("met_at") {
                Some(Py::Str(met)) => parse_since(met).map_err(|_| ()).is_ok_and(|at| at >= since),
                _ => false,
            };
            if !keep {
                continue;
            }
        }
        if let Py::Dict(fields) = &mut item {
            fields.retain(|(k, _)| k != "_seen" && k != "_awaits");
        }
        items.push(item);
    }
    let mut counts: Vec<(String, i64)> = GROUPS.iter().map(|g| (g.to_string(), 0)).collect();
    let mut stage_counts: Vec<(String, i64)> = STAGES.iter().map(|s| (s.to_string(), 0)).collect();
    for it in &items {
        let g = it.get("group").and_then(Py::as_str).unwrap_or("");
        let Some(row) = counts.iter_mut().find(|(k, _)| k == g) else {
            return fwd("an item in no group this knows");
        };
        row.1 += 1;
        let s = match it.get("stage") {
            Some(Py::Str(s)) if !s.is_empty() => s.as_str(),
            _ => "unknown",
        };
        let Some(row) = stage_counts.iter_mut().find(|(k, _)| k == s) else {
            return fwd("an item at a stage this doesn't know");
        };
        row.1 += 1;
    }
    let total = items.len();
    let cap = asked.limit.map(|l| l.max(0) as usize);
    let mut ordered = Vec::new();
    let mut omitted: Vec<(String, i64)> = Vec::new();
    for g in GROUPS {
        let mut mine: Vec<&Py> = items
            .iter()
            .filter(|i| i.get("group").and_then(Py::as_str) == Some(g))
            .collect();
        // `sorted(..., key=_newest, reverse=True)`: stable, newest first
        mine.sort_by_key(|a| std::cmp::Reverse(newest(a)));
        let mut cut = 0;
        if let Some(cap) = cap
            && mine.len() > cap
        {
            cut = mine.len() - cap;
            mine.truncate(cap);
        }
        omitted.push((g.to_string(), cut as i64));
        ordered.extend(mine.into_iter().cloned());
    }
    let ints = |rows: Vec<(String, i64)>| Py::Dict(rows.into_iter().map(|(k, v)| (k, Py::int(v))).collect());
    let mut counts_py = ints(counts);
    counts_py.set("all", Py::int(total));
    let scope = match asked.active_since {
        None => Py::None,
        Some(since) => pyjson::dict([
            ("active_since", Py::Str(crate::work_items::iso(since))),
            ("left_out", Py::int(trunks.len() - total)),
            (
                "left_out_by",
                Py::Dict(left_out.iter().map(|(k, v)| (k.to_string(), Py::int(*v))).collect()),
            ),
            (
                "why",
                Py::str(
                    "neither needs you nor is moving, and nothing under it since then; or not \
                     started; or completed before then; or unassigned discovered work",
                ),
            ),
        ]),
    };
    Ok(pyjson::dict([
        ("viewer", Py::opt_str(asked.viewer)),
        ("counts", counts_py),
        ("items", Py::List(ordered)),
        ("omitted", ints(omitted)),
        ("stage_counts", ints(stage_counts)),
        ("needs_you_unknown", Py::Bool(asked.viewer.is_none())),
        ("needs_you_why", if asked.viewer.is_none() { Py::str(NO_VIEWER) } else { Py::None }),
        ("scope", scope),
        ("runtime_why_not", Py::opt_str(asked.runtime_why_not.as_deref())),
    ]))
}

// -- the owner's binding: each item's results, paged and described now ----------------------------

fn b64url(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        let take = chunk.len() + 1;
        for i in 0..take {
            out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// `_cursor(binding, kind, after)`.
fn cursor(binding: &Py, kind: &str, after: &Py) -> Py {
    let raw = pyjson::dumps_compact(&Py::List(vec![binding.clone(), Py::str(kind), after.clone()]), false);
    Py::Str(b64url(raw.as_bytes()))
}

/// `page(index, work=, brain=, compact=)` with no cursor given.
fn page(index: &Py, work: &str, brain: Option<&str>, compact: bool) -> R<Py> {
    let Some(Py::List(groups)) = index.get("groups") else {
        return fwd("a result index with no groups");
    };
    let fingerprint: String = Sha256::digest(pyjson::dumps_compact(index, true).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let binding = Py::List(vec![Py::str(work), Py::opt_str(brain), Py::Str(fingerprint)]);
    let (group_cap, item_cap) = if compact { (8, 4) } else { (20, 20) };
    let chosen = &groups[..groups.len().min(group_cap)];
    let mut shown = Vec::new();
    for g in chosen {
        let Some(Py::List(items)) = g.get("items") else {
            return fwd("a result group with no items");
        };
        let mine: Vec<Py> = items.iter().take(item_cap).cloned().collect();
        let remaining = items.len() - mine.len();
        let next = match (remaining > 0, brain, mine.last()) {
            (true, Some(_), Some(last)) => {
                cursor(&binding, g.get("id").and_then(Py::as_str).unwrap_or(""), last.get("ref").unwrap_or(&Py::None))
            }
            _ => Py::None,
        };
        let mut out: Vec<(String, Py)> = match g {
            Py::Dict(fields) => fields.iter().filter(|(k, _)| k != "items").cloned().collect(),
            _ => return fwd("a result group that isn't an object"),
        };
        out.push(("items".into(), Py::List(mine)));
        out.push(("total_items".into(), Py::int(items.len())));
        out.push(("omitted_items".into(), Py::int(remaining)));
        out.push(("next_items_after".into(), next));
        shown.push(Py::Dict(out));
    }
    let more = chosen.len() < groups.len();
    let omitted = &groups[chosen.len()..];
    let omitted_items: usize = omitted
        .iter()
        .map(|g| g.get("items").and_then(Py::as_list).map_or(0, <[Py]>::len))
        .sum();
    let next = match (more, chosen.last(), brain) {
        (true, Some(last), Some(_)) => cursor(&binding, "groups", last.get("id").unwrap_or(&Py::None)),
        _ => Py::None,
    };
    Ok(pyjson::dict([
        ("groups", Py::List(shown)),
        ("total_groups", Py::int(groups.len())),
        ("omitted_groups", Py::int(omitted.len())),
        ("omitted_group_items", Py::int(omitted_items)),
        ("next_results_before", next),
    ]))
}

/// `fluid.inspect.WHY`.
fn why_of(state: &str) -> Option<&'static str> {
    Some(match state {
        "missing" => "This Brain holds nothing with this id.",
        "deleted" => "This post was deleted.",
        "erased" => "This was permanently deleted with its conversation.",
        "unreadable" => "This could not be read.",
        "purged" => "Mentis no longer holds this file.",
        "not-held" => "Mentis does not hold this file's contents.",
        "held-but-missing" => "This file's contents are missing from this Brain.",
        "held-but-corrupt" => "This file's contents are damaged in this Brain.",
        _ => return None,
    })
}

/// `artifacts._VERIFIED`: a held file's verified state by `(root, digest, size, mtime)`.
#[allow(clippy::type_complexity)]
static VERIFIED: Mutex<Option<HashMap<(String, String, u64, i128), &'static str>>> = Mutex::new(None);

/// `artifacts._state_cached(root, digest)`: `present`, `missing` or `corrupt`, hashed once per
/// version of the file.
fn state_cached(path: &Path, root: &Path, digest: &str) -> R<&'static str> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok("missing"),
        Err(_) => return fwd("a held file this can't stat"),
    };
    if !meta.is_file() {
        return Ok("missing");
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as i128);
    let key = (root.to_string_lossy().into_owned(), digest.to_owned(), meta.len(), mtime);
    if let Some(got) = VERIFIED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(&key)) {
        return Ok(got);
    }
    let Ok(data) = std::fs::read(path) else {
        return fwd("a held file this can't read");
    };
    let hex: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
    let state = if hex == digest { "present" } else { "corrupt" };
    VERIFIED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(key, state);
    Ok(state)
}

/// `artifacts.public(artifacts.describe(corpus, ref, verify="cached"))`.
fn describe_cached(rec: &mut Rec<'_, '_>, r: &str) -> R<Py> {
    let Some(entry) = rec.entry(r)? else {
        return Ok(pyjson::dict([("ref", Py::str(r)), ("state", Py::str("unknown"))]));
    };
    if entry.family.as_deref() != Some("admission") {
        return Ok(pyjson::dict([("ref", Py::str(r)), ("state", Py::str("not-an-artifact"))]));
    }
    let body = &entry.body;
    let Py::Dict(_) = body else {
        return fwd("an admission body that isn't an object");
    };
    if body.get("content").and_then(Py::as_str) != Some("held") {
        return Ok(pyjson::dict([
            ("ref", Py::str(r)),
            ("state", Py::str("not-held")),
            ("content", body.get("content").cloned().unwrap_or(Py::None)),
            ("locator", body.get("locator").cloned().unwrap_or(Py::None)),
        ]));
    }
    let env = match body.get("envelope") {
        Some(e @ Py::Dict(_)) => e.clone(),
        Some(e) if e.truthy() => return fwd("an envelope that isn't an object"),
        _ => Py::Dict(Vec::new()),
    };
    let digest = match body.get("locator").and_then(Py::as_str).and_then(|l| l.strip_prefix("sha256:")) {
        Some(d) if crate::artifacts::is_digest(d) => d.to_owned(),
        _ => return fwd("a held admission whose digest this doesn't read"),
    };
    let get = |k: &str| env.get(k).cloned().unwrap_or(Py::None);
    let mut out = pyjson::dict([
        ("ref", Py::str(r)),
        ("digest", Py::str(&digest)),
        ("size", get("size")),
        ("claimed_media_type", body.get("payload_type").cloned().unwrap_or(Py::None)),
        ("name", get("claimed_name")),
        ("door", get("door")),
        ("source", body.get("source").cloned().unwrap_or(Py::None)),
        ("url", Py::Str(format!("/api/artifacts/{r}"))),
    ]);
    if !rec.links_to(r, "purged")?.is_empty() {
        return fwd("a purged file (its bytes_remain is Python's)");
    }
    let path = rec.blob_path(&digest);
    let state = match state_cached(&path, rec.root(), &digest)? {
        "present" => "held",
        "missing" => "held-but-missing",
        _ => "held-but-corrupt",
    };
    out.set("state", Py::str(state));
    Ok(out)
}

/// `enrich(cv, selected, memo=)` for a page that cites only files; a page citing a record is
/// Python's (Fluid's inspect resolver).
fn enrich(
    rec: &mut Rec<'_, '_>,
    selected: &Py,
    memo: &mut HashMap<String, Py>,
    resolver: &mut crate::inspect::Resolver<'_>,
) -> R<Py> {
    let mut out = selected.clone();
    let Some(Py::List(groups)) = out.get("groups").cloned() else {
        return fwd("a page with no groups");
    };
    let mut groups_out = Vec::with_capacity(groups.len());
    for mut g in groups {
        let Some(Py::List(items)) = g.get("items").cloned() else {
            return fwd("a page group with no items");
        };
        let mut items_out = Vec::with_capacity(items.len());
        for mut item in items {
            if item.get("kind").and_then(Py::as_str) != Some("artifact") {
                let Some(r) = item.get("ref").and_then(Py::as_str).map(str::to_owned) else {
                    return fwd("a result with no ref");
                };
                let inspection = resolver.of(rec, &r)?;
                let available = inspection.get("available").is_some_and(Py::truthy)
                    && inspection.get("opens").is_some_and(Py::truthy);
                let reason = inspection.get("why").cloned().unwrap_or(Py::None);
                item.set("inspection", inspection);
                item.set("available", Py::Bool(available));
                item.set("actionable", Py::Bool(available));
                item.set("reason", reason);
                item.set("association", Py::str("referenced"));
                items_out.push(item);
                continue;
            }
            if !item.get("actionable").is_some_and(Py::truthy) {
                items_out.push(item);
                continue;
            }
            let Some(r) = item.get("ref").and_then(Py::as_str).map(str::to_owned) else {
                return fwd("a result with no ref");
            };
            if !memo.contains_key(&r) {
                let d = describe_cached(rec, &r)?;
                memo.insert(r.clone(), d);
            }
            let mut descriptor = memo[&r].clone();
            let state = descriptor.get("state").and_then(Py::as_str).unwrap_or("").to_owned();
            let available = state == "held";
            if !available && let Py::Dict(fields) = &mut descriptor {
                fields.retain(|(k, _)| k != "url");
            }
            let reason = if available {
                Py::None
            } else {
                match descriptor.get("reason").filter(|r| r.truthy()) {
                    Some(r) => r.clone(),
                    None => Py::Str(why_of(&state).map_or_else(|| format!("This result is {state}."), str::to_owned)),
                }
            };
            item.set("artifact", descriptor);
            item.set("available", Py::Bool(available));
            item.set("reason", reason);
            item.set("actionable", Py::Bool(available));
            items_out.push(item);
        }
        g.set("items", Py::List(items_out));
        groups_out.push(g);
    }
    out.set("groups", Py::List(groups_out));
    out.set("availability_checked_at", Py::Str(now_iso()));
    Ok(out)
}

/// `result_destinations.overview(cv, answer)`: each item's result index replaced by its compact
/// page, described now.
pub(crate) fn owner_binding(
    rec: &mut Rec<'_, '_>,
    answer: &Py,
    brain: Option<&str>,
    found: &dyn Fn(&str) -> bool,
) -> R<Py> {
    let mut out = answer.clone();
    let Some(Py::List(items)) = out.get("items").cloned() else {
        return Ok(out);
    };
    let mut memo = HashMap::new();
    let mut resolver = crate::inspect::Resolver::new(found);
    let mut items_out = Vec::with_capacity(items.len());
    for mut item in items {
        let Py::Dict(fields) = &mut item else {
            return fwd("an item that isn't an object");
        };
        let index = fields
            .iter()
            .position(|(k, _)| k == "_result_index")
            .map(|i| fields.remove(i).1);
        if let Some(index) = index {
            let work = item.get("expectation").and_then(Py::as_str).unwrap_or("").to_owned();
            let selected = page(&index, &work, brain, true)?;
            let summary = enrich(rec, &selected, &mut memo, &mut resolver)?;
            item.set("result_summary", summary);
        }
        items_out.push(item);
    }
    out.set("items", Py::List(items_out));
    Ok(out)
}

/// `result_destinations.detail(cv, answer)` with no cursor: the work's result index replaced by its
/// first page (20 groups of 20), described now, as `result_groups` after everything else.
pub(crate) fn detail_binding(
    rec: &mut Rec<'_, '_>,
    answer: &Py,
    brain: Option<&str>,
    found: &dyn Fn(&str) -> bool,
) -> R<Py> {
    let mut out = answer.clone();
    let Py::Dict(fields) = &mut out else {
        return fwd("a detail that isn't an object");
    };
    let Some(at) = fields.iter().position(|(k, _)| k == "_result_index") else {
        return fwd("a detail with no result index");
    };
    let index = fields.remove(at).1;
    let work = out.get("expectation").and_then(Py::as_str).unwrap_or("").to_owned();
    let selected = page(&index, &work, brain, false)?;
    let mut resolver = crate::inspect::Resolver::new(found);
    let groups = enrich(rec, &selected, &mut HashMap::new(), &mut resolver)?;
    out.set("result_groups", groups);
    Ok(out)
}

fn about_first(about: &Py) -> Option<&str> {
    about
        .as_list()
        .and_then(|items| items.first())
        .and_then(Py::as_str)
        .filter(|s| !s.is_empty())
}

/// `_delegated_children(cv, expectation)`: expectations handed down from `expectation` by a
/// recorded `work-delegated` act (`idx_operational_caused_by`).
fn delegated_children(rec: &mut Rec<'_, '_>, expectation: &str) -> R<HashSet<String>> {
    let mut out = HashSet::new();
    for act in rec.children(expectation)? {
        if act.act == "work-delegated"
            && let Some(first) = about_first(&act.about)
        {
            out.insert(first.to_owned());
        }
    }
    Ok(out)
}

/// `work.is_trunk(cv, act)`: whether `act` heads its own piece of work.
pub(crate) fn is_trunk(rec: &mut Rec<'_, '_>, act: &crate::artifacts::Act) -> R<bool> {
    if act.act != "expectation-recorded" {
        return Ok(false);
    }
    if act
        .detail
        .get("expects")
        .and_then(Py::as_str)
        .is_some_and(|e| ASKED_UNDER_WORK.contains(&e))
    {
        return Ok(false);
    }
    if let Some(parent) = act.caused_by.as_deref().filter(|p| !p.is_empty())
        && delegated_children(rec, parent)?.contains(&act.id)
    {
        return Ok(!delegated_children(rec, &act.id)?.is_empty());
    }
    Ok(true)
}

/// `cv._carriers` for one expectation act: newest `expectation-assigned` with non-empty `about`
/// under stable sort by `at`, else the expectation's own `about[0]`, else `None`.
fn carrier_of(rec: &mut Rec<'_, '_>, act: &crate::artifacts::Act) -> R<Option<String>> {
    let mut assigned: Vec<crate::artifacts::Act> = rec
        .children(&act.id)?
        .into_iter()
        .filter(|a| a.act == "expectation-assigned" && about_first(&a.about).is_some())
        .collect();
    assigned.sort_by(|a, b| a.at.total_cmp(&b.at));
    if let Some(last) = assigned.last() {
        return Ok(about_first(&last.about).map(str::to_owned));
    }
    Ok(about_first(&act.about).map(str::to_owned))
}

/// `mentis.fluid.home._place` over [`scoped_group`] with `since = -inf, completed_since = -inf`.
fn fluid_place(id: &str, item: &Py) -> R<&'static str> {
    match scoped_group(id, item, f64::NEG_INFINITY, Some(f64::NEG_INFINITY), |_| false)? {
        Ok(group) => Ok(match group.as_str() {
            "needs_you" => "needs-you",
            "in_flight" => "in-flight",
            "completed" => "completed",
            "returned" => "ended",
            _ => "unknown",
        }),
        Err("not_started" | "discovered_unassigned") => Ok("not-started"),
        Err(_) => Ok("ended"),
    }
}

/// The exception Python's `wo.project` raises on the asked request where the projector forwards
/// for `why`, as `home._project` says it; `None` where `why` stands for no exception known here.
/// `_name` looks a proposal's addressee up: SQLite binds no list or object, and a number that
/// names nobody has no `lstrip`.
fn python_raises(why: &str, act: &crate::artifacts::Act) -> Option<String> {
    if why != "a proposed-work addressee that isn't text"
        || !act.detail.get("proposed_work").is_some_and(Py::truthy)
    {
        return None;
    }
    let unbound = |kind: &str| {
        format!("ProgrammingError: Error binding parameter 1: type '{kind}' is not supported")
    };
    let unnamed = |kind: &str| format!("AttributeError: '{kind}' object has no attribute 'lstrip'");
    match act.detail.get("addressed_to").filter(|v| v.truthy())? {
        Py::List(_) => Some(unbound("list")),
        Py::Dict(_) => Some(unbound("dict")),
        Py::Bool(_) => Some(unnamed("bool")),
        Py::Float(_) => Some(unnamed("float")),
        // a number SQLite cannot hold raises something else
        Py::Int(digits) => digits.parse::<i64>().ok().map(|_| unnamed("int")),
        Py::None | Py::Str(_) => None,
    }
}

/// `GET /fluid/api/work?ids=` (`mentis.fluid.home.work`): each requested expectation projected
/// through [`crate::work_items::Ctx::project`] and placed through [`scoped_group`], reusing
/// `homes_of`, `numbers_of`, `names_of`, `descendants`, and live run observations.
pub(crate) fn fluid_work_by_ids(
    scope: &mut dyn mentis_record::ReadScope,
    runs: &crate::mars::runs::Runs,
    brain_root: &Path,
    ids: &[String],
    now: f64,
) -> R<Py> {
    let viewer = mentis_ops::window::classify::owner_of(scope)
        .map_err(|_| crate::artifacts::Stop::Forward("owner read failed"))?;
    let observed = crate::work_items::kept_front_observed(runs);
    if observed.faulty {
        return fwd("a run observation this can't read");
    }

    // Read requested acts and their carriers once at this scope position.
    let mut acts: HashMap<String, crate::artifacts::Act> = HashMap::new();
    let mut carriers: HashMap<String, Option<String>> = HashMap::new();
    {
        let mut rec = Rec::reading(scope, brain_root);
        for id in ids {
            if !acts.contains_key(id)
                && let Some(act) = rec.act(Some(id))?
            {
                if act.act == "expectation-recorded" {
                    let carrier = carrier_of(&mut rec, &act)?;
                    carriers.insert(id.clone(), carrier);
                }
                acts.insert(id.clone(), act);
            }
        }
    }

    let exps: Vec<&crate::artifacts::Act> = ids
        .iter()
        .filter_map(|id| acts.get(id))
        .filter(|a| a.act == "expectation-recorded")
        .collect();
    let turns: Vec<&str> = exps
        .iter()
        .filter_map(|a| a.turn.as_deref().filter(|t| !t.is_empty()))
        .collect();
    let homes = mentis_ops::window::reads::homes_of(scope, &turns)
        .map_err(|_| crate::artifacts::Stop::Forward("homes_of failed"))?;
    let numbers = mentis_ops::window::reads::numbers_of(scope, &homes)
        .map_err(|_| crate::artifacts::Stop::Forward("numbers_of failed"))?;
    let mut where_map: HashMap<&str, Option<String>> = HashMap::new();
    let mut name_ids: Vec<&str> = Vec::new();
    for a in &exps {
        let conv = a
            .turn
            .as_deref()
            .and_then(|t| homes.get(t).cloned())
            .or_else(|| a.conversation.clone().filter(|c| !c.is_empty()));
        where_map.insert(a.id.as_str(), conv);
    }
    for conv in where_map.values().flatten() {
        name_ids.push(conv.as_str());
    }
    for carrier in carriers.values().flatten() {
        name_ids.push(carrier.as_str());
    }
    for a in &exps {
        if let Some(actor) = a.actor.as_deref().filter(|s| !s.is_empty()) {
            name_ids.push(actor);
        }
    }
    let names = mentis_ops::window::reads::names_of(scope, &name_ids)
        .map_err(|_| crate::artifacts::Stop::Forward("names_of failed"))?;

    // The shared projector's result index reads the same relationship view Python builds from
    // `idx_operational_act`: one indexed pass for the whole requested batch, never once per id.
    let relations = mentis_ops::current_work::relations::Relations::build(scope)
        .map_err(|_| crate::artifacts::Stop::Forward("work relations failed"))?;
    let mut rec = Rec::reading(scope, brain_root);
    let mut ctx = crate::work_items::Ctx::fluid(viewer.clone());
    ctx.relations = Some(Arc::new(relations));
    let mut motion = crate::work_items::project::Motion::default();
    let mut out: Vec<Py> = Vec::with_capacity(ids.len());

    for id in ids {
        let Some(act) = acts.get(id) else {
            out.push(pyjson::dict([
                ("id", Py::str(id)),
                ("error", Py::str("the record holds no such act")),
            ]));
            continue;
        };
        if act.act != "expectation-recorded" {
            out.push(pyjson::dict([
                ("id", Py::str(id)),
                ("error", Py::str("not a request")),
            ]));
            continue;
        }
        let projected =
            ctx.project(&mut rec, &mut motion, act, viewer.as_deref(), &observed, 0, now);
        // Python's `_project` contains a request it raises on in that row. A forward that stands
        // for no exception of Python's is a shape this projector doesn't word: Python answers it,
        // so the batch stays forwarded. (`_place` reads only `met_at` and `last_activity_at`,
        // which `project` writes as ISO text or nothing, so Python raises on neither.)
        let (item, state) = match projected {
            Ok(projected) => {
                let state = fluid_place(id, &projected.py)?;
                (projected.py, state)
            }
            Err(crate::artifacts::Stop::Forward(why)) => {
                let Some(raised) = python_raises(why, act) else {
                    return fwd(why);
                };
                let row = pyjson::dict([
                    ("state", Py::str("unreadable")),
                    ("group", Py::str("unknown")),
                    ("status_words", Py::str("Unknown \u{2014} could not be read")),
                    ("last_activity_at", Py::str(crate::work_items::iso(act.at))),
                    ("why_unknown", Py::Str(raised)),
                    ("title", Py::None),
                    ("met_at", Py::None),
                ]);
                (row, "unknown")
            }
            Err(error) => return Err(error),
        };
        let trunk = is_trunk(&mut rec, act).unwrap_or(true);
        let below = crate::resumption::status::descendants(&mut rec, id)?;
        let mut run_acts: Vec<&crate::artifacts::Act> = below
            .iter()
            .filter(|d| d.act == STARTED)
            .collect();
        run_acts.sort_by_key(|d| d.seq);
        let run_ids: Vec<Py> = run_acts.iter().map(|r| Py::str(&r.id)).collect();
        let last_at = below
            .iter()
            .fold((act.seq, act.at), |best, d| {
                if d.seq > best.0 { (d.seq, d.at) } else { best }
            })
            .1;
        let carrier = carriers.get(id).and_then(|c| c.as_deref());
        let conv = where_map.get(id.as_str()).and_then(|c| c.as_deref());
        let turn = act.turn.as_deref().filter(|t| !t.is_empty());
        let actor = act.actor.as_deref();
        let requested_by_name = actor.map_or(Py::None, |a| {
            Py::str(names.get(a).map_or(a, String::as_str))
        });
        let carrier_name = carrier.and_then(|c| names.get(c).map(String::as_str));
        let conv_name = conv.and_then(|c| names.get(c).map(String::as_str));
        let post_number = turn.and_then(|t| numbers.get(t).copied());
        let get_or_none = |key: &str| item.get(key).cloned().unwrap_or(Py::None);

        out.push(pyjson::dict([
            ("id", Py::str(id)),
            ("what", get_or_none("title")),
            ("state", Py::str(state)),
            ("status_words", get_or_none("status_words")),
            ("stage", get_or_none("stage")),
            ("stage_words", get_or_none("stage_words")),
            ("why_unknown", get_or_none("why_unknown")),
            ("trunk", Py::Bool(trunk)),
            (
                "expects",
                act.detail.get("expects").cloned().unwrap_or(Py::None),
            ),
            ("requested_by", Py::opt_str(actor)),
            ("requested_by_name", requested_by_name),
            ("carrier", Py::opt_str(carrier)),
            ("carrier_name", Py::opt_str(carrier_name)),
            ("conversation", Py::opt_str(conv)),
            ("conversation_name", Py::opt_str(conv_name)),
            ("post", Py::opt_str(turn)),
            ("post_number", post_number.map_or(Py::None, Py::int)),
            ("runs", Py::List(run_ids)),
            ("updated_at", Py::Float(last_at)),
        ]));
    }

    Ok(pyjson::dict([
        ("work", Py::List(out)),
        ("limit", Py::int(64)),
        ("viewer", Py::opt_str(viewer.as_deref())),
        ("runtime_why_not", observed.why_not),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_as_python_reads_them() {
        assert_eq!(parse_since("1970-01-01T00:00:00Z"), Ok(0.0));
        assert_eq!(parse_since("2026-12-01T10:00:00.000Z"), Ok(1796119200.0));
        assert_eq!(parse_since("2026-12-01T10:00:00.25+01:00").ok(), None);
        assert_eq!(parse_since("2026-12-01T10:00:00.250+01:00"), Ok(1796115600.25));
        assert_eq!(parse_since("2026-12-01"), Ok(1796083200.0));
        assert_eq!(parse_since("2026-02-30T00:00:00Z"), Err(()));
        assert_eq!(parse_since("yesterday"), Err(()));
    }

    #[test]
    fn cursors_are_urlsafe_base64_without_padding() {
        assert_eq!(b64url(b"ab"), "YWI");
        assert_eq!(b64url(b"abc"), "YWJj");
        assert_eq!(b64url(&[0xfb, 0xff]), "-_8");
    }
}
