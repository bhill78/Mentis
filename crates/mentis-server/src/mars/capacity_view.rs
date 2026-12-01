//! `GET /api/capacity` (`mentis/web/__init__.py`, "/api/capacity"): how much of each runtime is
//! left, where the runtime says so, read from what the server's own MARS answers: the local node,
//! as Python asks it through the relay.
//!
//! NOT ESTABLISHED IS NOT ZERO: a reading that established nothing says why in `why_not`. Windows
//! are not blended, each says its `group` where it has one, and only windows still in their reset
//! period are listed.

use mentis_ops::working::LocalTime;
use mentis_record::pyjson::{self, Py};
use serde_json::Value;

use super::{NodeOffer, capacity};

/// The answer for what one node offers, as of `now`. `zone` words a reset instant.
pub fn view(offer: &NodeOffer, now: f64, zone: &dyn LocalTime) -> Py {
    let mut out: Vec<(String, Py)> = Vec::new();
    for backend in &offer.backends {
        // PRESENT MEANS MARS CAN RUN IT NOW.
        if !backend.get("available").is_some_and(truthy) {
            continue;
        }
        let Some(kind) = backend.get("id").and_then(Value::as_str) else {
            continue;
        };
        let entry = offer.capacity.get(kind);
        let reading = capacity::reading(kind, kind, entry, None, now);
        // A pending entry says nothing yet, whatever figures stand beside it.
        let said = entry
            .filter(|entry| entry.is_object() && entry.get("pending") != Some(&Value::Bool(true)));
        let plan = said
            .and_then(|entry| entry.get("plan"))
            .and_then(Value::as_str)
            .filter(|plan| !plan.is_empty());
        let local = said
            .and_then(|entry| entry.get("local"))
            .filter(|local| local.is_object());
        let established = !reading.windows.is_empty() || plan.is_some();
        let live: Vec<&capacity::Window> = reading
            .windows
            .iter()
            .filter(|window| {
                window
                    .resets_at
                    .as_ref()
                    .is_none_or(|resets| now < resets.value)
            })
            .collect();
        let mut why_not = (!established).then(|| {
            reading
                .notes
                .first()
                .cloned()
                .unwrap_or_else(|| "this runtime reports no capacity".to_owned())
        });
        if !reading.windows.is_empty() && live.is_empty() {
            // Every window here states its reset: one without it would still be live.
            let last = reading
                .windows
                .iter()
                .filter_map(|window| window.resets_at.as_ref().map(|resets| resets.value))
                .fold(f64::MIN, f64::max);
            let at = zone.civil(last.floor() as i64);
            why_not = Some(format!(
                "the last reading's window(s) reset at {:04}-{:02}-{:02} {:02}:{:02}; no newer \
                 reading",
                at.year, at.month, at.day, at.hour, at.minute
            ));
        }
        if local.is_some() {
            why_not = None;
        }
        let windows = live
            .iter()
            .map(|window| {
                pyjson::dict([
                    ("label", Py::str(&window.label)),
                    ("used_fraction", window.used.map_or(Py::None, Py::Float)),
                    (
                        "resets_at",
                        window
                            .resets_at
                            .as_ref()
                            .map_or(Py::None, |resets| resets.py.clone()),
                    ),
                    ("group", Py::opt_str(window.group.as_deref())),
                ])
            })
            .collect();
        let mut row = pyjson::dict([
            ("established", Py::Bool(established)),
            ("plan", Py::opt_str(plan)),
            ("why_not", why_not.map_or(Py::None, Py::Str)),
            ("observed_at", Py::Float(reading.observed_at)),
            ("windows", Py::List(windows)),
            (
                "model_groups",
                Py::Dict(
                    reading
                        .model_groups
                        .iter()
                        .map(|(model, group)| (model.clone(), Py::str(group)))
                        .collect(),
                ),
            ),
        ]);
        // Local model servers' own report: resources, not quota, so it never becomes a window.
        if let Some(local) = local.and_then(|local| pyjson::loads(&local.to_string())) {
            row.set("local", local);
        }
        out.retain(|(held, _)| held != kind);
        out.push((kind.to_owned(), row));
    }
    pyjson::dict([("capacity", Py::Dict(out))])
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}
