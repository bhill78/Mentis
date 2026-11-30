//! Pure node-then-runtime placement for native dispatch.
//!
//! MARS reports one catalogue and one capacity answer per execution node.  Those reports must not
//! be flattened: the same runtime name can exist on several nodes with different credentials,
//! capabilities and capacity.  This module first chooses an eligible node, then chooses a runtime
//! from that node.  Model/effort suitability remains the next layer of selection.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use super::model;
use super::{NodeOffer, Placement};

const KNOWN_CAPABILITIES: [&str; 18] = [
    "build_ui",
    "call_mentis_tools",
    "deliver_at_start",
    "deliver_to_live",
    "discover",
    "drive_browser",
    "invoke_headless",
    "isolate_from_machine_config",
    "list_models",
    "observe_actual_effort",
    "observe_actual_model",
    "observe_capacity",
    "reach_local_models",
    "request_effort",
    "request_model",
    "resume",
    "session_identity",
    "write_unattended",
];

/// Python's two requirements that may be tried when MARS has established neither support nor lack.
const TRIABLE: [&str; 2] = ["build_ui", "drive_browser"];
/// A runtime in this set participates only when the request names it.
pub(crate) const NAMED_ONLY: [&str; 1] = ["gemini"];

#[derive(Clone, Debug, Default)]
pub struct Request {
    /// An owner-fixed node.  A named node is never substituted.
    pub node: Option<String>,
    /// A fixed runtime.  It may still be placed on any eligible node unless `node` is fixed too.
    pub runtime: Option<String>,
    pub requires: Vec<String>,
    /// Runtime that authored reviewed work.  Avoided only when another eligible runtime exists.
    pub avoid_runtime: Option<String>,
    /// A Participant's standing default. It binds only when an eligible, non-exhausted placement
    /// can take this work now; otherwise ordinary automatic selection continues.
    pub preferred_runtime: Option<String>,
    pub preference_basis: Option<String>,
    /// Existing `runtime-bound` act when this is a previously resolved participant default.
    pub preference_existing_binding: Option<String>,
    /// Exact prior placement for continuity.  A stale generation is intentionally ignored.
    pub prefer: Option<Placement>,
    /// Process-local selection ordinals, keyed by `node\0runtime`; lower is older.
    pub last_selected: BTreeMap<String, u64>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub need: Option<model::Need>,
    pub standing: Vec<Value>,
    pub holds: Vec<super::quota::Hold>,
    pub auth_holds: Vec<super::auth::Hold>,
    pub exploratory: bool,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Decision {
    pub placement: Placement,
    /// Stable, bounded evidence suitable for `selection_inputs`.
    pub considered: Vec<Considered>,
    pub because: Vec<String>,
    pub preferred_runtime: Option<String>,
    pub preferred_used: bool,
    pub model: Option<model::Decision>,
}

#[derive(Clone, Debug, Default)]
pub struct History {
    state: Arc<Mutex<HistoryState>>,
}

#[derive(Debug, Default)]
struct HistoryState {
    ordinal: u64,
    selected: BTreeMap<String, u64>,
}

impl History {
    /// Select and advance the process-local least-recent choice under one lock, so concurrent
    /// dispatches cannot all observe the same previous ordinal.
    pub fn select(&self, offers: &[NodeOffer], request: &Request) -> Result<Decision, String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut request = request.clone();
        request.last_selected = state.selected.clone();
        let decision = select(offers, &request)?;
        state.ordinal = state.ordinal.saturating_add(1);
        let ordinal = state.ordinal;
        state.selected.insert(
            format!(
                "{}\0{}",
                decision.placement.node, decision.placement.runtime
            ),
            ordinal,
        );
        Ok(decision)
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Considered {
    pub node: String,
    pub runtime: String,
    pub outcome: &'static str,
    pub why: String,
    pub capacity: &'static str,
}

#[derive(Clone, Debug)]
struct Candidate {
    node_order: usize,
    runtime_order: usize,
    generation: u64,
    node: String,
    runtime: String,
    capacity: Capacity,
    model: Option<model::Decision>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Capacity {
    Available,
    Unknown,
    Exhausted,
}

impl Capacity {
    fn word(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Unknown => "unknown",
            Self::Exhausted => "exhausted",
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Available => 0,
            Self::Unknown => 1,
            Self::Exhausted => 2,
        }
    }
}

fn text_set(value: Option<&Value>) -> BTreeSet<&str> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn eligibility(backend: &Value, requires: &[String]) -> Result<bool, String> {
    let runtime = backend
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("(unnamed)");
    let mut declared = text_set(backend.get("capabilities"));
    let mcp = backend
        .get("supports")
        .and_then(|v| v.get("mcp"))
        .and_then(Value::as_array);
    if mcp.is_some_and(|items| items.iter().any(|item| item.as_str() == Some("stdio"))) {
        declared.insert("call_mentis_tools");
    }
    let lacks = backend.get("lacks");
    for need in requires {
        if declared.contains(need.as_str()) {
            continue;
        }
        let known_lack = match lacks {
            Some(Value::Object(items)) => items.contains_key(need),
            Some(Value::Array(items)) => items.iter().any(|item| item.as_str() == Some(need)),
            _ => false,
        };
        if known_lack {
            return Ok(false);
        }
        if !KNOWN_CAPABILITIES.contains(&need.as_str()) {
            return Err(format!(
                "{need:?} is not a capability any runtime can declare"
            ));
        }
        if !TRIABLE.contains(&need.as_str()) {
            return Ok(false);
        }
    }
    if runtime.is_empty() {
        return Err("MARS advertised a runtime with no id".into());
    }
    Ok(true)
}

fn capacity(offer: &NodeOffer, runtime: &str) -> Capacity {
    let reading = offer.capacity.get(runtime);
    match reading.and_then(|v| v.get("state")).and_then(Value::as_str) {
        Some("exhausted") => Capacity::Exhausted,
        Some("available") => Capacity::Available,
        _ => capacity_windows(reading),
    }
}

/// The quota part of Python's `_report_view` before model placement. A shared full window
/// exhausts every model. With only grouped windows, the runtime is exhausted only when every
/// reported group is full; otherwise a model in an open group remains placeable.
fn capacity_windows(reading: Option<&Value>) -> Capacity {
    let Some(windows) = reading
        .and_then(|value| value.get("windows"))
        .and_then(Value::as_array)
    else {
        return Capacity::Unknown;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64());
    let live: Vec<(&Value, f64)> = windows
        .iter()
        .filter_map(|window| {
            let used = window.get("usedFraction").and_then(Value::as_f64)?;
            if !(0.0..=1.0).contains(&used) {
                return None;
            }
            if window
                .get("resetsAt")
                .and_then(Value::as_f64)
                .is_some_and(|reset| reset <= now)
            {
                return None;
            }
            Some((window, used))
        })
        .collect();
    if live.is_empty() {
        return Capacity::Unknown;
    }

    let shared: Vec<f64> = live
        .iter()
        .filter(|(window, _)| window.get("group").is_none_or(Value::is_null))
        .map(|(_, used)| *used)
        .collect();
    if shared.iter().any(|used| *used >= 1.0) {
        return Capacity::Exhausted;
    }
    if !shared.is_empty() {
        return Capacity::Available;
    }

    let mut groups: BTreeMap<&str, bool> = BTreeMap::new();
    for (window, used) in &live {
        if let Some(group) = window.get("group").and_then(Value::as_str) {
            groups
                .entry(group)
                .and_modify(|full| *full |= *used >= 1.0)
                .or_insert(*used >= 1.0);
        }
    }
    if !groups.is_empty() && groups.values().all(|full| *full) {
        Capacity::Exhausted
    } else {
        Capacity::Available
    }
}

/// The linked node a request named: its id, or the one node whose label is that name.
fn named_node(offers: &[NodeOffer], named: &str) -> Result<String, String> {
    if offers.iter().any(|offer| offer.node == named) {
        return Ok(named.to_owned());
    }
    let labelled: Vec<&NodeOffer> = offers
        .iter()
        .filter(|offer| {
            offer
                .facts
                .as_ref()
                .and_then(|facts| facts.get("label"))
                .and_then(Value::as_str)
                == Some(named)
        })
        .collect();
    match labelled.as_slice() {
        [one] => Ok(one.node.clone()),
        [] => {
            let linked: Vec<String> = offers
                .iter()
                .map(|offer| {
                    match offer
                        .facts
                        .as_ref()
                        .and_then(|facts| facts.get("label"))
                        .and_then(Value::as_str)
                    {
                        Some(label) => format!("{} ({label})", offer.node),
                        None => offer.node.clone(),
                    }
                })
                .collect();
            Err(format!(
                "execution node {named} is not linked to this server now (linked: {})",
                if linked.is_empty() {
                    "none".to_owned()
                } else {
                    linked.join(", ")
                }
            ))
        }
        several => Err(format!(
            "execution node name {named} is the label of {} linked nodes ({}); name one by its id",
            several.len(),
            several
                .iter()
                .map(|offer| offer.node.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// The quota hold that keeps `runtime` out of an automatic selection: one on the whole runtime,
/// or on the model named. A named runtime is run as named.
fn quota_hold<'a>(request: &'a Request, runtime: &str) -> Option<&'a super::quota::Hold> {
    if request.runtime.is_some() {
        return None;
    }
    request.holds.iter().find(|hold| {
        hold.runtime == runtime
            && (hold.model.is_none()
                || request
                    .model
                    .as_ref()
                    .is_some_and(|model| hold.model.as_ref() == Some(model)))
    })
}

fn key(candidate: &Candidate) -> String {
    format!("{}\0{}", candidate.node, candidate.runtime)
}

fn same_placement(candidate: &Candidate, placement: &Placement) -> bool {
    candidate.node == placement.node
        && candidate.runtime == placement.runtime
        && candidate.generation == placement.generation
}

/// Choose an execution node and only then a runtime from that node.
///
/// Catalogue availability is authoritative.  Capacity excludes automatic choices but cannot
/// override an explicit runtime/node request; when every placement for a named runtime is
/// exhausted, the oldest one is retained and the disclosure is recorded.
pub fn select(offers: &[NodeOffer], request: &Request) -> Result<Decision, String> {
    let mut considered = Vec::new();
    let mut candidates = Vec::new();
    // A NAMED NODE IS THAT NODE OR A REFUSAL: resolved once, by its id or by the label it gave when
    // it linked, and never widened to another node afterwards.
    let fixed_node = request
        .node
        .as_deref()
        .map(|named| named_node(offers, named))
        .transpose()?;
    for (node_order, offer) in offers.iter().enumerate() {
        if fixed_node
            .as_deref()
            .is_some_and(|node| node != offer.node)
        {
            continue;
        }
        if let Some(error) = &offer.backends_error {
            considered.push(Considered {
                node: offer.node.clone(),
                runtime: "(node)".into(),
                outcome: "excluded",
                why: format!("node catalogue unreachable: {error}"),
                capacity: "unknown",
            });
            continue;
        }
        for (runtime_order, backend) in offer.backends.iter().enumerate() {
            let Some(runtime) = backend.get("id").and_then(Value::as_str) else {
                continue;
            };
            let cap = capacity(offer, runtime);
            let mut exclude = None;
            if backend.get("available") != Some(&Value::Bool(true)) {
                let reason = backend.get("reason").and_then(Value::as_str);
                exclude = Some(match reason {
                    Some(r) => format!("MARS lists it unavailable: {r}"),
                    None => "MARS lists it unavailable".to_owned(),
                });
            } else if request
                .runtime
                .as_deref()
                .is_some_and(|asked| asked != runtime)
            {
                exclude = Some("a different runtime was named".to_owned());
            } else if backend.get("authenticated") == Some(&Value::Bool(false)) {
                exclude = Some("the runtime is not signed in, by MARS's own report".to_owned());
            } else if request.runtime.is_none()
                && request.preferred_runtime.as_deref() != Some(runtime)
                && NAMED_ONLY.contains(&runtime)
            {
                exclude = Some("this runtime runs only when named".to_owned());
            } else if let Some(hold) = quota_hold(request, runtime) {
                exclude = Some(format!(
                    "a recorded quota failure holds this runtime or named model: {}",
                    hold.why
                ));
            } else if backend.get("authenticated") != Some(&Value::Bool(true))
                && request.auth_holds.iter().any(|hold| {
                    hold.node == offer.node && hold.runtime == runtime
                })
            {
                // HELD UNTIL READINESS CHANGES, NAMED OR NOT: the last run here ended on MARS's
                // own authentication failure. A named runtime is refused with this reason, never
                // started to fail the same way and never replaced by another. The hold ends with a
                // later success, its cooldown, or the runtime reporting itself signed in.
                exclude = Some(format!(
                    "a recorded authentication failure holds this runtime on node {}",
                    offer.node
                ));
            } else if !eligibility(backend, &request.requires)? {
                exclude = Some("the runtime does not meet every required capability".to_owned());
            }
            if let Some(why) = exclude {
                considered.push(Considered {
                    node: offer.node.clone(),
                    runtime: runtime.to_owned(),
                    outcome: "excluded",
                    why,
                    capacity: cap.word(),
                });
                continue;
            }
            let model = if let Some(need) = request.need.as_ref() {
                if request.model.is_some()
                    && request.runtime.is_none()
                    && !model::candidates_of(backend).iter().any(|candidate| {
                        candidate.model.as_deref() == request.model.as_deref()
                            || candidate
                                .aliases
                                .iter()
                                .any(|alias| Some(alias.as_str()) == request.model.as_deref())
                    })
                {
                    considered.push(Considered {
                        node: offer.node.clone(),
                        runtime: runtime.to_owned(),
                        outcome: "excluded",
                        why: "the named model is not in this runtime's catalogue".into(),
                        capacity: cap.word(),
                    });
                    continue;
                }
                let held_models: Vec<String> =
                    if request.runtime.is_none() && request.model.is_none() {
                        request
                            .holds
                            .iter()
                            .filter(|hold| hold.runtime == runtime)
                            .filter_map(|hold| hold.model.clone())
                            .collect()
                    } else {
                        Vec::new()
                    };
                match model::select_with_holds(
                    backend,
                    &request.standing,
                    &model::Request {
                        need: need.clone(),
                        model: request.model.clone(),
                        effort: request.effort.clone(),
                        runtime_named: request.runtime.as_deref() == Some(runtime),
                        exploratory: request.exploratory,
                    },
                    &held_models,
                ) {
                    Ok(decision) => Some(decision),
                    Err(error) if request.runtime.as_deref() == Some(runtime) => {
                        return Err(error);
                    }
                    Err(error) => {
                        considered.push(Considered {
                            node: offer.node.clone(),
                            runtime: runtime.to_owned(),
                            outcome: "excluded",
                            why: error,
                            capacity: cap.word(),
                        });
                        continue;
                    }
                }
            } else {
                None
            };
            candidates.push(Candidate {
                node_order,
                runtime_order,
                generation: offer.generation,
                node: offer.node.clone(),
                runtime: runtime.to_owned(),
                capacity: cap,
                model,
            });
        }
    }

    if candidates.is_empty() {
        let base = match (&fixed_node, &request.runtime) {
            (Some(node), Some(runtime)) => {
                format!("execution node {node} offers no eligible available runtime {runtime}")
            }
            (Some(node), None) => format!("execution node {node} offers no eligible runtime"),
            (None, Some(runtime)) => {
                format!("no execution node offers eligible available runtime {runtime}")
            }
            (None, None) => "no execution node offers an eligible available runtime".into(),
        };
        let mut reasons: Vec<String> = Vec::new();
        for item in &considered {
            if item.outcome == "excluded" && !item.why.contains("a different runtime was named") {
                let note = if item.runtime == "(node)" {
                    format!("node {}: {}", item.node, item.why)
                } else {
                    format!("{} on node {}: {}", item.runtime, item.node, item.why)
                };
                if !reasons.contains(&note) {
                    reasons.push(note);
                }
            }
        }
        if reasons.is_empty() {
            return Err(base);
        }
        return Err(format!("{base}: {}", reasons.join("; ")));
    }

    let mut because = Vec::new();
    let open: Vec<Candidate> = candidates
        .iter()
        .filter(|candidate| candidate.capacity != Capacity::Exhausted)
        .cloned()
        .collect();
    if !open.is_empty() {
        candidates = open;
    } else if request.runtime.is_some() {
        because.push(
            "every placement of the named runtime is exhausted; run as named, not substituted"
                .into(),
        );
    } else {
        return Err("every eligible execution-node runtime is exhausted".into());
    }

    let mut preferred_used = false;
    if let Some(preferred) = request.preferred_runtime.as_deref() {
        let preferred_candidates: Vec<Candidate> = candidates
            .iter()
            .filter(|candidate| candidate.runtime == preferred)
            .cloned()
            .collect();
        if preferred_candidates.is_empty() {
            because.push(format!(
                "participant default {preferred} could not take this work now; selection fell through"
            ));
        } else {
            candidates = preferred_candidates;
            preferred_used = true;
            because.push(format!(
                "participant default {preferred} is eligible and has capacity, so it binds"
            ));
        }
    }

    if let Some(avoid) = request.avoid_runtime.as_deref() {
        let separate: Vec<Candidate> = candidates
            .iter()
            .filter(|candidate| candidate.runtime != avoid)
            .cloned()
            .collect();
        if !separate.is_empty() {
            candidates = separate;
            because.push(format!(
                "review separation avoided runtime {avoid}, which authored the reviewed work"
            ));
        } else {
            because.push(format!(
                "review runtime {avoid} could not be avoided; no other eligible placement exists"
            ));
        }
    }

    if request.model.is_none() && request.need.is_some() {
        let category = |candidate: &Candidate| match candidate.model.as_ref() {
            Some(model) if request.exploratory && model.exploratory => 0,
            Some(model) if model.verdict.as_deref() == Some("established") => {
                if request.exploratory { 1 } else { 0 }
            }
            Some(_) => 2,
            None => 3,
        };
        let least = candidates
            .iter()
            .map(|candidate| {
                (
                    category(candidate),
                    candidate
                        .model
                        .as_ref()
                        .map_or((u8::MAX, i8::MAX, true, usize::MAX), |model| model.rank),
                )
            })
            .min()
            .expect("placement has candidates");
        let sufficient: Vec<Candidate> = candidates
            .iter()
            .filter(|candidate| {
                (
                    category(candidate),
                    candidate
                        .model
                        .as_ref()
                        .map_or((u8::MAX, i8::MAX, true, usize::MAX), |model| model.rank),
                ) == least
            })
            .cloned()
            .collect();
        if sufficient.len() < candidates.len() {
            because.push(
                "least sufficient native model/effort candidates retained before node choice"
                    .into(),
            );
            candidates = sufficient;
        }
    }

    let chosen = if let Some(prefer) = request.prefer.as_ref() {
        if let Some(candidate) = candidates
            .iter()
            .find(|candidate| same_placement(candidate, prefer))
        {
            because.push(format!(
                "continued on execution node {} runtime {}",
                candidate.node, candidate.runtime
            ));
            candidate.clone()
        } else {
            choose_node_then_runtime(&candidates, request, &mut because)
        }
    } else {
        choose_node_then_runtime(&candidates, request, &mut because)
    };

    for candidate in candidates {
        considered.push(Considered {
            node: candidate.node.clone(),
            runtime: candidate.runtime.clone(),
            outcome: if candidate.node == chosen.node && candidate.runtime == chosen.runtime {
                "selected"
            } else {
                "deferred"
            },
            why: if candidate.node == chosen.node && candidate.runtime == chosen.runtime {
                "chosen by native node-then-runtime placement".into()
            } else {
                "another eligible placement was chosen".into()
            },
            capacity: candidate.capacity.word(),
        });
    }
    Ok(Decision {
        placement: Placement {
            node: chosen.node,
            runtime: chosen.runtime,
            generation: chosen.generation,
        },
        considered,
        because,
        preferred_runtime: request.preferred_runtime.clone(),
        preferred_used,
        model: chosen.model,
    })
}

fn choose_node_then_runtime(
    candidates: &[Candidate],
    request: &Request,
    because: &mut Vec<String>,
) -> Candidate {
    let selected_at = |candidate: &Candidate| {
        request
            .last_selected
            .get(&key(candidate))
            .copied()
            .unwrap_or(0)
    };
    let mut nodes: Vec<&str> = candidates
        .iter()
        .map(|candidate| candidate.node.as_str())
        .collect();
    nodes.sort_unstable();
    nodes.dedup();
    nodes.sort_by_key(|node| {
        candidates
            .iter()
            .filter(|candidate| candidate.node == *node)
            .map(|candidate| {
                (
                    candidate.capacity.rank(),
                    selected_at(candidate),
                    candidate.node_order,
                )
            })
            .min()
            .unwrap_or((u8::MAX, u64::MAX, usize::MAX))
    });
    let node = nodes[0];
    because.push(format!("execution node {node} chosen before its runtime"));

    let mut on_node: Vec<Candidate> = candidates
        .iter()
        .filter(|candidate| candidate.node == node)
        .cloned()
        .collect();
    on_node.sort_by_key(|candidate| {
        (
            candidate.capacity.rank(),
            selected_at(candidate),
            candidate.runtime_order,
        )
    });
    let chosen = on_node.remove(0);
    because.push(format!(
        "runtime {} chosen on execution node {} by capacity, least-recent selection, then catalogue order",
        chosen.runtime, chosen.node
    ));
    chosen
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn offer(node: &str, generation: u64, backends: Value, capacity: Value) -> NodeOffer {
        NodeOffer {
            node: node.into(),
            generation,
            facts: None,
            backends: backends.as_array().unwrap().clone(),
            capacity,
            backends_error: None,
            capacity_error: None,
        }
    }

    #[test]
    fn a_server_without_a_runtime_selects_a_linked_node_then_its_runtime() {
        let offers = vec![
            offer("local", 1, json!([]), json!({})),
            offer(
                "node-devbox",
                2,
                json!([{"id": "codex", "available": true,
                        "capabilities": ["write_unattended"]}]),
                json!({"codex": {"state": "available"}}),
            ),
        ];
        let got = select(
            &offers,
            &Request {
                requires: vec!["write_unattended".into()],
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.node, "node-devbox");
        assert_eq!(got.placement.runtime, "codex");
        assert!(got.because[0].contains("chosen before"));
    }

    #[test]
    fn capacity_and_capabilities_are_scoped_to_each_node() {
        let offers = vec![
            offer(
                "node-a",
                1,
                json!([{"id": "codex", "available": true,
                        "lacks": {"write_unattended": "measured"}}]),
                json!({"codex": {"state": "available"}}),
            ),
            offer(
                "node-b",
                2,
                json!([{"id": "codex", "available": true,
                        "capabilities": ["write_unattended"]}]),
                json!({"codex": {"state": "available"}}),
            ),
        ];
        let got = select(
            &offers,
            &Request {
                runtime: Some("codex".into()),
                requires: vec!["write_unattended".into()],
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.node, "node-b");
        assert!(
            got.considered
                .iter()
                .any(|row| row.node == "node-a" && row.outcome == "excluded")
        );
    }

    #[test]
    fn process_history_rotates_node_then_runtime_choices_atomically() {
        let offers = vec![
            offer(
                "node-a",
                1,
                json!([{"id": "codex", "available": true}]),
                json!({"codex": {"state": "available"}}),
            ),
            offer(
                "node-b",
                1,
                json!([{"id": "claude", "available": true}]),
                json!({"claude": {"state": "available"}}),
            ),
        ];
        let history = History::default();
        let first = history.select(&offers, &Request::default()).unwrap();
        let second = history.select(&offers, &Request::default()).unwrap();
        let third = history.select(&offers, &Request::default()).unwrap();
        assert_eq!(first.placement.node, "node-a");
        assert_eq!(second.placement.node, "node-b");
        assert_eq!(third.placement.node, "node-a");
    }

    #[test]
    fn exact_continuity_follows_review_and_capacity_gates() {
        let offers = vec![
            offer(
                "node-a",
                7,
                json!([{"id": "claude", "available": true},
                        {"id": "codex", "available": true}]),
                json!({"claude": {"state": "available"},
                       "codex": {"state": "available"}}),
            ),
            offer(
                "node-b",
                8,
                json!([{"id": "codex", "available": true}]),
                json!({"codex": {"state": "available"}}),
            ),
        ];
        let preferred = Placement {
            node: "node-b".into(),
            runtime: "codex".into(),
            generation: 8,
        };
        assert_eq!(
            select(
                &offers,
                &Request {
                    prefer: Some(preferred.clone()),
                    ..Request::default()
                }
            )
            .unwrap()
            .placement,
            preferred
        );
        let review = select(
            &offers,
            &Request {
                prefer: Some(preferred),
                avoid_runtime: Some("codex".into()),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(review.placement.runtime, "claude");
    }

    #[test]
    fn automatic_exhaustion_refuses_but_a_named_runtime_is_not_substituted() {
        let offers = vec![offer(
            "node-a",
            1,
            json!([{"id": "codex", "available": true}]),
            json!({"codex": {"state": "exhausted"}}),
        )];
        assert!(
            select(&offers, &Request::default())
                .unwrap_err()
                .contains("exhausted")
        );
        let got = select(
            &offers,
            &Request {
                runtime: Some("codex".into()),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.runtime, "codex");
        assert!(got.because[0].contains("run as named"));
    }

    #[test]
    fn an_exhausted_participant_default_falls_through_to_automatic_selection() {
        let offers = vec![offer(
            "node-a",
            1,
            json!([
                {"id": "claude", "available": true},
                {"id": "codex", "available": true}
            ]),
            json!({
                "claude": {"state": "exhausted"},
                "codex": {"state": "available"}
            }),
        )];
        let got = select(
            &offers,
            &Request {
                preferred_runtime: Some("claude".into()),
                preference_basis: Some("ent-default".into()),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.runtime, "codex");
        assert!(!got.preferred_used);
        assert!(got.because.iter().any(|why| why.contains("fell through")));
    }

    #[test]
    fn a_retained_default_binds_before_declared_review_separation() {
        let offers = vec![offer(
            "node-a",
            1,
            json!([
                {"id": "codex", "available": true},
                {"id": "claude", "available": true}
            ]),
            json!({
                "codex": {"state": "available"},
                "claude": {"state": "available"}
            }),
        )];
        let got = select(
            &offers,
            &Request {
                avoid_runtime: Some("codex".into()),
                preferred_runtime: Some("codex".into()),
                preference_basis: Some("ent-default".into()),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.runtime, "codex");
        assert!(got.preferred_used);
        assert!(
            got.because
                .iter()
                .any(|why| why.contains("could not be avoided"))
        );
    }

    #[test]
    fn real_mars_quota_windows_are_judged_per_node() {
        let future = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
            + 3600.0;
        let offers = vec![
            offer(
                "node-full",
                1,
                json!([{"id": "codex", "available": true}]),
                json!({"codex": {"windows": [{"usedFraction": 1.0,
                    "resetsAt": future, "group": null}]}}),
            ),
            offer(
                "node-open",
                2,
                json!([{"id": "codex", "available": true}]),
                json!({"codex": {"windows": [{"usedFraction": 0.4,
                    "resetsAt": future, "group": null}]}}),
            ),
        ];
        let got = select(&offers, &Request::default()).unwrap();
        assert_eq!(got.placement.node, "node-open");

        let grouped = offer(
            "node-groups",
            3,
            json!([{"id": "antigravity", "available": true}]),
            json!({"antigravity": {"windows": [
                {"usedFraction": 1.0, "resetsAt": future, "group": "pro"},
                {"usedFraction": 0.2, "resetsAt": future, "group": "flash"}
            ]}}),
        );
        assert_eq!(capacity(&grouped, "antigravity"), Capacity::Available);
    }

    #[test]
    fn a_recorded_quota_hold_never_substitutes_an_explicit_runtime() {
        let offers = vec![offer(
            "node-a",
            1,
            json!([
                {"id": "claude", "available": true},
                {"id": "codex", "available": true}
            ]),
            json!({
                "claude": {"state": "available"},
                "codex": {"state": "available"}
            }),
        )];
        let held = super::super::quota::Hold {
            runtime: "claude".into(),
            model: None,
            until: f64::MAX,
            since: 1.0,
            basis: "opr-rate-limit".into(),
            why: "held".into(),
        };
        let got = select(
            &offers,
            &Request {
                runtime: Some("claude".into()),
                holds: vec![held],
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.runtime, "claude");
    }

    #[test]
    fn an_explicit_node_is_never_silently_substituted() {
        let offers = vec![offer(
            "node-a",
            1,
            json!([{"id": "codex", "available": true}]),
            json!({"codex": {"state": "available"}}),
        )];
        let error = select(
            &offers,
            &Request {
                node: Some("node-b".into()),
                ..Request::default()
            },
        )
        .unwrap_err();
        assert!(error.contains("node-b"));
    }

    #[test]
    fn model_standing_is_applied_per_runtime_before_node_then_runtime_choice() {
        let offers = vec![
            offer(
                "local",
                1,
                json!([{"id":"local", "available":true, "modelCatalogue":{"models":[
                    {"id":"large", "status":"listed", "efforts":["medium"]}
                ]}}]),
                json!({"local":{"state":"available"}}),
            ),
            offer(
                "node-devbox",
                2,
                json!([{"id":"codex", "available":true, "modelCatalogue":{"models":[
                    {"id":"fitting", "status":"listed", "efforts":["medium"]}
                ]}}]),
                json!({"codex":{"state":"available"}}),
            ),
        ];
        let got = select(
            &offers,
            &Request {
                need: Some(model::Need {
                    level: "substantial".into(),
                    open: false,
                    soft: false,
                    sources: vec!["stated".into()],
                }),
                standing: vec![
                    json!({"id":"large-rule","source":"owner","pattern":"large","runtimes":["local"],
                        "reasoning_max":"deep","open":true}),
                    json!({"id":"fit-rule","source":"owner","pattern":"fitting","runtimes":["codex"],
                        "reasoning_max":"substantial","open":false}),
                ],
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.node, "node-devbox");
        assert_eq!(got.placement.runtime, "codex");
        assert_eq!(got.model.unwrap().model.as_deref(), Some("fitting"));
        assert!(
            got.because
                .iter()
                .any(|why| why.contains("least sufficient"))
        );
    }

    #[test]
    fn a_named_model_is_placed_only_where_that_node_runtime_offers_it() {
        let offers = vec![
            offer(
                "local",
                1,
                json!([{"id":"codex", "available":true, "modelCatalogue":{"models":[
                    {"id":"other", "status":"listed", "efforts":["medium"]}
                ]}}]),
                json!({"codex":{"state":"available"}}),
            ),
            offer(
                "node-devbox",
                2,
                json!([{"id":"codex", "available":true, "modelCatalogue":{"models":[
                    {"id":"wanted", "status":"refused", "efforts":["medium"]}
                ]}}]),
                json!({"codex":{"state":"available"}}),
            ),
        ];
        let got = select(
            &offers,
            &Request {
                model: Some("wanted".into()),
                need: Some(model::Need {
                    level: "substantial".into(),
                    open: false,
                    soft: false,
                    sources: vec!["stated".into()],
                }),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.node, "node-devbox");
        assert_eq!(got.model.unwrap().model.as_deref(), Some("wanted"));
    }

    #[test]
    fn unauthenticated_host_and_ready_linked_node_chooses_node() {
        let offers = vec![
            offer(
                "local",
                1,
                json!([{"id": "claude", "available": true, "authenticated": false}]),
                json!({"claude": {"state": "available"}}),
            ),
            offer(
                "node-devbox",
                2,
                json!([{"id": "claude", "available": true, "authenticated": true}]),
                json!({"claude": {"state": "available"}}),
            ),
        ];
        let got = select(&offers, &Request::default()).unwrap();
        assert_eq!(got.placement.node, "node-devbox");
        assert_eq!(got.placement.runtime, "claude");
    }

    #[test]
    fn unauthenticated_runtime_explicitly_named_is_refused_not_substituted() {
        let offers = vec![
            offer(
                "local",
                1,
                json!([{"id": "claude", "available": true, "authenticated": false}]),
                json!({"claude": {"state": "available"}}),
            ),
            offer(
                "node-devbox",
                2,
                json!([{"id": "codex", "available": true, "authenticated": true}]),
                json!({"codex": {"state": "available"}}),
            ),
        ];
        let err = select(
            &offers,
            &Request {
                runtime: Some("claude".into()),
                ..Request::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("not signed in"));
        assert!(err.contains("claude"));
    }

    #[test]
    fn no_eligible_runtime_returns_per_runtime_refusal_reasons() {
        let offers = vec![
            offer(
                "local",
                1,
                json!([{"id": "claude", "available": true, "authenticated": false}]),
                json!({"claude": {"state": "available"}}),
            ),
            offer(
                "node-devbox",
                2,
                json!([{"id": "codex", "available": false, "reason": "process stopped"}]),
                json!({"codex": {"state": "available"}}),
            ),
        ];
        let err = select(&offers, &Request::default()).unwrap_err();
        assert!(err.contains("no execution node offers an eligible available runtime"));
        assert!(err.contains("claude on node local: the runtime is not signed in"));
        assert!(err.contains("codex on node node-devbox: MARS lists it unavailable: process stopped"));
    }

    fn auth_hold(node: &str, runtime: &str) -> super::super::auth::Hold {
        super::super::auth::Hold {
            node: node.into(),
            runtime: runtime.into(),
            until: f64::MAX,
            since: 1.0,
            basis: "opr-fail".into(),
            why: "held".into(),
        }
    }

    fn labelled(mut offer: NodeOffer, label: &str) -> NodeOffer {
        offer.facts = Some(json!({"label": label, "flavour": "posix"}));
        offer
    }

    #[test]
    fn auth_hold_is_node_keyed_and_allows_other_node() {
        // The real shape: an ACP runtime's sign-in is not known before a prompt (no report).
        let offers = vec![
            offer(
                "local",
                1,
                json!([{"id": "claude", "available": true}]),
                json!({"claude": {"state": "available"}}),
            ),
            offer(
                "node-devbox",
                2,
                json!([{"id": "claude", "available": true}]),
                json!({"claude": {"state": "available"}}),
            ),
        ];
        let got = select(
            &offers,
            &Request {
                auth_holds: vec![auth_hold("local", "claude")],
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.node, "node-devbox");
        assert_eq!(got.placement.runtime, "claude");
    }

    /// Replaces `auth_hold_does_not_override_explicit_named_runtime` (owner, 2026-11-30): a named
    /// runtime that is held after MARS's own authentication failure is refused with the reason.
    /// It is not started to fail the same way, and nothing else is run in its place.
    #[test]
    fn auth_hold_refuses_an_explicitly_named_runtime_with_the_reason() {
        let offers = vec![
            offer(
                "local",
                1,
                json!([{"id": "claude", "available": true}, {"id": "codex", "available": true}]),
                json!({"claude": {"state": "available"}, "codex": {"state": "available"}}),
            ),
            offer(
                "node-devbox",
                2,
                json!([{"id": "local", "available": true}]),
                json!({"local": {"state": "available"}}),
            ),
        ];
        let error = select(
            &offers,
            &Request {
                node: Some("local".into()),
                runtime: Some("claude".into()),
                auth_holds: vec![auth_hold("local", "claude")],
                ..Request::default()
            },
        )
        .unwrap_err();
        assert_eq!(
            error,
            "execution node local offers no eligible available runtime claude: claude on node \
             local: a recorded authentication failure holds this runtime on node local"
        );
        // Named without a node, the same runtime on a node that is not held is still that runtime.
        let elsewhere = select(
            &[
                offers[0].clone(),
                offer(
                    "node-b",
                    3,
                    json!([{"id": "claude", "available": true}]),
                    json!({"claude": {"state": "available"}}),
                ),
            ],
            &Request {
                runtime: Some("claude".into()),
                auth_holds: vec![auth_hold("local", "claude")],
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(elsewhere.placement.node, "node-b");
        assert_eq!(elsewhere.placement.runtime, "claude");
    }

    #[test]
    fn a_runtime_reporting_itself_signed_in_lifts_its_auth_hold() {
        let offers = vec![offer(
            "local",
            1,
            json!([{"id": "claude", "available": true, "authenticated": true}]),
            json!({"claude": {"state": "available"}}),
        )];
        for runtime in [None, Some("claude".to_owned())] {
            let got = select(
                &offers,
                &Request {
                    runtime,
                    auth_holds: vec![auth_hold("local", "claude")],
                    ..Request::default()
                },
            )
            .unwrap();
            assert_eq!(got.placement.node, "local");
            assert_eq!(got.placement.runtime, "claude");
        }
    }

    #[test]
    fn a_named_node_and_runtime_run_exactly_there_by_id_or_by_label() {
        let offers = vec![
            offer(
                "local",
                1,
                json!([{"id": "codex", "available": true}, {"id": "local", "available": true}]),
                json!({"codex": {"state": "available"}, "local": {"state": "available"}}),
            ),
            labelled(
                offer(
                    "node-509b7768075a",
                    2,
                    json!([{"id": "local", "available": true}]),
                    json!({"local": {"state": "unknown"}}),
                ),
                "devbox",
            ),
        ];
        for named in ["devbox", "node-509b7768075a"] {
            let got = select(
                &offers,
                &Request {
                    node: Some(named.into()),
                    runtime: Some("local".into()),
                    ..Request::default()
                },
            )
            .unwrap();
            assert_eq!(got.placement.node, "node-509b7768075a", "named {named}");
            assert_eq!(got.placement.runtime, "local");
            assert_eq!(got.placement.generation, 2);
        }
        // The node alone: one of ITS runtimes, never the server's own.
        let got = select(
            &offers,
            &Request {
                node: Some("devbox".into()),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.node, "node-509b7768075a");
        // A runtime the named node does not offer is refused, though the server offers it.
        let error = select(
            &offers,
            &Request {
                node: Some("devbox".into()),
                runtime: Some("codex".into()),
                ..Request::default()
            },
        )
        .unwrap_err();
        assert_eq!(
            error,
            "execution node node-509b7768075a offers no eligible available runtime codex"
        );
    }

    #[test]
    fn a_named_node_that_is_not_linked_is_refused_saying_what_is() {
        let offers = vec![
            offer(
                "local",
                1,
                json!([{"id": "codex", "available": true}]),
                json!({"codex": {"state": "available"}}),
            ),
            labelled(
                offer(
                    "node-509b7768075a",
                    2,
                    json!([{"id": "local", "available": true}]),
                    json!({}),
                ),
                "devbox",
            ),
        ];
        let error = select(
            &offers,
            &Request {
                node: Some("laptop".into()),
                runtime: Some("codex".into()),
                ..Request::default()
            },
        )
        .unwrap_err();
        assert_eq!(
            error,
            "execution node laptop is not linked to this server now (linked: local, \
             node-509b7768075a (devbox))"
        );
        let twins = vec![
            labelled(offer("node-a", 1, json!([]), json!({})), "devbox"),
            labelled(offer("node-b", 2, json!([]), json!({})), "devbox"),
        ];
        let error = select(
            &twins,
            &Request {
                node: Some("devbox".into()),
                ..Request::default()
            },
        )
        .unwrap_err();
        assert_eq!(
            error,
            "execution node name devbox is the label of 2 linked nodes (node-a, node-b); name one \
             by its id"
        );
    }
}
