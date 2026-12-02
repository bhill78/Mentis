//! What a runtime's own capacity report, and any quota hold on it, say about taking work now:
//! `service._reading`, `_report_view`, `_hold_on`, `_view` and `_compact`, in Python's words.
//!
//! One report belongs to one execution node: the same runtime name on another node has its own.
//! Pure; `now` is the caller's, and numbers keep the type MARS reported (`resetsAt` an int stays an
//! int in what the record keeps).

use mentis_record::pyjson::{self, Py};
use serde_json::Value;

use super::quota::{COOLDOWN, Hold};

/// How far past its nominal length a reported reset may lie and the window still be current.
const RESET_WINDOW_SLOP_S: f64 = 300.0;
const NO_CAPACITY: &str = "capacity not reported by MARS";

/// A number as MARS sent it: its value, and the Python object the record keeps.
#[derive(Clone, Debug, PartialEq)]
pub struct Num {
    pub value: f64,
    pub py: Py,
}

impl Num {
    pub fn float(value: f64) -> Self {
        Self {
            value,
            py: Py::Float(value),
        }
    }

    pub fn read(value: Option<&Value>) -> Option<Self> {
        let Value::Number(number) = value? else {
            return None;
        };
        let real = number.as_f64().filter(|n| n.is_finite())?;
        let py = if number.is_i64() || number.is_u64() {
            Py::int(number)
        } else {
            Py::Float(real)
        };
        Some(Self { value: real, py })
    }
}

#[derive(Clone, Debug)]
pub struct Window {
    pub label: String,
    pub used: Option<f64>,
    pub window_seconds: Option<i64>,
    pub resets_at: Option<Num>,
    pub group: Option<String>,
}

/// One runtime's reading out of one node's `_mars/capacity` answer (`CapacityReading`).
#[derive(Clone, Debug)]
pub struct Reading {
    /// The name the words use.
    pub name: String,
    pub observed_at: f64,
    pub windows: Vec<Window>,
    pub notes: Vec<String>,
    /// Which model draws on which group's windows.
    pub model_groups: Vec<(String, String)>,
}

/// `service._reading`. `report` is this runtime's entry of the node's answer; `why_none` says why
/// the node answered nothing.
pub fn reading(
    name: &str,
    runtime: &str,
    report: Option<&Value>,
    why_none: Option<&str>,
    now: f64,
) -> Reading {
    let empty = |note: String| Reading {
        name: name.to_owned(),
        observed_at: now,
        windows: Vec::new(),
        notes: vec![note],
        model_groups: Vec::new(),
    };
    let Some(report) = report.filter(|r| r.is_object()) else {
        return empty(
            why_none
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{NO_CAPACITY} for {runtime}")),
        );
    };
    if report.get("pending") == Some(&Value::Bool(true)) {
        return empty(format!(
            "MARS is still taking {runtime}'s capacity reading (pending)"
        ));
    }
    let text = |value: Option<&Value>| -> Option<String> {
        value
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    };
    let windows = report
        .get("windows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|window| {
            let label = match window.get("label") {
                Some(Value::String(label)) if !label.is_empty() => label.clone(),
                Some(Value::Number(label)) if label.as_f64() != Some(0.0) => label.to_string(),
                _ => return None,
            };
            Some(Window {
                label,
                used: window
                    .get("usedFraction")
                    .and_then(Value::as_f64)
                    .filter(|used| used.is_finite()),
                window_seconds: window.get("windowSeconds").and_then(Value::as_i64),
                resets_at: Num::read(window.get("resetsAt")),
                group: text(window.get("group")).or_else(|| text(window.get("modelGroup"))),
            })
        })
        .collect();
    let model_groups = report
        .get("modelGroups")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(model, group)| {
            // `str(v)`: a model MARS places in no group reads as "None", which names no group.
            let group = match group {
                Value::String(group) => group.clone(),
                Value::Null => "None".to_owned(),
                other => other.to_string(),
            };
            (model.clone(), group)
        })
        .collect();
    Reading {
        name: name.to_owned(),
        observed_at: Num::read(report.get("observedAt")).map_or(now, |at| at.value),
        windows,
        notes: report
            .get("notes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|note| {
                note.as_str()
                    .map_or_else(|| note.to_string(), str::to_owned)
            })
            .collect(),
        model_groups,
    }
}

impl Reading {
    fn group_of(&self, model: &str) -> Option<&str> {
        self.model_groups
            .iter()
            .rev()
            .find(|(known, _)| known == model)
            .map(|(_, group)| group.as_str())
    }

    /// The reading with each unplaced model put in the quota group MARS's catalogue gives it
    /// (`service._candidate_on`).
    pub fn placing<'a>(&self, groups: impl Iterator<Item = (&'a str, &'a str)>) -> Reading {
        let mut out = self.clone();
        for (model, group) in groups {
            if self.group_of(model).is_none() {
                out.model_groups.push((model.to_owned(), group.to_owned()));
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Available,
    Unknown,
    Exhausted,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Unknown => "unknown",
            Self::Exhausted => "exhausted",
        }
    }
}

#[derive(Clone, Debug)]
pub struct View {
    pub state: State,
    pub why: String,
    /// For an available runtime, when its budget window resets; for an exhausted one, when the
    /// exhaustion is known to end.
    pub expires_at: Option<Num>,
    pub budget_left: Option<f64>,
    pub figures: Vec<String>,
    /// Whether it rests only on the cooldown held after a quota failure with no reported reset.
    pub cooldown: bool,
}

impl View {
    /// `service._compact`: what `selection_inputs` keeps of a view.
    pub fn compact(&self) -> Py {
        pyjson::dict([
            ("state", Py::str(self.state.word())),
            ("why", Py::str(&self.why)),
            (
                "expires_at",
                self.expires_at
                    .as_ref()
                    .map_or(Py::None, |at| at.py.clone()),
            ),
            ("budget_left", self.budget_left.map_or(Py::None, Py::Float)),
        ])
    }
}

/// `service._span`: a duration as a person reads it.
pub fn span(seconds: f64) -> String {
    let seconds = if seconds > 0.0 { seconds as i64 } else { 0 };
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    let (hours, rest) = (rest / 3_600, rest % 3_600);
    let minutes = rest / 60;
    if days != 0 {
        format!("{days}d {hours}h")
    } else if hours != 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

/// `f"{value:.0%}"`.
pub fn percent(value: f64) -> String {
    format!("{:.0}%", value * 100.0)
}

fn figure(window: &Window, used: f64, now: f64) -> String {
    let mut out = format!(
        "{}{} {} used, {} left",
        window
            .group
            .as_ref()
            .map_or_else(String::new, |group| format!("{group} ")),
        window.label,
        percent(used),
        percent(1.0 - used),
    );
    if let Some(resets) = &window.resets_at {
        out.push_str(&format!(", resets in {}", span(resets.value - now)));
    }
    out
}

/// `service._report_view`: Mark IV's view over one reading.
fn report_view(reading: &Reading, model: Option<&str>, now: f64) -> View {
    let kind = reading.name.as_str();
    let out = |state, why: String, figures: Vec<String>| View {
        state,
        why,
        expires_at: None,
        budget_left: None,
        figures,
        cooldown: false,
    };
    if reading.windows.is_empty() {
        let note = reading
            .notes
            .first()
            .cloned()
            .unwrap_or_else(|| format!("{NO_CAPACITY} for {kind}"));
        return out(
            State::Unknown,
            format!("{kind}: capacity unknown ({note})"),
            Vec::new(),
        );
    }
    // The windows whose figures describe the current reset period, each with its fraction.
    let windows: Vec<(&Window, f64)> = reading
        .windows
        .iter()
        .filter_map(|window| {
            let used = window.used.filter(|used| (0.0..=1.0).contains(used))?;
            if let Some(resets) = &window.resets_at {
                if let Some(length) = window.window_seconds.filter(|length| *length != 0) {
                    let opened = resets.value - length as f64 - RESET_WINDOW_SLOP_S;
                    if !(opened <= reading.observed_at && reading.observed_at < resets.value) {
                        return None;
                    }
                }
                if resets.value <= now {
                    return None;
                }
            }
            Some((window, used))
        })
        .collect();
    if windows.is_empty() {
        return out(
            State::Unknown,
            format!("{kind}: capacity unknown (no verified figures in the current reset period)"),
            Vec::new(),
        );
    }
    let mut groups: Vec<&str> = reading
        .windows
        .iter()
        .filter_map(|window| window.group.as_deref())
        .collect();
    groups.sort_unstable();
    groups.dedup();
    // A window with no group is the account's, shared by every model; a grouped one serves only the
    // models placed in its group.
    let shared = reading.windows.iter().any(|window| window.group.is_none());
    let judged: Vec<Option<&str>> = if groups.is_empty() {
        vec![None]
    } else {
        let model = model.filter(|model| !model.is_empty());
        let placed = model.and_then(|model| reading.group_of(model));
        if placed.is_some_and(|group| !groups.contains(&group)) {
            return out(
                State::Unknown,
                format!("{kind}: model has no verified quota group"),
                Vec::new(),
            );
        }
        let mut judged: Vec<Option<&str>> = match placed {
            Some(group) => vec![Some(group)],
            None if shared => Vec::new(),
            None => groups.iter().copied().map(Some).collect(),
        };
        if shared {
            judged.insert(0, None);
        }
        judged
    };
    #[allow(clippy::type_complexity)]
    let pools: Vec<(Option<&str>, Vec<(&Window, f64)>)> = judged
        .iter()
        .map(|group| {
            (
                *group,
                windows
                    .iter()
                    .filter(|(window, _)| window.group.as_deref() == *group)
                    .copied()
                    .collect(),
            )
        })
        .collect();
    let full: Vec<Option<&str>> = pools
        .iter()
        .filter(|(_, pool)| pool.iter().any(|(_, used)| *used >= 1.0))
        .map(|(group, _)| *group)
        .collect();
    let grouped: Vec<&str> = judged.iter().filter_map(|group| *group).collect();
    let figures: Vec<String> = pools
        .iter()
        .flat_map(|(_, pool)| pool.iter().map(|(window, used)| figure(window, *used, now)))
        .collect();
    // When a full pool is freed: the latest reset of its full windows, unknown if any is.
    let freed = |group: Option<&str>| -> Option<Num> {
        let mut latest: Option<&Num> = None;
        for (_, pool) in pools.iter().filter(|(g, _)| *g == group) {
            for (window, used) in pool {
                if *used < 1.0 {
                    continue;
                }
                let resets = window.resets_at.as_ref()?;
                if latest.is_none_or(|held| resets.value > held.value) {
                    latest = Some(resets);
                }
            }
        }
        latest.cloned()
    };
    if full.contains(&None)
        || (!grouped.is_empty() && grouped.iter().all(|group| full.contains(&Some(*group))))
    {
        let mut ends: Option<Num> = None;
        for group in &full {
            if let Some(at) = freed(*group)
                && ends.as_ref().is_none_or(|held| at.value < held.value) {
                    ends = Some(at);
                }
        }
        let what = if groups.is_empty() {
            windows
                .iter()
                .filter(|(_, used)| *used >= 1.0)
                .map(|(window, _)| window.label.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            format!(
                "group {}",
                full.iter()
                    .map(|group| group.unwrap_or("shared"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let resets = ends.as_ref().map_or_else(String::new, |at| {
            format!(", resets in {}", span(at.value - now))
        });
        let mut view = out(
            State::Exhausted,
            format!("{kind}: exhausted by its own report ({what} at 100%{resets})"),
            figures,
        );
        view.expires_at = ends;
        return view;
    }
    if !pools
        .iter()
        .any(|(group, pool)| !full.contains(group) && !pool.is_empty())
    {
        return out(
            State::Unknown,
            format!("{kind}: no live figures for the applicable pool"),
            figures,
        );
    }
    let mut expiries: Vec<Option<Num>> = Vec::new();
    let mut lefts: Vec<Option<f64>> = Vec::new();
    for (group, pool) in &pools {
        if full.contains(group) && !groups.is_empty() {
            continue;
        }
        // An expired long window leaves the budget unknown; a still-live short pacing window is not
        // promoted to the budget window.
        let mut longest: Option<&Window> = None;
        for window in &reading.windows {
            let length = window.window_seconds.filter(|length| *length > 0);
            if window.group.as_deref() != *group || length.is_none() {
                continue;
            }
            if longest.is_none_or(|held| length > held.window_seconds) {
                longest = Some(window);
            }
        }
        let live = longest.and_then(|longest| {
            pool.iter()
                .find(|(window, _)| {
                    window.label == longest.label
                        && window.used == longest.used
                        && window.window_seconds == longest.window_seconds
                        && window.resets_at == longest.resets_at
                })
                .filter(|(window, _)| window.resets_at.is_some())
        });
        expiries.push(live.and_then(|(window, _)| window.resets_at.clone()));
        lefts.push(live.map(|(_, used)| 1.0 - used));
    }
    let expires_at = if expiries.iter().any(Option::is_none) {
        None
    } else {
        expiries
            .into_iter()
            .flatten()
            .reduce(|held, at| if at.value > held.value { at } else { held })
    };
    let budget_left = if lefts.iter().any(Option::is_none) {
        None
    } else {
        lefts.into_iter().flatten().reduce(f64::min)
    };
    let why = if groups.is_empty() {
        format!(
            "{kind}: available by its own report ({})",
            windows
                .iter()
                .map(|(window, used)| format!("{} {}", window.label, percent(*used)))
                .collect::<Vec<_>>()
                .join(", ")
        )
    } else {
        let others = if full.is_empty() {
            String::new()
        } else {
            format!(
                " (group {} exhausted, others not)",
                full.iter()
                    .filter_map(|group| *group)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        format!(
            "{kind}: available by its own report ({}){others}",
            figures.join("; ")
        )
    };
    View {
        state: State::Available,
        why,
        expires_at,
        budget_left,
        figures,
        cooldown: false,
    }
}

/// `service._hold_on`: the quota hold that applies to a run of `model` (else the runtime's
/// default), the longest standing of those that match. With neither, any model's hold matches.
fn hold_on<'a>(
    runtime: &str,
    model: Option<&str>,
    holds: &'a [Hold],
    now: f64,
    default: Option<&str>,
) -> Option<&'a Hold> {
    let running = model
        .filter(|name| !name.is_empty())
        .or_else(|| default.filter(|name| !name.is_empty()));
    let mut found: Option<&Hold> = None;
    for hold in holds.iter().filter(|hold| hold.runtime == runtime) {
        let matches = match (hold.model.as_deref(), running) {
            (Some(held), Some(running)) => held == running,
            _ => true,
        };
        if hold.until > now && matches && found.is_none_or(|kept| hold.until > kept.until) {
            found = Some(hold);
        }
    }
    found
}

/// `service._view`: the report's view with the record's quota hold laid over it.
pub fn view(
    reading: &Reading,
    runtime: &str,
    model: Option<&str>,
    holds: &[Hold],
    now: f64,
    default: Option<&str>,
) -> View {
    let mut seen = report_view(reading, model, now);
    let Some(hold) = hold_on(runtime, model, holds, now, default) else {
        return seen;
    };
    let mut why = if hold.why.is_empty() {
        format!("{}: held after a quota failure", reading.name)
    } else {
        hold.why.clone()
    };
    if let Some(model) = hold.model.as_deref().filter(|name| !name.is_empty()) {
        why.push_str(&format!(" (model {model})"));
    }
    why.push_str(&format!(", held until {} from now", span(hold.until - now)));
    if seen.state == State::Exhausted {
        seen.why = format!("{}; {why}", seen.why);
        seen.expires_at = seen.expires_at.map(|at| {
            if hold.until > at.value {
                Num::float(hold.until)
            } else {
                at
            }
        });
        return seen;
    }
    View {
        state: State::Exhausted,
        why,
        expires_at: Some(Num::float(hold.until)),
        budget_left: None,
        figures: seen.figures,
        cooldown: (hold.until - hold.since - COOLDOWN).abs() < 1.0,
    }
}
