//! `GET /api/execution`'s answer (`web/__init__.py`, "WHAT THIS MACHINE CAN ACTUALLY RUN"): each
//! runtime MARS's catalogue lists, as `MentisService.runtimes_discover` reads it, with its models
//! (`models_list`), the execution modes its contract declares (`execution.mode.catalogue` over
//! `runtime_contract`) and the notice the owner acknowledges before unrestricted host execution.
//!
//! Pure: the catalogue (`_mars/backends`' `backends`, as held by the front) and the capacity
//! answer already held (never asked for here, as `capacity_view` without `fresh`) come in; the
//! body goes out. Reused: [`mentis_ops::capabilities::NAMES`] (`types.Capability`),
//! [`super::capacity::reading`] / [`super::capacity::view`] (`service._reading` / `_view`, no quota
//! holds: the route passes none), [`super::mode::NOTICE_ID`], [`super::evidence::json_to_py`].

use mentis_ops::pyjson::{Py, dict};
use serde_json::Value;

use super::capacity::{self, State};
use super::evidence::json_to_py;
use super::mode::{CONTAINER, NOTICE_ID, NOTICE_TEXT, SANDBOXED, UNRESTRICTED_HOST};

const MODES: [&str; 3] = [SANDBOXED, UNRESTRICTED_HOST, CONTAINER];
/// `runtime_contract.STATES`.
const CONTRACT_STATES: [&str; 4] = [
    "supported",
    "unsupported",
    "temporarily-unavailable",
    "not-yet-verified",
];
/// `execution.mode.STATES`: a state outside these is read as unverified.
const MODE_STATES: [&str; 4] = [
    "supported",
    "unsupported",
    "temporarily-unavailable",
    "unverified",
];

/// The whole answer. `backends` is the held catalogue (`svc._backends()`), `capacity` the capacity
/// answer already held, if any, `workspace` the server's (`st.workspace`).
pub fn execution(backends: &[Value], capacity: Option<&Value>, workspace: &str, now: f64) -> Py {
    let runtimes = backends
        .iter()
        .map(|backend| runtime_row(backends, backend, capacity, now))
        .collect();
    dict([
        ("runtimes", Py::List(runtimes)),
        ("workspace", Py::str(workspace)),
        (
            "unrestricted_host_notice",
            dict([("id", Py::str(NOTICE_ID)), ("text", Py::str(NOTICE_TEXT))]),
        ),
    ])
}

fn runtime_row(backends: &[Value], backend: &Value, capacity: Option<&Value>, now: f64) -> Py {
    let kind = backend.get("id").cloned().unwrap_or(Value::Null);
    let kind_text = py_str(&kind);
    let present = truthy(backend.get("available"));
    let catalogue = backend.get("modelCatalogue").filter(|c| truthy(Some(c)));
    let version = backend
        .get("version")
        .filter(|v| truthy(Some(v)))
        .map_or(Py::None, json_to_py);
    let mut row = dict([
        ("kind", json_to_py(&kind)),
        ("present", Py::Bool(present)),
        ("version", version),
        (
            "capabilities",
            Py::List(capabilities(backend).into_iter().map(Py::str).collect()),
        ),
        (
            "notes",
            Py::List(notes(backend).into_iter().map(Py::str).collect()),
        ),
        ("models", Py::List(Vec::new())),
        (
            "models_partial_why",
            match catalogue {
                Some(c) if c.get("complete") == Some(&Value::Bool(false)) => {
                    c.get("why").map_or(Py::None, json_to_py)
                }
                _ => Py::None,
            },
        ),
        (
            "execution_modes",
            modes_catalogue(contract_modes(backend_of(backends, &kind_text), &kind_text, capacity, now).as_ref()),
        ),
    ]);
    if present {
        match models_list(backends, &kind_text) {
            Ok(models) => row.set("models", Py::List(models)),
            Err(why) => row.set("models_why_not", Py::str(why)),
        }
    }
    row
}

/// `svc._backend(runtime)`: the first backend with that id.
fn backend_of<'a>(backends: &'a [Value], runtime: &str) -> Option<&'a Value> {
    backends
        .iter()
        .find(|b| b.get("id").and_then(Value::as_str) == Some(runtime))
}

/// `runtimes_discover`'s capability set, sorted (`sorted(c.value ...)`).
fn capabilities(backend: &Value) -> Vec<String> {
    let mut caps: Vec<&str> = vec!["discover", "invoke_headless"];
    let mcp = backend.get("supports").and_then(|s| s.get("mcp"));
    let stdio = match mcp {
        Some(Value::String(text)) => text.contains("stdio"),
        Some(Value::Array(items)) => items.iter().any(|i| i.as_str() == Some("stdio")),
        Some(Value::Object(items)) => items.contains_key("stdio"),
        _ => false,
    };
    if stdio {
        caps.push("call_mentis_tools");
    }
    if !listed_models(backend).is_empty() {
        caps.extend(["list_models", "request_model"]);
    }
    if truthy(backend.get("efforts")) {
        caps.push("request_effort");
    }
    for name in backend
        .get("capabilities")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if let Some(known) = mentis_ops::capabilities::NAMES.iter().find(|n| **n == name) {
            caps.push(known);
        }
    }
    caps.sort_unstable();
    caps.dedup();
    caps.into_iter().map(str::to_owned).collect()
}

/// `runtimes_discover`'s notes: what MARS knows of it, what it lacks, and why it is not available.
fn notes(backend: &Value) -> Vec<String> {
    let kind = backend
        .get("kind")
        .filter(|k| truthy(Some(k)))
        .map_or_else(|| "unknown kind".to_owned(), py_str);
    let mut out = vec![format!("MARS backend ({kind})")];
    let lacks: Vec<(String, Option<&Value>)> = match backend.get("lacks") {
        Some(Value::Object(items)) => items.iter().map(|(k, v)| (k.clone(), Some(v))).collect(),
        Some(Value::Array(items)) => items.iter().map(|i| (py_str(i), None)).collect(),
        // A string iterates by character, as Python's `for x in raw_lacks` does.
        Some(Value::String(text)) => text.chars().map(|c| (c.to_string(), None)).collect(),
        _ => Vec::new(),
    };
    for (name, why) in lacks {
        match why.filter(|w| truthy(Some(w))) {
            Some(why) => out.push(format!("lacks {name}: {}", py_str(why))),
            None => out.push(format!("lacks {name}")),
        }
    }
    if !truthy(backend.get("available")) {
        let reason = backend
            .get("reason")
            .filter(|r| truthy(Some(r)))
            .map_or_else(|| "MARS gave no reason".to_owned(), py_str);
        out.push(format!("not available: {reason}"));
    }
    out
}

/// `_listed_models`: MARS's two lists merged by exact id, in first-seen order.
fn listed_models(backend: &Value) -> Vec<(String, serde_json::Map<String, Value>)> {
    let mut listed: Vec<(String, serde_json::Map<String, Value>)> = Vec::new();
    let mut put = |slug: String, fields: serde_json::Map<String, Value>, merge: bool| {
        match listed.iter_mut().find(|(s, _)| *s == slug) {
            Some((_, kept)) if merge => kept.extend(fields),
            Some((_, kept)) => *kept = fields,
            None => listed.push((slug, fields)),
        }
    };
    for m in backend
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match m {
            Value::Object(fields) => {
                if let Some(slug) = fields.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    put(slug.to_owned(), fields.clone(), false);
                }
            }
            Value::String(slug) if !slug.is_empty() => {
                let mut fields = serde_json::Map::new();
                fields.insert("id".into(), Value::String(slug.clone()));
                put(slug.clone(), fields, false);
            }
            _ => {}
        }
    }
    for m in backend
        .get("modelCatalogue")
        .and_then(|c| c.get("models"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Value::Object(fields) = m
            && let Some(slug) = fields.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())
        {
            put(slug.to_owned(), fields.clone(), true);
        }
    }
    listed
}

/// `models_list(runtime)` as the picker's rows, or the `models_why_not` it is caught as.
fn models_list(backends: &[Value], runtime: &str) -> Result<Vec<Py>, String> {
    let Some(b) = backend_of(backends, runtime) else {
        return Err(format!("RuntimeNotPresent: unknown runtime: {runtime}"));
    };
    let listed = listed_models(b);
    let cat = b.get("modelCatalogue").filter(|c| truthy(Some(c)));
    if listed.is_empty() {
        let note = cat
            .and_then(|c| c.get("why"))
            .filter(|w| truthy(Some(w)))
            .map_or_else(|| "MARS lists no models for this backend".to_owned(), py_str);
        return Err(format!(
            "Unsupported: {runtime} does not support list_models ({note})"
        ));
    }
    let efforts: Vec<Py> = b
        .get("efforts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|e| Py::str(py_str(e)))
        .collect();
    let names = b.get("modelNames").and_then(Value::as_object);
    let providers = b.get("modelProviders").and_then(Value::as_object);
    // `legacy`: the plain list by id; a later duplicate wins, as a dict comprehension keeps it.
    let mut legacy: Vec<(String, &Value)> = Vec::new();
    for m in b.get("models").and_then(Value::as_array).into_iter().flatten() {
        let id = match m {
            Value::Object(fields) => fields.get("id").map(py_key),
            other => Some(py_key(other)),
        };
        if let Some(id) = id {
            match legacy.iter_mut().find(|(k, _)| *k == id) {
                Some((_, kept)) => *kept = m,
                None => legacy.push((id, m)),
            }
        }
    }
    let models_from = b.get("modelsFrom");
    let mut out = Vec::new();
    for (slug, mut details) in listed {
        let m = legacy.iter().find(|(k, _)| *k == slug).map(|(_, m)| *m);
        let old = m.is_some() && runtime != "local";
        if old {
            let prior = m.and_then(Value::as_object);
            let aliases = prior
                .and_then(|p| p.get("aliases"))
                .filter(|a| truthy(Some(a)))
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new()));
            details.insert("aliases".into(), aliases);
            let catalogue = match prior.and_then(|p| p.get("catalogue")) {
                Some(said) => said.clone(),
                None => models_from.cloned().unwrap_or(Value::Null),
            };
            details.insert("catalogue".into(), catalogue);
        } else if !details.contains_key("catalogue") {
            let source = models_from
                .filter(|f| truthy(Some(f)))
                .or_else(|| cat.and_then(|c| c.get("source")))
                .cloned()
                .unwrap_or(Value::Null);
            details.insert("catalogue".into(), source);
        }
        let get = |name: &str| details.get(name).map_or(Py::None, json_to_py);
        let model_efforts = if old || cat.is_none() {
            efforts.clone()
        } else {
            list_of(details.get("efforts"))
        };
        let display = m
            .and_then(|m| m.get("name"))
            .filter(|n| truthy(Some(n)))
            .or_else(|| names.and_then(|n| n.get(&slug)).filter(|n| truthy(Some(n))))
            .or_else(|| {
                (!old)
                    .then(|| details.get("displayName"))
                    .flatten()
                    .filter(|n| truthy(Some(n)))
            });
        let presence = details.get("presence").and_then(Value::as_str);
        let tools = details
            .get("capabilities")
            .filter(|c| truthy(Some(c)))
            .and_then(|c| c.get("tools"))
            .and_then(Value::as_str)
            .filter(|t| matches!(*t, "supported" | "unsupported"));
        out.push(dict([
            ("slug", Py::str(&slug)),
            ("name", display.map_or_else(|| Py::str(&slug), json_to_py)),
            ("efforts", Py::List(model_efforts)),
            ("default_effort", if old { Py::None } else { get("defaultEffort") }),
            ("context_window", if old { Py::None } else { get("contextWindow") }),
            (
                "locality",
                if old {
                    Py::str("unknown")
                } else {
                    details
                        .get("locality")
                        .filter(|l| truthy(Some(l)))
                        .map_or_else(|| Py::str("unknown"), json_to_py)
                },
            ),
            (
                "provider",
                providers.and_then(|p| p.get(&slug)).map_or(Py::None, json_to_py),
            ),
            ("aliases", Py::List(list_of(details.get("aliases")))),
            ("catalogue", get("catalogue")),
            (
                "state",
                Py::str(
                    presence
                        .filter(|p| matches!(*p, "loaded" | "installed" | "unavailable"))
                        .unwrap_or("unknown"),
                ),
            ),
            ("status", get("status")),
            ("status_why", get("statusWhy")),
            ("tools", Py::str(tools.unwrap_or("unknown"))),
        ]));
    }
    Ok(out)
}

/// The runtime's contract `execution_modes` as `runtime_contract(runtime)` lays them out
/// (`of_backend`, then `with_quota` from the capacity already held), or None when MARS declares
/// none (`modes_of`).
fn contract_modes(
    backend: Option<&Value>,
    runtime: &str,
    capacity: Option<&Value>,
    now: f64,
) -> Option<Value> {
    let raw = backend
        .and_then(|b| b.get("contract"))
        .filter(|c| c.as_object().is_some_and(|c| !c.is_empty()));
    let mut modes = raw.and_then(|r| r.get("execution_modes")).filter(|m| m.is_object())?.clone();
    let availability = raw
        .and_then(|r| r.get("availability"))
        .filter(|a| a.get("state").and_then(Value::as_str).is_some_and(|s| CONTRACT_STATES.contains(&s)));
    let unavailable_why = match availability {
        Some(a) => (a.get("state").and_then(Value::as_str) == Some("temporarily-unavailable")).then(|| {
            a.get("why")
                .filter(|w| truthy(Some(w)))
                .map_or_else(|| "the runtime cannot take work now".to_owned(), py_str)
        }),
        None if truthy(backend.and_then(|b| b.get("available"))) => None,
        None => Some(
            backend
                .and_then(|b| b.get("reason"))
                .filter(|r| truthy(Some(r)))
                .map_or_else(|| "MARS lists it unavailable".to_owned(), py_str),
        ),
    };
    if let Some(why) = unavailable_why {
        modes_unavailable(&mut modes, &why);
    }
    // `with_quota`: an exhausted capacity view makes every supported mode unavailable too.
    let report = capacity.filter(|c| c.is_object());
    let why_none = report
        .is_none()
        .then_some("no capacity report is held yet, and this judgement does not ask MARS for one");
    let reading = capacity::reading(runtime, runtime, report.and_then(|r| r.get(runtime)), why_none, now);
    let view = capacity::view(&reading, runtime, None, &[], now, None);
    if view.state == State::Exhausted {
        let why = if view.why.is_empty() {
            "exhausted by its own report".to_owned()
        } else {
            view.why
        };
        modes_unavailable(&mut modes, &why);
    }
    modes.get("modes").filter(|m| m.is_object())?;
    Some(modes)
}

/// `runtime_contract.modes_unavailable`: every SUPPORTED mode made temporarily unavailable.
fn modes_unavailable(modes: &mut Value, why: &str) {
    let Some(each) = modes.get_mut("modes").and_then(Value::as_object_mut) else {
        return;
    };
    for mode in each.values_mut() {
        if let Some(fields) = mode.as_object_mut()
            && fields.get("state").and_then(Value::as_str) == Some("supported")
        {
            fields.insert("state".into(), Value::String("temporarily-unavailable".into()));
            fields.insert("why".into(), Value::String(why.to_owned()));
        }
    }
}

/// `execution.mode.catalogue(contract)`.
fn modes_catalogue(modes: Option<&Value>) -> Py {
    let Some(m) = modes else {
        let why = "MARS did not report this runtime's execution modes";
        return dict([
            ("default", Py::None),
            (
                "modes",
                Py::Dict(
                    MODES
                        .iter()
                        .map(|mode| {
                            (
                                (*mode).to_owned(),
                                dict([
                                    (
                                        "state",
                                        Py::str(if *mode == CONTAINER { "unsupported" } else { "unverified" }),
                                    ),
                                    ("mechanism", Py::None),
                                    ("permission_enforcement", Py::str("Not reported.")),
                                    ("why", Py::str(why)),
                                ]),
                            )
                        })
                        .collect(),
                ),
            ),
        ]);
    };
    let each = m.get("modes");
    dict([
        ("default", m.get("default").map_or(Py::None, json_to_py)),
        (
            "modes",
            Py::Dict(
                MODES
                    .iter()
                    .map(|mode| {
                        let fact = each.and_then(|e| e.get(*mode)).filter(|f| truthy(Some(f)));
                        let field = |name: &str| fact.and_then(|f| f.get(name));
                        let state = field("state")
                            .and_then(Value::as_str)
                            .filter(|s| MODE_STATES.contains(s))
                            .unwrap_or("unverified");
                        (
                            (*mode).to_owned(),
                            dict([
                                ("state", Py::str(state)),
                                ("mechanism", field("mechanism").map_or(Py::None, json_to_py)),
                                (
                                    "permission_enforcement",
                                    field("permission_enforcement")
                                        .filter(|p| truthy(Some(p)))
                                        .map_or_else(|| Py::str("Not reported."), json_to_py),
                                ),
                                ("why", field("why").map_or(Py::None, json_to_py)),
                            ]),
                        )
                    })
                    .collect(),
            ),
        ),
    ])
}

/// `list(x or [])` of a JSON value: a list's items, a string's characters, an object's keys.
fn list_of(value: Option<&Value>) -> Vec<Py> {
    match value {
        Some(Value::Array(items)) => items.iter().map(json_to_py).collect(),
        Some(Value::String(text)) => text.chars().map(|c| Py::str(c.to_string())).collect(),
        Some(Value::Object(items)) => items.keys().map(Py::str).collect(),
        _ => Vec::new(),
    }
}

/// A JSON value as a dict key for `legacy`, matched only against string slugs.
fn py_key(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        // Never equal to a listed slug (those are non-empty strings).
        _ => String::new(),
    }
}

/// Python's `str()` of a JSON value, for the words built from it.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => match json_to_py(other) {
            Py::Int(digits) => digits,
            Py::Float(f) => mentis_ops::pyjson::float_repr(f),
            _ => other.to_string(),
        },
    }
}

/// Python's truthiness of a JSON value; absent is false.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(t)) => !t.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_runtime_without_a_contract_is_every_mode_unverified_and_container_unsupported() {
        let body = execution(&[json!({"id": "x", "available": false})], None, "/w", 0.0).dumps();
        assert!(body.contains("\"container\": {\"state\": \"unsupported\""), "{body}");
        assert!(body.contains("\"notes\": [\"MARS backend (unknown kind)\", \"not available: MARS gave no reason\"]"), "{body}");
        assert!(!body.contains("models_why_not"), "{body}");
    }

    #[test]
    fn an_exhausted_report_makes_supported_modes_unavailable() {
        let backend = json!({"id": "c", "available": true, "models": ["m"], "contract": {"execution_modes": {
            "default": "sandboxed", "modes": {"sandboxed": {"state": "supported"}}}}});
        let report = json!({"c": {"windows": [{"label": "5h", "usedFraction": 1.0}]}});
        let body = execution(&[backend], Some(&report), "/w", 0.0).dumps();
        assert!(body.contains("\"sandboxed\": {\"state\": \"temporarily-unavailable\""), "{body}");
    }
}
